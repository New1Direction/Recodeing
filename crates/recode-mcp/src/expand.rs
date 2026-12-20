//! `${NAME}` and `${NAME:-default}` in settings values.
//!
//! Settings never hold a secret, only the name of the environment variable that holds it. The
//! values of a server's `env` and `headers` are expanded here, just before the server starts,
//! with a reader the caller injects (the process environment in the product, a map in tests).
//!
//! ## Limits
//!
//! Only the two forms above. No `${NAME:+alt}`, no `${NAME:?message}`, no nesting, no command
//! substitution, and a default cannot contain `}`. An expanded value is never expanded again.

use std::sync::Arc;

/// Reads one environment variable. `None` means it is not set.
pub type EnvReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// An [`EnvReader`] over the real process environment.
pub fn process_env() -> EnvReader {
    Arc::new(|name| std::env::var(name).ok())
}

/// An [`EnvReader`] checking the real process environment first and falling back to the user's
/// `0600` `mcp-secrets.json` lockbox under `data_dir`.
pub fn process_env_with_lockbox(data_dir: std::path::PathBuf) -> EnvReader {
    Arc::new(move |name| {
        std::env::var(name)
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| recode_ext::mcp_catalog::read_mcp_secret(&data_dir, name))
    })
}

/// Why a value could not be expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandError {
    /// `${NAME}` with `NAME` unset and no default.
    Missing(String),
    /// A `${` that is never closed, or a name that is not a variable name.
    Malformed(String),
}

/// Expand every `${NAME}` and `${NAME:-default}` in `text`.
///
/// - `${NAME}` becomes the variable's value. An unset variable is an error; a variable set to the
///   empty string expands to nothing.
/// - `${NAME:-default}` becomes the value when the variable is set and not empty, otherwise
///   `default` exactly as written (it is not expanded again and cannot contain `}`).
/// - `$$` becomes one `$`, so `$${NAME}` is the literal text `${NAME}`.
/// - A `$` followed by anything else is left alone.
pub fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, ExpandError> {
    expand_noting(text, env, &mut |_, _| {})
}

/// [`expand`], and `note` is told the name and the value of every variable whose value went
/// into the result. A default that was used is not reported: it is text from the settings file.
pub fn expand_noting(
    text: &str,
    env: &dyn Fn(&str) -> Option<String>,
    note: &mut dyn FnMut(&str, &str),
) -> Result<String, ExpandError> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(tail) = after.strip_prefix('$') {
            out.push('$');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('{') {
            let Some(end) = tail.find('}') else {
                return Err(ExpandError::Malformed(format!(
                    "`${{` without a closing `}}` in `{}`",
                    shorten(text)
                )));
            };
            let inside = &tail[..end];
            let (name, default) = match inside.split_once(":-") {
                Some((name, default)) => (name, Some(default)),
                None => (inside, None),
            };
            if !is_variable_name(name) {
                return Err(ExpandError::Malformed(format!(
                    "`{}` is not an environment variable name",
                    shorten(name)
                )));
            }
            match (env(name), default) {
                (Some(value), Some(default)) if value.is_empty() => out.push_str(default),
                (Some(value), _) => {
                    note(name, &value);
                    out.push_str(&value);
                }
                (None, Some(default)) => out.push_str(default),
                (None, None) => return Err(ExpandError::Missing(name.to_string())),
            }
            rest = &tail[end + 1..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// A value shorter than this is not treated as a secret by [`Secrets`]: taking every `1`, `eu`
/// or `true` out of a server's stderr would only make it unreadable.
pub const MIN_SECRET_BYTES: usize = 8;

/// What was read from the environment for one server: the name and the value of every variable
/// that a `${NAME}` in its `env` or `headers` was replaced with.
///
/// Settings hold names, the environment holds the secrets. Once a value has been handed to a
/// server, the server may repeat it: in a line on stderr, in an error message. This is kept so
/// that such a value can be taken out again before this crate shows the text to a person, a
/// log or a model. `Debug` prints the names only.
///
/// ## Limits
///
/// Only exact, whole values of at least [`MIN_SECRET_BYTES`] bytes are found. A server that
/// prints half a token, or an encoded form of it (base64, URL-escaped), is not caught. Tool
/// results are the server's own content and are not searched at all.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    /// `(variable name, value)`, longest value first so a value that contains another is
    /// replaced whole.
    pairs: Vec<(String, String)>,
}

impl Secrets {
    /// Remember that `value` came from the environment variable `name`.
    pub fn note(&mut self, name: &str, value: &str) {
        if value.len() < MIN_SECRET_BYTES || self.pairs.iter().any(|(_, known)| known == value) {
            return;
        }
        self.pairs.push((name.to_string(), value.to_string()));
        self.pairs
            .sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    }

    /// The names of the variables whose values are known, in no particular order.
    pub fn names(&self) -> Vec<&str> {
        self.pairs.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// Whether nothing was read from the environment.
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// `text` with every known value replaced by `[redacted: NAME]`.
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (name, value) in &self.pairs {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), &format!("[redacted: {name}]"));
            }
        }
        out
    }

    pub(crate) fn contains_in(&self, text: &str) -> bool {
        self.pairs.iter().any(|(_, value)| text.contains(value))
    }

    pub(crate) fn contains_in_json(&self, value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::String(text) => self.contains_in(text),
            serde_json::Value::Array(items) => items.iter().any(|item| self.contains_in_json(item)),
            serde_json::Value::Object(items) => items
                .iter()
                .any(|(name, value)| self.contains_in(name) || self.contains_in_json(value)),
            _ => false,
        }
    }

    pub(crate) fn redact_in_place(&self, text: &mut String) -> bool {
        if !self.contains_in(text) {
            return false;
        }
        *text = self.redact(text);
        true
    }

    /// A key containing a known value cannot be safely renamed without risking collisions.
    pub(crate) fn redact_json_values(&self, value: &mut serde_json::Value) -> Result<bool, ()> {
        match value {
            serde_json::Value::String(text) => Ok(self.redact_in_place(text)),
            serde_json::Value::Array(items) => {
                let mut changed = false;
                for item in items {
                    changed |= self.redact_json_values(item)?;
                }
                Ok(changed)
            }
            serde_json::Value::Object(items) => {
                if items.keys().any(|name| self.contains_in(name)) {
                    return Err(());
                }
                let mut changed = false;
                for item in items.values_mut() {
                    changed |= self.redact_json_values(item)?;
                }
                Ok(changed)
            }
            _ => Ok(false),
        }
    }
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field("names", &self.names())
            .finish()
    }
}

fn is_variable_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphabetic() || first == b'_' => {}
        _ => return false,
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Keep error text short. Only ever applied to the settings text, never to an expanded value.
fn shorten(text: &str) -> String {
    const MAX: usize = 60;
    if text.chars().count() <= MAX {
        return text.to_string();
    }
    let head: String = text.chars().take(MAX).collect();
    format!("{head}...")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn plain_text_is_untouched() {
        let reader = env(&[]);
        assert_eq!(
            expand("no variables here", &reader).unwrap(),
            "no variables here"
        );
        assert_eq!(expand("", &reader).unwrap(), "");
        assert_eq!(
            expand("cost: $5 and 100%", &reader).unwrap(),
            "cost: $5 and 100%"
        );
        assert_eq!(expand("trailing $", &reader).unwrap(), "trailing $");
    }

    #[test]
    fn variables_are_replaced_everywhere_they_appear() {
        let reader = env(&[("TOKEN", "s3cr3t"), ("HOST", "example.test")]);
        assert_eq!(expand("${TOKEN}", &reader).unwrap(), "s3cr3t");
        assert_eq!(
            expand("Bearer ${TOKEN} @ ${HOST}/${TOKEN}", &reader).unwrap(),
            "Bearer s3cr3t @ example.test/s3cr3t"
        );
    }

    #[test]
    fn defaults_apply_when_unset_or_empty() {
        let reader = env(&[("EMPTY", ""), ("SET", "yes")]);
        assert_eq!(expand("${NOPE:-fallback}", &reader).unwrap(), "fallback");
        assert_eq!(expand("${EMPTY:-fallback}", &reader).unwrap(), "fallback");
        assert_eq!(expand("${SET:-fallback}", &reader).unwrap(), "yes");
        assert_eq!(expand("${NOPE:-}", &reader).unwrap(), "");
        assert_eq!(expand("${NOPE:-a:-b c}", &reader).unwrap(), "a:-b c");
        // An empty value without a default is still a value.
        assert_eq!(expand("[${EMPTY}]", &reader).unwrap(), "[]");
    }

    #[test]
    fn a_missing_variable_without_default_is_an_error_naming_it() {
        let reader = env(&[("A", "1")]);
        assert_eq!(
            expand("${A}-${MISSING_ONE}", &reader),
            Err(ExpandError::Missing("MISSING_ONE".into()))
        );
    }

    #[test]
    fn dollar_dollar_escapes() {
        let reader = env(&[("A", "1")]);
        assert_eq!(expand("$${A}", &reader).unwrap(), "${A}");
        assert_eq!(expand("$$$${A}${A}", &reader).unwrap(), "$${A}1");
    }

    #[test]
    fn malformed_references_are_reported_without_guessing() {
        let reader = env(&[]);
        assert!(matches!(
            expand("${UNCLOSED", &reader),
            Err(ExpandError::Malformed(_))
        ));
        assert!(matches!(
            expand("${1BAD}", &reader),
            Err(ExpandError::Malformed(_))
        ));
        assert!(matches!(
            expand("${has space}", &reader),
            Err(ExpandError::Malformed(_))
        ));
        assert!(matches!(
            expand("${}", &reader),
            Err(ExpandError::Malformed(_))
        ));
    }

    #[test]
    fn values_taken_from_the_environment_are_noted_and_defaults_are_not() {
        let reader = env(&[("TOKEN", "s3cr3t-value"), ("EMPTY", "")]);
        let mut noted = Vec::new();
        let out = expand_noting(
            "Bearer ${TOKEN} in ${REGION:-eu-west-1} ${EMPTY:-fallback} $${TOKEN}",
            &reader,
            &mut |name, value| noted.push((name.to_string(), value.to_string())),
        )
        .unwrap();
        assert_eq!(out, "Bearer s3cr3t-value in eu-west-1 fallback ${TOKEN}");
        assert_eq!(
            noted,
            [("TOKEN".to_string(), "s3cr3t-value".to_string())],
            "only what came from the environment"
        );
    }

    #[test]
    fn known_values_are_taken_out_of_text_by_name() {
        let mut secrets = Secrets::default();
        assert!(secrets.is_empty());
        secrets.note("TOKEN", "sk-0123456789");
        secrets.note("LONG", "prefix-sk-0123456789-suffix");
        secrets.note("TOKEN_AGAIN", "sk-0123456789");
        secrets.note("REGION", "eu");
        assert_eq!(
            secrets.names().len(),
            2,
            "duplicates and short values are skipped"
        );

        let text = "bad key sk-0123456789, tried prefix-sk-0123456789-suffix in eu (sk-0123456789)";
        assert_eq!(
            secrets.redact(text),
            "bad key [redacted: TOKEN], tried [redacted: LONG] in eu ([redacted: TOKEN])"
        );
        assert_eq!(secrets.redact("nothing to hide"), "nothing to hide");

        let shown = format!("{secrets:?}");
        assert!(shown.contains("TOKEN") && shown.contains("LONG"), "{shown}");
        assert!(!shown.contains("0123456789"), "{shown}");
        assert_eq!(Secrets::default().redact(text), text);
    }

    #[test]
    fn known_values_are_detected_in_nested_json_keys_and_strings() {
        let mut secrets = Secrets::default();
        secrets.note("EXAMPLE", "private-value-123");
        secrets.note("SHORT", "short");
        assert!(secrets.contains_in_json(&serde_json::json!({
            "nested": [{"description": "prefix private-value-123 suffix"}]
        })));
        assert!(secrets.contains_in_json(&serde_json::json!({
            "nested": {"private-value-123": {"type": "string"}}
        })));
        assert!(!secrets.contains_in_json(&serde_json::json!({
            "description": "short", "enabled": true, "limit": 123
        })));
        let mut values = serde_json::json!({"nested": ["prefix private-value-123 suffix"]});
        assert!(secrets.redact_json_values(&mut values).unwrap());
        assert_eq!(values["nested"][0], "prefix [redacted: EXAMPLE] suffix");
        let mut key = serde_json::json!({"nested": {"private-value-123": "value"}});
        assert!(secrets.redact_json_values(&mut key).is_err());
    }

    #[test]
    fn expanded_values_are_not_expanded_again() {
        let reader = env(&[("A", "${B}"), ("B", "nested")]);
        assert_eq!(expand("${A}", &reader).unwrap(), "${B}");
    }
}
