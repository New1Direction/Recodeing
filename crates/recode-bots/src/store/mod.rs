//! Reads and writes for `bots.db`. Every function takes a connection or transaction, so callers
//! choose the transaction boundary. Text from people, models, repositories and tools is redacted
//! with `recode-redact@v1` before it is stored.

pub mod artifacts;
pub mod bots;
pub mod boxes;
pub mod events;
pub mod inbox;
pub mod links;
pub mod memory;
pub mod notifications;
pub mod ops;
pub mod portals;
pub mod releases;
pub mod runs;
pub mod tasks;
pub mod triggers;

use crate::error::Result;
use rusqlite::types::Value;

/// Longest text stored in one field. Longer text is cut with a marker.
pub const MAX_TEXT: usize = 64 * 1024;

/// Redact secrets and bound the length.
pub fn clean(text: &str) -> String {
    let (redacted, _) = recode_tape::redact::redact_string(text);
    if redacted.len() <= MAX_TEXT {
        return redacted;
    }
    let mut end = MAX_TEXT;
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[cut: {} more bytes]",
        &redacted[..end],
        redacted.len() - end
    )
}

/// Redact every string inside a JSON value.
pub fn clean_json(value: &serde_json::Value) -> serde_json::Value {
    recode_tape::redact::redact(value).0
}

pub(crate) fn to_json<T: serde::Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

pub(crate) fn from_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    Ok(serde_json::from_str(text)?)
}

/// Turn an optional i64 column into a SQLite value.
pub(crate) fn opt_int(value: Option<i64>) -> Value {
    value.map_or(Value::Null, Value::Integer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_redacts_and_bounds() {
        let secret = "token sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let cleaned = clean(secret);
        assert!(!cleaned.contains("AAAAAAAAAAAAAAAAAAAA"), "{cleaned}");
        let long = "x".repeat(MAX_TEXT + 10);
        let cut = clean(&long);
        assert!(cut.contains("[cut: 10 more bytes]"));
    }
}
