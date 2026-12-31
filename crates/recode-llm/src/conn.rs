//! One resolved provider connection: where it lives, how to authenticate, what extra headers to
//! send. The router builds a [`ConnectionSpec`] from settings and the environment and hands it to
//! an adapter's constructor.
//!
//! Secrets are held in memory only, inside [`Secret`], which never prints its value.
//!
//! # Limits
//!
//! A key is read from the environment once, when the spec is built. A token that expires while the
//! program runs is not refreshed. The ChatGPT plan's token is the exception and does not pass
//! through a spec at all: see [`crate::chatgpt`].

use crate::http::{set_extra_headers, set_header};
use crate::live_models::ListedModel;
use recode_core::LlmError;
use recode_core::config::ConnectionKind;
use recode_core::model::{ModelCaps, Price};
use reqwest::header::HeaderMap;
use std::fmt;
use std::sync::Arc;

/// Header names that carry a credential on the providers this crate talks to.
const AUTH_HEADERS: [&str; 4] = ["authorization", "x-api-key", "x-goog-api-key", "api-key"];

/// A value that must never be printed, logged or stored. `Debug` shows a placeholder.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wrap a secret value.
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// The value itself. Only for putting it on the wire.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Everything an adapter needs to know about one connection.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionSpec {
    /// The connection name from routing settings, for example `anthropic`.
    pub name: String,
    /// The wire format it speaks.
    pub kind: ConnectionKind,
    /// The base URL with no trailing slash, for example `https://api.anthropic.com`. Empty for a
    /// mock connection.
    pub base_url: String,
    /// The API key or token, when one was found.
    pub key: Option<Secret>,
    /// The environment variable `key` came from.
    pub key_source: Option<String>,
    /// The variables that were looked at for a key, in order. Empty when the connection needs
    /// none.
    pub key_envs: Vec<String>,
    /// Extra headers, with `${NAME}` references already replaced. Values may be secret.
    pub headers: Vec<(String, Secret)>,
    /// Variables that `headers` referred to and that were not set. A connection with any of these
    /// cannot be used.
    pub unset: Vec<String>,
    /// For a mock connection: the path of its script file.
    pub script: Option<String>,
    /// The price settings declare for models the price table does not know.
    pub price: Option<Price>,
    /// What the provider's own list said about its models when it was last asked.
    pub listed: Arc<[ListedModel]>,
}

impl ConnectionSpec {
    /// A connection with no key and no extra headers.
    pub fn new(name: impl Into<String>, kind: ConnectionKind, base_url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            key: None,
            key_source: None,
            key_envs: Vec::new(),
            headers: Vec::new(),
            unset: Vec::new(),
            script: None,
            price: None,
            listed: Arc::default(),
        }
    }

    /// `caps`, what the table knows about `model`, with what it does not know filled in: the price
    /// that settings declare for this connection, and then the limits and the price in the provider's
    /// own list.
    pub fn completed(&self, model: &str, mut caps: ModelCaps) -> ModelCaps {
        caps.price = caps.price.or(self.price);
        let Some(listed) = self.listed.iter().find(|listed| listed.id == model) else {
            return caps;
        };
        caps.price = caps.price.or(listed.price);
        caps.context_window = caps.context_window.or(listed.context_window);
        caps.max_output_tokens = caps.max_output_tokens.or(listed.max_output_tokens);
        caps.vision |= listed.vision == Some(true);
        caps.tools |= listed.tools == Some(true);
        caps
    }

    /// Record that `env` is where this connection's key is read from, and the value found there.
    pub fn with_key(mut self, env: impl Into<String>, value: Option<&str>) -> Self {
        let env = env.into();
        if let Some(value) = value.filter(|value| !value.trim().is_empty())
            && self.key.is_none()
        {
            self.key = Some(Secret::new(value.trim()));
            self.key_source = Some(env.clone());
        }
        self.key_envs.push(env);
        self
    }

    /// Add one extra header.
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), Secret::new(value)));
        self
    }

    /// Whether an extra header with this name (any case) is set.
    pub fn has_header(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(header, _)| header.eq_ignore_ascii_case(name))
    }

    /// The name of the extra header that carries a credential, when settings gave the connection
    /// one (`authorization`, `x-api-key`, `x-goog-api-key` or `api-key`, in any case). Such a
    /// connection needs no key of its own, and an adapter must not add a second credential.
    pub fn auth_header(&self) -> Option<&str> {
        self.headers
            .iter()
            .map(|(name, _)| name.as_str())
            .find(|name| {
                AUTH_HEADERS
                    .iter()
                    .any(|known| name.eq_ignore_ascii_case(known))
            })
    }

    /// The headers of every request to a server that speaks OpenAI's formats: the key when there is
    /// one, and the ones the person set.
    pub(crate) fn bearer_headers(&self) -> Result<HeaderMap, LlmError> {
        self.ready()?;
        let mut headers = HeaderMap::new();
        if self.auth_header().is_none()
            && let Some(key) = &self.key
        {
            let value = format!("Bearer {}", key.expose());
            set_header(&mut headers, "authorization", &value, true)?;
        }
        set_extra_headers(&mut headers, &self.headers, &[])?;
        Ok(headers)
    }

    /// Whether the connection can be used: nothing its headers need is unset, and it has a key if
    /// it names a variable for one and no extra header already carries a credential.
    pub fn ready(&self) -> Result<(), LlmError> {
        if !self.unset.is_empty() {
            return Err(LlmError::NoCredentials {
                connection: self.name.clone(),
                hint: format!(
                    "its headers refer to {}, which {} not set",
                    name_list(&self.unset),
                    if self.unset.len() == 1 { "is" } else { "are" }
                ),
            });
        }
        if self.key.is_none() && !self.key_envs.is_empty() && self.auth_header().is_none() {
            return Err(self.no_key());
        }
        Ok(())
    }

    /// The key, or `LlmError::NoCredentials` with a hint naming the variable to set.
    pub fn require_key(&self) -> Result<&Secret, LlmError> {
        self.ready()?;
        self.key.as_ref().ok_or_else(|| self.no_key())
    }

    /// One line for `doctor`: which variable holds the key, never the key.
    pub fn credential_status(&self) -> String {
        if !self.unset.is_empty() {
            return format!("headers need {} (not set)", name_list(&self.unset));
        }
        // A credential header from settings is what gets sent, whether or not a key is also set.
        if let Some(header) = self.auth_header() {
            return format!("`{header}` header from settings");
        }
        match (&self.key_source, self.key_envs.is_empty()) {
            (Some(source), _) => format!("{source} is set"),
            (None, true) => "no key needed".to_string(),
            (None, false) => format!("{} not set", name_list(&self.key_envs)),
        }
    }

    fn no_key(&self) -> LlmError {
        let hint = if self.key_envs.is_empty() {
            format!(
                "it names no key variable; add `key_env` under routing.connections.{}",
                self.name
            )
        } else {
            format!("set {}", name_list(&self.key_envs))
        };
        LlmError::NoCredentials {
            connection: self.name.clone(),
            hint,
        }
    }
}

/// `A`, `A or B`, `A, B or C`.
pub(crate) fn name_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} or {last}", head.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_do_not_print() {
        let secret = Secret::new("sk-ant-api03-very-secret");
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
        let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, "https://x/")
            .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-very-secret"))
            .with_header("x-extra", "also-secret");
        let printed = format!("{spec:?}");
        assert!(!printed.contains("very-secret"), "{printed}");
        assert!(!printed.contains("also-secret"), "{printed}");
        assert_eq!(spec.base_url, "https://x");
    }

    #[test]
    fn first_variable_with_a_value_wins() {
        let spec = ConnectionSpec::new("google", ConnectionKind::Gemini, "https://g")
            .with_key("GEMINI_API_KEY", None)
            .with_key("GOOGLE_API_KEY", Some("abc"))
            .with_key("THIRD", Some("zzz"));
        assert_eq!(spec.key_source.as_deref(), Some("GOOGLE_API_KEY"));
        assert_eq!(spec.require_key().unwrap().expose(), "abc");
        assert_eq!(spec.credential_status(), "GOOGLE_API_KEY is set");
    }

    #[test]
    fn missing_key_names_the_variables() {
        let spec = ConnectionSpec::new("google", ConnectionKind::Gemini, "https://g")
            .with_key("GEMINI_API_KEY", None)
            .with_key("GOOGLE_API_KEY", Some("  "));
        let error = spec.require_key().unwrap_err();
        assert_eq!(
            error,
            LlmError::NoCredentials {
                connection: "google".into(),
                hint: "set GEMINI_API_KEY or GOOGLE_API_KEY".into()
            }
        );
        assert_eq!(
            spec.credential_status(),
            "GEMINI_API_KEY or GOOGLE_API_KEY not set"
        );
    }

    #[test]
    fn keyless_connection_is_ready_but_has_no_key() {
        let spec = ConnectionSpec::new("local", ConnectionKind::OpenaiChat, "http://localhost:1");
        assert!(spec.ready().is_ok());
        assert_eq!(spec.credential_status(), "no key needed");
        assert!(matches!(
            spec.require_key(),
            Err(LlmError::NoCredentials { .. })
        ));
    }

    #[test]
    fn a_credential_header_from_settings_stands_in_for_the_key() {
        let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, "https://gw")
            .with_key("ANTHROPIC_API_KEY", None)
            .with_header("x-team", "blue")
            .with_header("X-API-Key", "from-the-gateway");
        assert_eq!(spec.auth_header(), Some("X-API-Key"));
        assert!(spec.ready().is_ok());
        assert_eq!(spec.credential_status(), "`X-API-Key` header from settings");
        // There is still no key to hand out: an adapter checks `auth_header` first.
        assert!(spec.require_key().is_err());
        // An ordinary header is not a credential.
        let plain = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, "https://gw")
            .with_key("ANTHROPIC_API_KEY", None)
            .with_header("x-team", "blue");
        assert_eq!(plain.auth_header(), None);
        assert!(plain.ready().is_err());
    }

    #[test]
    fn unset_header_variable_blocks_the_connection() {
        let mut spec = ConnectionSpec::new("gw", ConnectionKind::OpenaiChat, "http://gw");
        spec.unset.push("GW_TOKEN".into());
        let error = spec.ready().unwrap_err();
        assert!(error.to_string().contains("GW_TOKEN"), "{error}");
        assert!(spec.credential_status().contains("GW_TOKEN"));
    }
}
