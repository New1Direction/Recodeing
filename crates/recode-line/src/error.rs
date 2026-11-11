//! Errors raised while reading or writing protocol lines.

use recode_core::Coded;

/// Why a line could not be read, decoded or written.
///
/// Every variant that concerns an input line carries its 1-based line number, so a driver can
/// find the line it sent. Blank lines are counted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LineError {
    /// The line is not JSON at all.
    #[error("input line {line}: not valid JSON: {message}")]
    BadJson { line: u64, message: String },
    /// The line is JSON, but not an object.
    #[error("input line {line}: expected a JSON object, found {found}")]
    NotAnObject { line: u64, found: &'static str },
    /// A required field is absent.
    #[error("input line {line}: missing field `{field}`")]
    MissingField { line: u64, field: String },
    /// A field is present but has the wrong type or a value that is not allowed.
    #[error("input line {line}: field `{field}` {problem}")]
    BadField {
        line: u64,
        field: String,
        problem: String,
    },
    /// The `type` is not one this build accepts as input. `found` is the start of what the line
    /// said, with control characters replaced.
    #[error("input line {line}: unknown message type `{found}`")]
    UnknownType { line: u64, found: String },
    /// A content block has a `type` that cannot be part of a user message. `found` is the start
    /// of what the line said, with control characters replaced.
    #[error("input line {line}: content block {index} has unknown type `{found}`")]
    UnknownBlock {
        line: u64,
        index: usize,
        found: String,
    },
    /// A user message with no text, image or document in it.
    #[error("input line {line}: the message has no content")]
    EmptyMessage { line: u64 },
    /// The line is longer than the reader allows. The rest of the line was skipped.
    #[error("input line {line}: longer than {limit} bytes")]
    LineTooLong { line: u64, limit: usize },
    /// The line is not UTF-8.
    #[error("input line {line}: not valid UTF-8")]
    BadUtf8 { line: u64 },
    /// The underlying reader failed. No more lines can be read.
    #[error("could not read input after line {line}: {message}")]
    Read { line: u64, message: String },
    /// The underlying writer failed.
    #[error("could not write a line: {message}")]
    Write { message: String },
    /// A message could not be turned into JSON. Not expected to happen with this crate's types.
    #[error("could not encode a message: {message}")]
    Encode { message: String },
    /// An [`recode_core::AgentCommand`] that has no input line (for example a user message
    /// holding a tool result).
    #[error("this command cannot be sent as an input line: {reason}")]
    Unsendable { reason: String },
}

/// The longest piece of a line that an error repeats, in characters.
pub(crate) const QUOTE_MAX: usize = 64;

/// Text taken from a line, made fit to repeat in an error. A bad line is whatever its sender
/// wrote, and the error ends up on stdout, in logs and on terminals. So at most `max` characters
/// are kept (then `...`), and control characters and the characters that reorder text on screen
/// become U+FFFD.
pub(crate) fn quoted(text: &str, max: usize) -> String {
    let unsafe_to_show = |ch: char| {
        ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let mut chars = text.chars();
    let mut out: String = chars
        .by_ref()
        .take(max)
        .map(|ch| if unsafe_to_show(ch) { '\u{fffd}' } else { ch })
        .collect();
    if chars.next().is_some() {
        out.push_str("...");
    }
    out
}

impl LineError {
    /// The 1-based input line the error is about, when it is about one.
    pub fn line(&self) -> Option<u64> {
        match self {
            LineError::BadJson { line, .. }
            | LineError::NotAnObject { line, .. }
            | LineError::MissingField { line, .. }
            | LineError::BadField { line, .. }
            | LineError::UnknownType { line, .. }
            | LineError::UnknownBlock { line, .. }
            | LineError::EmptyMessage { line }
            | LineError::LineTooLong { line, .. }
            | LineError::BadUtf8 { line }
            | LineError::Read { line, .. } => Some(*line),
            LineError::Write { .. } | LineError::Encode { .. } | LineError::Unsendable { .. } => {
                None
            }
        }
    }

    /// Whether reading or writing has to stop after this error: the reader or the writer itself
    /// failed. After any other error the next line can still be read.
    pub fn is_fatal(&self) -> bool {
        matches!(self, LineError::Read { .. } | LineError::Write { .. })
    }
}

impl Coded for LineError {
    fn code(&self) -> &'static str {
        match self {
            LineError::BadJson { .. } => "bad_json",
            LineError::NotAnObject { .. } => "not_an_object",
            LineError::MissingField { .. } => "missing_field",
            LineError::BadField { .. } => "bad_field",
            LineError::UnknownType { .. } => "unknown_type",
            LineError::UnknownBlock { .. } => "unknown_block",
            LineError::EmptyMessage { .. } => "empty_message",
            LineError::LineTooLong { .. } => "line_too_long",
            LineError::BadUtf8 { .. } => "bad_utf8",
            LineError::Read { .. } => "read_failed",
            LineError::Write { .. } => "write_failed",
            LineError::Encode { .. } => "encode_failed",
            LineError::Unsendable { .. } => "unsendable",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_snake_case_and_distinct() {
        let errors = [
            LineError::BadJson {
                line: 1,
                message: "x".into(),
            },
            LineError::NotAnObject {
                line: 1,
                found: "an array",
            },
            LineError::MissingField {
                line: 1,
                field: "type".into(),
            },
            LineError::BadField {
                line: 1,
                field: "type".into(),
                problem: "must be a string".into(),
            },
            LineError::UnknownType {
                line: 1,
                found: "x".into(),
            },
            LineError::UnknownBlock {
                line: 1,
                index: 0,
                found: "x".into(),
            },
            LineError::EmptyMessage { line: 1 },
            LineError::LineTooLong { line: 1, limit: 8 },
            LineError::BadUtf8 { line: 1 },
            LineError::Read {
                line: 1,
                message: "x".into(),
            },
            LineError::Write {
                message: "x".into(),
            },
            LineError::Encode {
                message: "x".into(),
            },
            LineError::Unsendable { reason: "x".into() },
        ];
        let mut codes: Vec<&str> = errors.iter().map(Coded::code).collect();
        for code in &codes {
            assert!(
                code.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{code}"
            );
        }
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), errors.len());
        assert_eq!(errors[0].line(), Some(1));
        assert_eq!(errors[10].line(), None);
        assert!(errors[9].is_fatal());
        assert!(!errors[0].is_fatal());
        assert!(errors[0].to_string().contains("line 1"));
    }

    #[test]
    fn quoted_text_is_short_and_printable() {
        assert_eq!(quoted("dance", QUOTE_MAX), "dance");
        assert_eq!(quoted("", QUOTE_MAX), "");
        assert_eq!(quoted("abcdef", 3), "abc...");
        assert_eq!(quoted("abc", 3), "abc");
        // Counted in characters, so a cut never lands inside one.
        assert_eq!(quoted("\u{e9}\u{e9}\u{e9}\u{e9}", 2), "\u{e9}\u{e9}...");
        assert_eq!(
            quoted("a\u{1b}[2J\0\r\n\u{9b}\u{202e}b\u{2066}", QUOTE_MAX),
            "a\u{fffd}[2J\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}b\u{fffd}"
        );
    }
}
