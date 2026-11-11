//! Small JSON helpers every adapter needs: collecting a tool call's input as it streams in, and
//! keeping provider error text to a sane length.
//!
//! # The tool-input rule
//!
//! Providers stream a tool call's input as fragments of JSON text. The fragments are joined and
//! parsed once, when the call ends ([`ToolInputBuffer::finish`]). The result is one of two things:
//!
//! - [`ToolInput::Valid`]: a JSON **object**. The call may run.
//! - [`ToolInput::Invalid`]: the text did not parse, or parsed to something that is not an
//!   object. The call must not run. In the normalized message it becomes a
//!   `Block::ToolCall` whose `input` is a JSON **string** holding the raw text, so
//!   `input.is_object()` is the one test a caller needs. [`crate::check_tool_calls`] applies it.
//!
//! An empty input is `{}`: that is what a tool with no arguments streams.
//!
//! # Limits
//!
//! Nothing here checks an input against the tool's schema. That is the tool's job.

use serde_json::{Map, Value};

/// Key used when an unparseable input has to be sent back to a provider that insists on an
/// object. This is the wrapper Anthropic's fine-grained tool streaming guide documents.
pub const INVALID_JSON_KEY: &str = "INVALID_JSON";

/// Collects the fragments of one tool call's input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolInputBuffer {
    raw: String,
}

impl ToolInputBuffer {
    /// An empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append the next fragment exactly as it arrived.
    pub fn push(&mut self, fragment: &str) {
        self.raw.push_str(fragment);
    }

    /// Everything collected so far.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Parse what was collected. See the module documentation for the rule.
    pub fn finish(self) -> ToolInput {
        ToolInput::parse(&self.raw)
    }
}

/// A tool call's input after parsing.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolInput {
    /// A JSON object. The call may run.
    Valid(Map<String, Value>),
    /// The raw text that did not parse to an object. The call must not run.
    Invalid(String),
}

impl ToolInput {
    /// Parse input text. Empty or whitespace-only text is `{}`.
    pub fn parse(raw: &str) -> ToolInput {
        if raw.trim().is_empty() {
            return ToolInput::Valid(Map::new());
        }
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => ToolInput::Valid(map),
            _ => ToolInput::Invalid(raw.to_string()),
        }
    }

    /// Classify an input that arrived already parsed (Gemini and Ollama send objects, not text).
    /// A missing input (`null`) is `{}`, the same as empty text.
    pub fn from_value(value: Value) -> ToolInput {
        match value {
            Value::Object(map) => ToolInput::Valid(map),
            Value::Null => ToolInput::Valid(Map::new()),
            Value::String(text) => ToolInput::Invalid(text),
            other => ToolInput::Invalid(other.to_string()),
        }
    }

    /// Whether the call may run.
    pub fn is_valid(&self) -> bool {
        matches!(self, ToolInput::Valid(_))
    }

    /// The value for `Block::ToolCall::input`: the object, or a JSON string holding the raw text.
    pub fn block_input(&self) -> Value {
        match self {
            ToolInput::Valid(map) => Value::Object(map.clone()),
            ToolInput::Invalid(raw) => Value::String(raw.clone()),
        }
    }

    /// The value to put where a provider requires an object: the object itself, or
    /// `{"INVALID_JSON": "<raw text>"}`.
    pub fn wire_input(&self) -> Value {
        match self {
            ToolInput::Valid(map) => Value::Object(map.clone()),
            ToolInput::Invalid(raw) => invalid_wrapper(raw),
        }
    }
}

/// `{"INVALID_JSON": "<raw text>"}`.
pub fn invalid_wrapper(raw: &str) -> Value {
    let mut map = Map::new();
    map.insert(INVALID_JSON_KEY.to_string(), Value::String(raw.to_string()));
    Value::Object(map)
}

/// Turn any `Block::ToolCall::input` into an object a provider will accept when a conversation is
/// replayed: objects pass through, the raw text of an invalid call is wrapped, anything else is
/// wrapped as its JSON text.
pub fn object_or_wrapped(input: &Value) -> Value {
    match input {
        Value::Object(_) => input.clone(),
        Value::String(raw) => invalid_wrapper(raw),
        other => invalid_wrapper(&other.to_string()),
    }
}

/// Cut `text` to at most `max_chars` characters, marking the cut. Used on provider error bodies so
/// an HTML error page does not become a screen-long message.
pub fn truncate(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push_str(" [...]");
    out
}

/// Split `text` into at most `pieces` non-empty parts on character boundaries. The parts joined
/// give `text` back. Used by the mock provider to stream a reply in several deltas.
pub fn split_text(text: &str, pieces: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let pieces = pieces.clamp(1, chars.len());
    let size = chars.len().div_ceil(pieces);
    chars
        .chunks(size)
        .map(|chunk| chunk.iter().collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fragments_join_into_an_object() {
        let mut buffer = ToolInputBuffer::new();
        for fragment in [
            "",
            "{\"path\": \"src/",
            "main.rs\", \"lines\"",
            ": [1, 20]}",
        ] {
            buffer.push(fragment);
        }
        assert_eq!(
            buffer.raw(),
            "{\"path\": \"src/main.rs\", \"lines\": [1, 20]}"
        );
        let input = buffer.finish();
        assert!(input.is_valid());
        assert_eq!(
            input.block_input(),
            json!({"path": "src/main.rs", "lines": [1, 20]})
        );
        assert_eq!(input.wire_input(), input.block_input());
    }

    #[test]
    fn empty_input_is_an_empty_object() {
        assert_eq!(ToolInputBuffer::new().finish().block_input(), json!({}));
        assert_eq!(ToolInput::parse("  \n").block_input(), json!({}));
    }

    #[test]
    fn cut_off_input_is_invalid_and_keeps_the_raw_text() {
        let input = ToolInput::parse("{\"path\": \"src/ma");
        assert!(!input.is_valid());
        assert_eq!(input.block_input(), json!("{\"path\": \"src/ma"));
        assert!(!input.block_input().is_object());
        assert_eq!(
            input.wire_input(),
            json!({"INVALID_JSON": "{\"path\": \"src/ma"})
        );
    }

    #[test]
    fn json_that_is_not_an_object_is_invalid() {
        assert!(!ToolInput::parse("[1, 2]").is_valid());
        assert!(!ToolInput::parse("\"text\"").is_valid());
        assert!(!ToolInput::parse("null").is_valid());
    }

    #[test]
    fn parsed_values_are_classified() {
        assert!(ToolInput::from_value(json!({"a": 1})).is_valid());
        assert_eq!(ToolInput::from_value(Value::Null).block_input(), json!({}));
        assert_eq!(
            ToolInput::from_value(json!([1])),
            ToolInput::Invalid("[1]".into())
        );
        assert_eq!(
            ToolInput::from_value(json!("{broken")),
            ToolInput::Invalid("{broken".into())
        );
    }

    #[test]
    fn replayed_inputs_are_always_objects() {
        assert_eq!(object_or_wrapped(&json!({"a": 1})), json!({"a": 1}));
        assert_eq!(
            object_or_wrapped(&json!("{oops")),
            json!({"INVALID_JSON": "{oops"})
        );
        assert_eq!(object_or_wrapped(&json!(7)), json!({"INVALID_JSON": "7"}));
    }

    #[test]
    fn truncate_marks_the_cut() {
        assert_eq!(truncate("  short  ", 10), "short");
        assert_eq!(truncate("abcdefghij", 4), "abcd [...]");
        assert_eq!(truncate("héllo", 2), "hé [...]");
    }

    #[test]
    fn split_text_round_trips_on_character_boundaries() {
        for (text, pieces) in [("hello world", 3), ("héllo ✓ 🎸", 4), ("a", 5), ("ab", 2)] {
            let parts = split_text(text, pieces);
            assert!(parts.len() <= pieces);
            assert!(parts.iter().all(|part| !part.is_empty()));
            assert_eq!(parts.concat(), text);
        }
        assert!(split_text("", 3).is_empty());
        assert_eq!(split_text("hello world", 3).len(), 3);
    }
}
