//! Why a store operation failed.

use crate::query::QueryError;
use recode_core::Coded;
use recode_core::names::PRODUCT;

/// Why a store operation failed. Every variant has a stable code; see [`Coded::code`].
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Another process held the write lock for longer than the busy timeout.
    #[error("the database is busy: another process held it for too long; try again")]
    Busy,
    /// SQLite reported an error this crate has no better name for.
    #[error("database error: {0}")]
    Sqlite(#[source] rusqlite::Error),
    /// A file or directory next to the database could not be used.
    #[error("could not use `{path}`: {message}")]
    Io {
        /// The file or directory.
        path: String,
        /// What the operating system said.
        message: String,
    },
    /// The file exists and is not one of ours.
    #[error("`{path}` is not a {product} database", product = PRODUCT)]
    NotAStore {
        /// The file that was opened.
        path: String,
    },
    /// The file was written by a build with a newer schema.
    #[error(
        "this database was written by a newer build (schema version {found}; this build reads up to {supported}). Upgrade to open it"
    )]
    NewerSchema {
        /// The schema version of the file.
        found: i64,
        /// The newest schema version this build knows.
        supported: i64,
    },
    /// A stored value could not be read back.
    #[error("stored data is damaged: {0}")]
    Corrupt(String),

    /// No take has this id.
    #[error("no take with id `{0}`")]
    NoSuchTake(String),
    /// More than one take's id starts with what was given.
    #[error("`{prefix}` matches {count} takes; give more characters")]
    AmbiguousTake {
        /// What was given.
        prefix: String,
        /// How many takes it matches.
        count: u64,
    },
    /// A take with this id is already stored.
    #[error("a take with id `{0}` already exists")]
    TakeExists(String),
    /// The take's fields contradict each other or are empty where they must not be.
    #[error("the take is not valid: {0}")]
    BadTake(String),
    /// Another run is already driving the take.
    #[error("take `{take}` is already being worked on by run `{run}`")]
    TakeBusy {
        /// The take.
        take: String,
        /// The run that is driving it.
        run: String,
    },

    /// The take does not hold a message with this id.
    #[error("no message `{message}` in take `{take}`")]
    NoSuchMessage {
        /// The take that was searched.
        take: String,
        /// The message id that was not found.
        message: String,
    },
    /// The take already holds a message with this id.
    #[error("message `{message}` is already stored in take `{take}`")]
    DuplicateMessage {
        /// The take.
        take: String,
        /// The message id.
        message: String,
    },
    /// The message cannot be stored as it is: its id is not a message id, or its timestamp is
    /// beyond what the database can hold.
    #[error("the message is not valid: {0}")]
    BadMessage(String),
    /// The summary is not a bounce summary, or the bounce keeps messages it cannot keep.
    #[error("the bounce point is not valid: {0}")]
    BadBounce(String),
    /// The saved context changed after the caller inspected it.
    #[error("the conversation changed after inspection; inspect it again")]
    ContextChanged,
    /// A turn is running, its process died and the conversation was not opened since, or a call has no answer.
    #[error("the conversation has active or unresolved work and cannot be compacted")]
    ContextNotIdle,

    /// The text cannot be a tag.
    #[error("`{tag}` cannot be used as a tag: {reason}")]
    BadTag {
        /// The tag as given.
        tag: String,
        /// What is wrong with it.
        reason: String,
    },
    /// The take would carry more tags than allowed.
    #[error("a take can carry at most {limit} tags")]
    TooManyTags {
        /// The most tags a take can carry.
        limit: usize,
    },

    /// No run has this id.
    #[error("no run with id `{0}`")]
    NoSuchRun(String),
    /// A run with this id is already journaled.
    #[error("a run with id `{0}` already exists")]
    RunExists(String),
    /// The run has ended, so nothing more can be journaled against it.
    #[error("run `{run}` is not running (it is {state})")]
    RunNotRunning {
        /// The run.
        run: String,
        /// The state it is in.
        state: String,
    },
    /// No model call or tool call matches.
    #[error("no such call: {0}")]
    NoSuchCall(String),
    /// The call already has an outcome. A call marked lost by recovery stays lost.
    #[error("call {call} is already closed (it is {state})")]
    CallNotOpen {
        /// Which call, in words.
        call: String,
        /// The outcome it already has.
        state: String,
    },
    /// The spend claim has already ended: released, or settled.
    #[error("spend claim {claim} has already ended (it is {state})")]
    ClaimNotOpen {
        /// Which claim, in words.
        claim: String,
        /// How it ended.
        state: String,
    },
    /// The call cannot be journaled as it is: its model is not written `connection/model`.
    #[error("the call is not valid: {0}")]
    BadCall(String),
    /// The run already has an intent for this call id.
    #[error("tool call `{call_id}` is already recorded for run `{run}`")]
    DuplicateToolCall {
        /// The run.
        run: String,
        /// The call id the model issued.
        call_id: String,
    },

    /// The key is empty, too long, or contains control characters.
    #[error("`{0}` cannot be used as a key")]
    BadKey(String),

    /// The document is not valid `recode-take@v2`, or could not be stored back unchanged.
    #[error("the export cannot be imported: {0}")]
    BadExport(String),
    /// The document is in a format this build does not read.
    #[error("the export is in format `{found}`; this build reads `{expected}`")]
    UnsupportedExport {
        /// The format the document names.
        found: String,
        /// The format this build reads.
        expected: &'static str,
    },

    /// A reel query did not parse.
    #[error(transparent)]
    Query(#[from] QueryError),
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                StoreError::Busy
            }
            _ => StoreError::Sqlite(error),
        }
    }
}

impl Coded for StoreError {
    fn code(&self) -> &'static str {
        match self {
            StoreError::Busy => "store_busy",
            StoreError::Sqlite(_) => "store_failed",
            StoreError::Io { .. } => "store_io",
            StoreError::NotAStore { .. } => "not_a_store",
            StoreError::NewerSchema { .. } => "store_too_new",
            StoreError::Corrupt(_) => "store_corrupt",
            StoreError::NoSuchTake(_) => "no_such_take",
            StoreError::AmbiguousTake { .. } => "ambiguous_take",
            StoreError::TakeExists(_) => "take_exists",
            StoreError::BadTake(_) => "bad_take",
            StoreError::TakeBusy { .. } => "take_busy",
            StoreError::NoSuchMessage { .. } => "no_such_message",
            StoreError::DuplicateMessage { .. } => "duplicate_message",
            StoreError::BadMessage(_) => "bad_message",
            StoreError::BadBounce(_) => "bad_bounce",
            StoreError::ContextChanged => "context_changed",
            StoreError::ContextNotIdle => "context_not_idle",
            StoreError::BadTag { .. } => "bad_tag",
            StoreError::TooManyTags { .. } => "too_many_tags",
            StoreError::NoSuchRun(_) => "no_such_run",
            StoreError::RunExists(_) => "run_exists",
            StoreError::RunNotRunning { .. } => "run_not_running",
            StoreError::NoSuchCall(_) => "no_such_call",
            StoreError::CallNotOpen { .. } => "call_not_open",
            StoreError::ClaimNotOpen { .. } => "claim_not_open",
            StoreError::BadCall(_) => "bad_call",
            StoreError::DuplicateToolCall { .. } => "duplicate_tool_call",
            StoreError::BadKey(_) => "bad_key",
            StoreError::BadExport(_) => "bad_export",
            StoreError::UnsupportedExport { .. } => "unsupported_export",
            StoreError::Query(error) => error.code(),
        }
    }

    /// Only a busy database is worth trying again unchanged.
    fn retryable(&self) -> bool {
        matches!(self, StoreError::Busy)
    }
}

/// A stored value that this build cannot read.
pub(crate) fn corrupt(what: &str, value: impl std::fmt::Display) -> StoreError {
    StoreError::Corrupt(format!("{what} `{value}` is not one this build knows"))
}

/// The largest number an INTEGER column holds. Times, counts and costs are `u64` in the API and
/// signed 64-bit in the file, so anything above this cannot be stored.
pub(crate) const LARGEST_STORED: u64 = i64::MAX as u64;

/// `value` for an error message when it came from outside and may be anything: on one line, and
/// cut short so a hostile value cannot flood a log or a screen.
pub(crate) fn shown(value: &str) -> String {
    const LIMIT: usize = 64;
    let mut out: String = value
        .chars()
        .take(LIMIT)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if value.chars().nth(LIMIT).is_some() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_is_the_only_retryable_error() {
        assert!(StoreError::Busy.retryable());
        assert_eq!(StoreError::Busy.code(), "store_busy");
        let other = StoreError::NoSuchTake("tk_x".into());
        assert!(!other.retryable());
        assert_eq!(other.code(), "no_such_take");
    }

    #[test]
    fn messages_name_the_product_and_the_versions() {
        let error = StoreError::NotAStore {
            path: "/x/y.db".into(),
        };
        assert_eq!(error.to_string(), "`/x/y.db` is not a Recodeing database");
        let newer = StoreError::NewerSchema {
            found: 9,
            supported: 4,
        };
        let text = newer.to_string();
        assert!(text.contains("schema version 9"), "{text}");
        assert!(text.contains("up to 4"), "{text}");
        assert_eq!(newer.code(), "store_too_new");
    }

    #[test]
    fn outside_values_are_shown_on_one_line_and_cut_short() {
        assert_eq!(shown("tk_abc"), "tk_abc");
        assert_eq!(shown("a\nb\u{1b}[31mc"), "a b [31mc");
        let long = "x".repeat(500);
        let cut = shown(&long);
        assert_eq!(cut.chars().count(), 65);
        assert!(cut.ends_with('…'));
        assert_eq!(shown(&"y".repeat(64)), "y".repeat(64));
        assert_eq!(StoreError::BadMessage("x".into()).code(), "bad_message");
    }

    #[test]
    fn query_errors_keep_their_own_code() {
        let error = StoreError::from(QueryError::UnterminatedQuote);
        assert_eq!(error.code(), "query_unterminated_quote");
    }
}
