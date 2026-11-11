//! Stable error codes.
//!
//! Library errors are `thiserror` enums whose `Display` text is fit to show a person and whose
//! [`Coded::code`] is a stable snake_case string that scripts may match on. Codes never change
//! meaning once shipped.

/// An error with a stable machine-readable code.
pub trait Coded {
    /// A stable snake_case identifier, for example `rate_limited`.
    fn code(&self) -> &'static str;

    /// Whether trying the same operation again could succeed without anyone changing anything.
    fn retryable(&self) -> bool {
        false
    }
}

/// Errors raised by this crate's own helpers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoreError {
    #[error("settings are invalid: {0}")]
    InvalidSettings(String),
    #[error("could not find a home directory; set HOME or RECODE_HOME")]
    NoHome,
    #[error("`{0}` is not a model reference; expected `connection/model`")]
    BadModelRef(String),
}

impl Coded for CoreError {
    fn code(&self) -> &'static str {
        match self {
            CoreError::InvalidSettings(_) => "invalid_settings",
            CoreError::NoHome => "no_home",
            CoreError::BadModelRef(_) => "bad_model_ref",
        }
    }
}

/// The JSON error envelope used by line out, the Control Room API and `--json` commands:
/// `{"ok": false, "error": {"code", "message", "retryable"}}`.
pub fn envelope(error: &(impl Coded + std::fmt::Display)) -> serde_json::Value {
    serde_json::json!({
        "ok": false,
        "error": { "code": error.code(), "message": error.to_string(), "retryable": error.retryable() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_shape() {
        let value = envelope(&CoreError::NoHome);
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], "no_home");
        assert_eq!(value["error"]["retryable"], false);
    }
}
