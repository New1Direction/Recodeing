//! Outbound HTTPS for the Linear and Slack connectors, through the system `curl` (the same tool
//! the notification and health-check code already uses, so bots need no HTTP client library).
//!
//! The whole request, including its `Authorization` header, reaches curl on standard input as a
//! config file (`curl -q --config -`). Nothing secret is on the command line, where any user of
//! the machine can read it in the process list. Only HTTPS is allowed, redirects are not followed
//! and every request has a time limit. A token is never logged, printed or stored: errors carry
//! curl's own (redacted) message or the HTTP status, never the request.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// Longest response read. Larger bodies make curl stop with an error.
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const MAX_TIME_SECS: u32 = 30;
const CONNECT_TIMEOUT_SECS: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// One request.
#[derive(Clone, Debug)]
pub struct Request<'a> {
    pub method: Method,
    /// Must start with `https://`.
    pub url: &'a str,
    /// The full value of the `Authorization` header (for example `Bearer xoxb-…`).
    pub authorization: &'a str,
    /// A JSON body, sent with `Content-Type: application/json`.
    pub json: Option<&'a str>,
}

/// What came back. Any HTTP status is a response; only a failed transfer is an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

/// Send `request` and wait for the answer. The error text is safe to show and store.
pub fn send(request: &Request<'_>) -> Result<Response, String> {
    let config = config_text(request)?;
    let mut child = recode_tape::checkout::curl_command()
        // `-q` first: ignore any ~/.curlrc, so only this config applies.
        .args(["-q", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(config.as_bytes())
            .map_err(|e| format!("could not hand the request to curl: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl did not finish: {e}"))?;
    if !out.status.success() {
        let code = out
            .status
            .code()
            .map_or_else(|| "a signal".to_owned(), |c| c.to_string());
        let detail = crate::store::clean(String::from_utf8_lossy(&out.stderr).trim());
        return Err(format!("curl exited with {code}: {detail}"));
    }
    parse_output(&out.stdout)
}

/// A value for a double-quoted curl config parameter.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A header or address must not carry control characters (a line break would add a header).
fn single_line(what: &str, value: &str) -> Result<(), String> {
    if value.chars().any(|c| c.is_ascii_control()) {
        return Err(format!(
            "the {what} contains a line break or control character"
        ));
    }
    Ok(())
}

/// The curl config for `request`. Public to the crate for tests; it holds the secret, so it is
/// only ever written to curl's standard input.
pub(crate) fn config_text(request: &Request<'_>) -> Result<String, String> {
    if !request.url.starts_with("https://") {
        return Err("only https:// addresses are allowed".into());
    }
    single_line("address", request.url)?;
    single_line("authorization header", request.authorization)?;
    if request.authorization.trim().is_empty() {
        return Err("the secret is empty".into());
    }
    let method = match request.method {
        Method::Get => "GET",
        Method::Post => "POST",
    };
    let mut lines = vec![
        format!("url = {}", quote(request.url)),
        format!("request = {}", quote(method)),
        "proto = \"=https\"".to_owned(),
        "silent".to_owned(),
        "show-error".to_owned(),
        format!("max-time = {MAX_TIME_SECS}"),
        format!("connect-timeout = {CONNECT_TIMEOUT_SECS}"),
        format!("max-filesize = {MAX_RESPONSE}"),
        format!(
            "header = {}",
            quote(&format!("Authorization: {}", request.authorization.trim()))
        ),
        format!("header = {}", quote("Accept: application/json")),
        // A newline, then the status code, after the body.
        "write-out = \"\\n%{http_code}\"".to_owned(),
    ];
    if let Some(json) = request.json {
        lines.push(format!(
            "header = {}",
            quote("Content-Type: application/json; charset=utf-8")
        ));
        // serde_json never writes a raw line break, and quoting keeps `\n` escapes intact.
        if json.contains(['\n', '\r', '\0']) {
            return Err("the request body contains a raw line break".into());
        }
        lines.push(format!("data-binary = {}", quote(json)));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    Ok(text)
}

/// Split curl's output into the body and the status code written after it.
pub(crate) fn parse_output(stdout: &[u8]) -> Result<Response, String> {
    let text = String::from_utf8_lossy(stdout);
    let (body, code) = text
        .rsplit_once('\n')
        .ok_or_else(|| "curl returned no status code".to_owned())?;
    let status: u16 = code
        .trim()
        .parse()
        .map_err(|_| "curl returned no status code".to_owned())?;
    if status == 0 {
        return Err("no HTTP response arrived".into());
    }
    Ok(Response {
        status,
        body: body.to_owned(),
    })
}

/// Whether `name` looks like an environment variable name (`LINEAR_API_KEY`).
pub fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The value of the secret named `name`: the process environment first, then
/// `~/.config/recode/cloud.env` (the file the Cloud settings write). The value stays in memory
/// for one request.
pub fn secret(name: &str) -> Result<String, String> {
    secret_from(
        name,
        |n| std::env::var(n).ok(),
        crate::notify::cloud_env_path().as_deref(),
    )
}

pub(crate) fn secret_from(
    name: &str,
    env: impl Fn(&str) -> Option<String>,
    file: Option<&Path>,
) -> Result<String, String> {
    if !valid_env_name(name) {
        return Err(format!("`{name}` is not an environment variable name"));
    }
    env(name)
        .filter(|v| !v.trim().is_empty())
        .or_else(|| file.and_then(|p| crate::notify::read_env_var_from_file(p, name)))
        .map(|v| v.trim().to_owned())
        .ok_or_else(|| format!("the secret variable {name} is not set on this computer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post<'a>(json: &'a str, auth: &'a str) -> Request<'a> {
        Request {
            method: Method::Post,
            url: "https://api.example.test/graphql",
            authorization: auth,
            json: Some(json),
        }
    }

    #[test]
    fn config_quotes_values_and_keeps_json_escapes() {
        let json = r#"{"text":"line one\nsaid \"hi\" \\ done"}"#;
        let text = config_text(&post(json, "Bearer tok\"en")).unwrap();
        assert!(
            text.contains(r#"header = "Authorization: Bearer tok\"en""#),
            "{text}"
        );
        // Backslashes are doubled so curl turns `\\n` back into the two characters `\n`.
        assert!(
            text.contains(r#"data-binary = "{\"text\":\"line one\\nsaid \\\"hi\\\" \\\\ done\"}""#),
            "{text}"
        );
        assert!(text.contains("proto = \"=https\""));
        assert!(text.contains("request = \"POST\""));
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn config_refuses_plain_http_injection_and_empty_secrets() {
        let mut req = post("{}", "Bearer x");
        req.url = "http://api.example.test";
        assert!(config_text(&req).is_err());
        assert!(config_text(&post("{}", "Bearer x\r\nX-Evil: 1")).is_err());
        assert!(config_text(&post("{}", "  ")).is_err());
        assert!(config_text(&post("{\n}", "Bearer x")).is_err());
        let get = Request {
            method: Method::Get,
            url: "https://slack.example.test/api/x?a=1&b=2",
            authorization: "Bearer x",
            json: None,
        };
        let text = config_text(&get).unwrap();
        assert!(!text.contains("data-binary"));
        assert!(!text.contains("Content-Type"));
    }

    #[test]
    fn output_splits_body_from_status() {
        let r = parse_output(b"{\"ok\":true}\n200").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, "{\"ok\":true}");
        let r = parse_output(b"line\nmore\n404").unwrap();
        assert_eq!((r.status, r.body.as_str()), (404, "line\nmore"));
        assert!(parse_output(b"no status").is_err());
        assert!(parse_output(b"\n000").is_err());
    }

    #[test]
    fn secrets_come_from_the_environment_then_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cloud.env");
        std::fs::write(&file, "FROM_FILE=file-value\n").unwrap();
        let env = |n: &str| (n == "FROM_ENV").then(|| "env-value".to_owned());
        assert_eq!(
            secret_from("FROM_ENV", env, Some(&file)).unwrap(),
            "env-value"
        );
        assert_eq!(
            secret_from("FROM_FILE", env, Some(&file)).unwrap(),
            "file-value"
        );
        let missing = secret_from("MISSING_ONE", env, Some(&file)).unwrap_err();
        assert!(missing.contains("MISSING_ONE"), "{missing}");
        assert!(secret_from("lower", env, None).is_err());
        assert!(valid_env_name("SLACK_BOT_TOKEN"));
        assert!(!valid_env_name("slack"));
        assert!(!valid_env_name(""));
    }
}
