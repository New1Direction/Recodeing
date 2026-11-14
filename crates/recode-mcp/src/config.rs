//! Turning one settings entry into something that can be started, and fingerprinting it.
//!
//! ## Limits
//!
//! - Only the values of `env` and `headers` are expanded. `command`, `args` and `url` are used as
//!   written, so a secret cannot be put into a URL or onto a command line through `${NAME}`.
//! - A definition is checked for shape, not for whether its command exists or its URL answers.
//!   That is found out when the server is started.
//! - The fingerprint covers the whole server definition as written, including environment and
//!   header references, but not the values read from the process environment, inherited variables,
//!   files read by the server, or changes to the program on disk.
//! - The inherited list is fixed here. A server that needs more of the person's environment
//!   (`SSH_AUTH_SOCK`, `NVM_DIR`, a cloud profile) gets it by naming it in `env`, as
//!   `"NAME": "${NAME}"`, or through `RmcpConnector::env_allow`.

use crate::error::McpError;
use crate::expand::{ExpandError, Secrets, expand_noting};
use globset::{Glob, GlobSet, GlobSetBuilder};
use recode_core::config::McpServer;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// How a server is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transport {
    /// A local process speaking newline-delimited JSON-RPC on stdin and stdout.
    Stdio,
    /// A URL speaking streamable HTTP.
    Http,
}

impl Transport {
    /// `stdio` or `http`.
    pub fn as_str(self) -> &'static str {
        match self {
            Transport::Stdio => "stdio",
            Transport::Http => "http",
        }
    }
}

/// Where a server's definition came from. Decides whether it needs approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// The user's own settings, a flag, or anything else the person typed themselves.
    User,
    /// The project's `.recode/settings.json`. Does not start until approved.
    Project,
}

impl Origin {
    /// `user` or `project`.
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::User => "user",
            Origin::Project => "project",
        }
    }
}

/// A local process to start. `env` holds expanded values, so `Debug` prints names only.
#[derive(Clone, PartialEq, Eq)]
pub struct StdioTarget {
    /// Program to run, looked up on `PATH` when it has no slash.
    pub command: String,
    pub args: Vec<String>,
    /// Extra environment for the process, on top of the connector's inherited allowlist.
    pub env: BTreeMap<String, String>,
    /// Working directory. `None` means this process's own.
    pub cwd: Option<PathBuf>,
    /// What was read from the environment to fill in `env`, so it can be taken out of the
    /// server's stderr and error messages before they are shown.
    pub secrets: Secrets,
}

/// A URL to connect to. `headers` holds expanded values, so `Debug` prints names only.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpTarget {
    pub url: String,
    /// Extra HTTP headers sent with every request.
    pub headers: BTreeMap<String, String>,
    /// What was read from the environment to fill in `headers`, so it can be taken out of the
    /// server's error messages before they are shown.
    pub secrets: Secrets,
}

/// A server definition with every `${NAME}` expanded, ready to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Stdio(StdioTarget),
    Http(HttpTarget),
}

impl Target {
    /// Which transport this target uses.
    pub fn transport(&self) -> Transport {
        match self {
            Target::Stdio(_) => Transport::Stdio,
            Target::Http(_) => Transport::Http,
        }
    }

    /// What was read from the environment for this target.
    pub fn secrets(&self) -> &Secrets {
        match self {
            Target::Stdio(target) => &target.secrets,
            Target::Http(target) => &target.secrets,
        }
    }
}

impl fmt::Debug for StdioTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StdioTarget")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .field("cwd", &self.cwd)
            .field("secrets", &self.secrets)
            .finish()
    }
}

impl fmt::Debug for HttpTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTarget")
            .field("url", &self.url)
            .field("header_names", &self.headers.keys().collect::<Vec<_>>())
            .field("secrets", &self.secrets)
            .finish()
    }
}

/// Variables a local server inherits from this process by exact name.
const INHERITED: [&str; 19] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TZ",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SYSTEMROOT",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
];

/// Whether a local server inherits the environment variable `name` from this process.
///
/// A local server's environment is built, never inherited whole. It gets the short list a
/// program needs to run at all (the same one `execute_command` uses: `PATH`, `HOME`, `USER`,
/// `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TZ`, the temp directory, `XDG_*`, proxy variables) and,
/// on top of that, exactly what its `env` setting names. An inherited variable, such as a proxy
/// URL, can contain sensitive data; inherited values are not covered by the fingerprint.
pub fn inherits(name: &str) -> bool {
    INHERITED.contains(&name) || name.starts_with("LC_") || name.starts_with("XDG_")
}

/// Which transport a definition asks for, without expanding anything. `None` when the definition
/// names neither or both.
pub fn transport_of(def: &McpServer) -> Option<Transport> {
    match (has_text(&def.command), has_text(&def.url)) {
        (true, false) => Some(Transport::Stdio),
        (false, true) => Some(Transport::Http),
        _ => None,
    }
}

fn has_text(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.trim().is_empty())
}

/// Check a definition and expand the `${NAME}` references in its `env` and `headers`.
///
/// `command`, `args` and `url` are used exactly as written: they are covered by the approval
/// fingerprint, and a URL is no place for a secret.
pub fn resolve(
    name: &str,
    def: &McpServer,
    env: &dyn Fn(&str) -> Option<String>,
    cwd: Option<&std::path::Path>,
) -> Result<Target, McpError> {
    let config = |reason: String| McpError::Config {
        server: name.to_string(),
        reason,
    };
    let mut secrets = Secrets::default();
    let mut expand_all = |what: &str, map: &BTreeMap<String, String>| {
        let mut out = BTreeMap::new();
        for (key, value) in map {
            if key.trim().is_empty() {
                return Err(config(format!("an entry in `{what}` has an empty name")));
            }
            let expanded = expand_noting(value, env, &mut |variable, value| {
                secrets.note(variable, value);
            })
            .map_err(|error| match error {
                ExpandError::Missing(variable) => McpError::MissingEnv {
                    server: name.to_string(),
                    name: variable,
                },
                ExpandError::Malformed(reason) => config(format!("`{what}.{key}`: {reason}")),
            })?;
            out.insert(key.clone(), expanded);
        }
        Ok(out)
    };

    match transport_of(def) {
        None if has_text(&def.command) => Err(config(
            "it has both `command` and `url`; a server is either a local command or a URL".into(),
        )),
        None => Err(config(
            "it has neither `command` nor `url`; give one of them".into(),
        )),
        Some(Transport::Stdio) => {
            if !def.headers.is_empty() {
                return Err(config(
                    "`headers` only applies to a `url` server; use `env` for a command".into(),
                ));
            }
            let env = expand_all("env", &def.env)?;
            Ok(Target::Stdio(StdioTarget {
                command: def.command.clone().unwrap_or_default().trim().to_string(),
                args: def.args.clone(),
                env,
                cwd: cwd.map(PathBuf::from),
                secrets,
            }))
        }
        Some(Transport::Http) => {
            let text = def.url.clone().unwrap_or_default().trim().to_string();
            let parsed = url::Url::parse(&text)
                .map_err(|error| config(format!("`url` is not a URL: {error}")))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(config(format!(
                    "`url` must start with http:// or https://, not `{}:`",
                    parsed.scheme()
                )));
            }
            if !def.args.is_empty() || !def.env.is_empty() {
                return Err(config(
                    "`args` and `env` only apply to a `command` server; use `headers` for a URL"
                        .into(),
                ));
            }
            let headers = expand_all("headers", &def.headers)?;
            Ok(Target::Http(HttpTarget {
                url: text,
                headers,
                secrets,
            }))
        }
    }
}

/// Compile a server's `include_tools` globs. `None` means every tool is offered.
pub fn include_filter(name: &str, def: &McpServer) -> Result<Option<GlobSet>, McpError> {
    if def.include_tools.is_empty() {
        return Ok(None);
    }
    let config = |reason: String| McpError::Config {
        server: name.to_string(),
        reason,
    };
    let mut builder = GlobSetBuilder::new();
    for pattern in &def.include_tools {
        let glob = Glob::new(pattern).map_err(|error| {
            config(format!(
                "`include_tools` pattern `{pattern}` is not a glob: {error}"
            ))
        })?;
        builder.add(glob);
    }
    builder
        .build()
        .map(Some)
        .map_err(|error| config(format!("`include_tools` could not be compiled: {error}")))
}

/// The approval fingerprint of one server definition.
///
/// SHA-256, in lowercase hex, over the complete configured definition and server name. Values are
/// the expressions in settings, never the expanded environment values. Literal credentials and
/// credential-like strings are refused before hashing. Sensitive env or header entries must use
/// a single `${NAME}` reference, optionally prefixed by `Bearer ` for authorization headers.
/// Version 2 intentionally does not match approvals recorded against version 1.
pub fn fingerprint(name: &str, def: &McpServer) -> Result<String, McpError> {
    // Listing every field makes new settings a compile error until the approval identity covers it.
    let McpServer {
        command,
        args,
        env,
        url,
        headers,
        include_tools,
        disabled,
        deferred,
    } = def;
    let unsafe_values = env.iter().chain(headers).any(|(key, value)| {
        recode_tape::redact::is_sensitive_key(key) && !named_secret_reference(key, value)
    });
    // Pairs are arrays rather than object members: a safe `${NAME}` under `TOKEN` is a name,
    // not a credential value to redact. Header names are case-insensitive.
    let env: Vec<_> = env.iter().map(|(key, value)| [key, value]).collect();
    let headers: Vec<_> = headers
        .iter()
        .map(|(key, value)| (key.to_ascii_lowercase(), value))
        .collect();
    let canonical = json!([
        "recode-mcp-fingerprint@v2",
        name,
        command,
        args,
        url,
        env,
        headers,
        include_tools,
        disabled,
        deferred,
    ]);
    if unsafe_values || !recode_tape::redact::scan(&canonical).is_empty() {
        return Err(McpError::Config {
            server: recode_tape::redact::redact_string(name).0,
            reason: "credential-like settings cannot be fingerprinted; use environment references"
                .into(),
        });
    }
    // Arrays have stable order regardless of serde_json's map-order feature. BTreeMap keys are
    // sorted, so the same definition always serializes to the same bytes.
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string().as_bytes());
    Ok(hex::encode(hasher.finalize()))
}

fn named_secret_reference(key: &str, value: &str) -> bool {
    let value = if key.eq_ignore_ascii_case("authorization") {
        value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
            .or_else(|| value.strip_prefix("BEARER "))
            .unwrap_or(value)
    } else {
        value
    };
    let Some(name) = value
        .strip_prefix("${")
        .and_then(|value| value.strip_suffix('}'))
    else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::Coded;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn stdio(command: &str) -> McpServer {
        McpServer {
            command: Some(command.into()),
            ..McpServer::default()
        }
    }

    #[test]
    fn a_command_server_resolves_with_expanded_env() {
        let mut def = stdio("npx");
        def.args = vec!["-y".into(), "${NOT_EXPANDED}".into()];
        def.env.insert("API_KEY".into(), "${KEY}".into());
        def.env.insert("REGION".into(), "${REGION:-eu}".into());
        let target = resolve("files", &def, &env(&[("KEY", "abc")]), None).unwrap();
        let Target::Stdio(target) = target else {
            panic!("expected stdio")
        };
        assert_eq!(target.command, "npx");
        assert_eq!(target.args, vec!["-y", "${NOT_EXPANDED}"]);
        assert_eq!(target.env["API_KEY"], "abc");
        assert_eq!(target.env["REGION"], "eu");
    }

    #[test]
    fn what_was_read_from_the_environment_is_remembered_for_redaction() {
        let mut def = stdio("npx");
        def.env.insert("API_KEY".into(), "Bearer ${KEY}".into());
        def.env
            .insert("REGION".into(), "${REGION:-eu-west-1}".into());
        def.env
            .insert("LITERAL".into(), "written-in-settings".into());
        let target = resolve("files", &def, &env(&[("KEY", "sk-abcdef123456")]), None).unwrap();
        assert_eq!(target.secrets().names(), ["KEY"]);
        assert_eq!(
            target
                .secrets()
                .redact("rejected Bearer sk-abcdef123456 in eu-west-1 (written-in-settings)"),
            "rejected Bearer [redacted: KEY] in eu-west-1 (written-in-settings)",
            "only what came from the environment is a secret"
        );

        let mut remote = McpServer {
            url: Some("https://example.test/mcp".into()),
            ..McpServer::default()
        };
        remote.headers.insert("X-Key".into(), "${KEY}".into());
        let target = resolve("r", &remote, &env(&[("KEY", "sk-abcdef123456")]), None).unwrap();
        assert_eq!(target.secrets().names(), ["KEY"]);
        assert!(
            resolve("r", &stdio("x"), &env(&[]), None)
                .unwrap()
                .secrets()
                .is_empty()
        );
    }

    #[test]
    fn a_local_server_inherits_a_short_list_and_nothing_that_looks_like_a_credential() {
        for name in [
            "PATH",
            "HOME",
            "USER",
            "LANG",
            "LC_ALL",
            "TZ",
            "TMPDIR",
            "XDG_CACHE_HOME",
            "HTTPS_PROXY",
            "no_proxy",
        ] {
            assert!(inherits(name), "{name}");
        }
        for name in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "DB_PASSWORD",
            "SSH_AUTH_SOCK",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "NODE_OPTIONS",
            "RECODE_HOME",
            "path",
            "",
        ] {
            assert!(!inherits(name), "{name}");
        }
    }

    #[test]
    fn a_url_server_resolves_with_expanded_headers() {
        let mut def = McpServer {
            url: Some("https://mcp.example.test/mcp".into()),
            ..McpServer::default()
        };
        def.headers
            .insert("Authorization".into(), "Bearer ${TOKEN}".into());
        let target = resolve("remote", &def, &env(&[("TOKEN", "t0k")]), None).unwrap();
        let Target::Http(target) = target else {
            panic!("expected http")
        };
        assert_eq!(target.headers["Authorization"], "Bearer t0k");
        assert_eq!(target.url, "https://mcp.example.test/mcp");
    }

    #[test]
    fn a_missing_variable_is_a_configuration_error_naming_it() {
        let mut def = stdio("server");
        def.env.insert("TOKEN".into(), "${GONE}".into());
        let error = resolve("db", &def, &env(&[]), None).unwrap_err();
        assert_eq!(
            error,
            McpError::MissingEnv {
                server: "db".into(),
                name: "GONE".into()
            }
        );
        assert_eq!(error.code(), "mcp_missing_env");
    }

    #[test]
    fn shape_errors_are_explained() {
        let reader = env(&[]);
        let neither = resolve("a", &McpServer::default(), &reader, None).unwrap_err();
        assert!(neither.to_string().contains("neither"), "{neither}");

        let mut both = stdio("x");
        both.url = Some("http://localhost:1/mcp".into());
        let error = resolve("a", &both, &reader, None).unwrap_err();
        assert!(error.to_string().contains("both"), "{error}");

        let bad_url = McpServer {
            url: Some("ftp://example.test".into()),
            ..McpServer::default()
        };
        let error = resolve("a", &bad_url, &reader, None).unwrap_err();
        assert!(error.to_string().contains("http://"), "{error}");

        let mut headers_on_command = stdio("x");
        headers_on_command.headers.insert("A".into(), "b".into());
        assert_eq!(
            resolve("a", &headers_on_command, &reader, None)
                .unwrap_err()
                .code(),
            "mcp_config_invalid"
        );

        let mut malformed = stdio("x");
        malformed.env.insert("A".into(), "${oops".into());
        let error = resolve("a", &malformed, &reader, None).unwrap_err();
        assert!(error.to_string().contains("env.A"), "{error}");
    }

    #[test]
    fn debug_output_never_shows_values() {
        let mut def = stdio("x");
        def.env.insert("TOKEN".into(), "${T}".into());
        let target = resolve("a", &def, &env(&[("T", "super-secret-value")]), None).unwrap();
        let shown = format!("{target:?}");
        assert!(shown.contains("TOKEN"), "{shown}");
        assert!(!shown.contains("super-secret-value"), "{shown}");

        let mut remote = McpServer {
            url: Some("https://example.test/mcp".into()),
            ..McpServer::default()
        };
        remote.headers.insert("X-Key".into(), "${T}".into());
        let target = resolve("a", &remote, &env(&[("T", "super-secret-value")]), None).unwrap();
        let shown = format!("{target:?}");
        assert!(
            shown.contains("X-Key") && !shown.contains("super-secret-value"),
            "{shown}"
        );
    }

    #[test]
    fn fingerprint_covers_the_complete_configured_definition() {
        let mut def = stdio("npx");
        def.args = vec!["-y".into(), "pkg".into()];
        def.env.insert("TOKEN".into(), "${A}".into());
        let base = fingerprint("srv", &def).unwrap();
        assert_eq!(base.len(), 64);
        assert_eq!(
            base,
            "527a5fd1147be5af5a142bc7e627675c2fe2a2203a96d93752f0213dfe79e610"
        );
        assert_eq!(base, fingerprint("srv", &def.clone()).unwrap(), "stable");

        // Changing which secret is read requires fresh approval, without reading the secret.
        let mut value_changed = def.clone();
        value_changed.env.insert("TOKEN".into(), "${B}".into());
        assert_ne!(base, fingerprint("srv", &value_changed).unwrap());

        // Filter or delivery settings can change what the server exposes.
        let mut narrowed = def.clone();
        narrowed.include_tools = vec!["read_*".into()];
        assert_ne!(base, fingerprint("srv", &narrowed).unwrap());
        let mut deferred = def.clone();
        deferred.deferred = true;
        assert_ne!(base, fingerprint("srv", &deferred).unwrap());
        let mut disabled = def.clone();
        disabled.disabled = true;
        assert_ne!(base, fingerprint("srv", &disabled).unwrap());

        let legacy = json!({
            "contract": "recode-mcp-fingerprint@v1",
            "name": "srv",
            "command": def.command,
            "args": def.args,
            "url": def.url,
            "env": def.env.keys().collect::<Vec<_>>(),
            "headers": Vec::<String>::new(),
        });
        let legacy = hex::encode(Sha256::digest(legacy.to_string().as_bytes()));
        assert_ne!(base, legacy, "v1 approvals must not match the new contract");

        // Everything that decides what runs does.
        assert_ne!(base, fingerprint("other", &def).unwrap());
        let mut command = def.clone();
        command.command = Some("node".into());
        assert_ne!(base, fingerprint("srv", &command).unwrap());
        let mut args = def.clone();
        args.args.push("--danger".into());
        assert_ne!(base, fingerprint("srv", &args).unwrap());
        let mut env_name = def.clone();
        env_name.env.insert("EXTRA".into(), "1".into());
        assert_ne!(base, fingerprint("srv", &env_name).unwrap());
        let mut url = def.clone();
        url.command = None;
        url.url = Some("https://example.test".into());
        assert_ne!(base, fingerprint("srv", &url).unwrap());

        let mut header_a = McpServer {
            url: Some("https://example.test".into()),
            ..McpServer::default()
        };
        header_a.headers.insert("X-Key".into(), "1".into());
        let mut header_b = header_a.clone();
        header_b.headers = BTreeMap::from([("x-key".to_string(), "1".to_string())]);
        assert_eq!(
            fingerprint("srv", &header_a),
            fingerprint("srv", &header_b),
            "header names are case-insensitive"
        );
        header_b.headers.insert("x-key".into(), "2".into());
        assert_ne!(fingerprint("srv", &header_a), fingerprint("srv", &header_b));
        header_b.headers.insert("X-Other".into(), "3".into());
        assert_ne!(fingerprint("srv", &header_a), fingerprint("srv", &header_b));
    }

    #[test]
    fn fingerprint_refuses_literal_credentials_before_hashing() {
        let mut def = stdio("npx");
        def.env.insert("API_TOKEN".into(), "${MY_TOKEN}".into());
        assert!(fingerprint("srv", &def).is_ok());
        def.env.insert("API_TOKEN".into(), "short-literal".into());
        let error = fingerprint("srv", &def).unwrap_err().to_string();
        assert!(!error.contains("short-literal"));
        def.env.clear();
        def.args.push(format!("ghp_{}", "a".repeat(36)));
        assert!(fingerprint("srv", &def).is_err());
        let mut remote = McpServer {
            url: Some("https://example.test".into()),
            ..McpServer::default()
        };
        remote
            .headers
            .insert("Authorization".into(), "Bearer ${AUTH}".into());
        assert!(fingerprint("srv", &remote).is_ok());
        remote
            .headers
            .insert("Authorization".into(), "Bearer literal".into());
        assert!(fingerprint("srv", &remote).is_err());
    }

    #[test]
    fn args_cannot_be_confused_with_each_other() {
        let mut one = stdio("x");
        one.args = vec!["a b".into()];
        let mut two = stdio("x");
        two.args = vec!["a".into(), "b".into()];
        assert_ne!(fingerprint("s", &one), fingerprint("s", &two));
    }

    #[test]
    fn include_filter_matches_raw_tool_names() {
        let mut def = stdio("x");
        assert!(include_filter("s", &def).unwrap().is_none());
        def.include_tools = vec!["read_*".into(), "search".into()];
        let filter = include_filter("s", &def).unwrap().unwrap();
        assert!(filter.is_match("read_file"));
        assert!(filter.is_match("search"));
        assert!(!filter.is_match("write_file"));
        def.include_tools = vec!["[".into()];
        assert_eq!(
            include_filter("s", &def).unwrap_err().code(),
            "mcp_config_invalid"
        );
    }
}
