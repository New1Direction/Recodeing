//! Errors for bots. Every variant carries a stable code through [`recode_core::Coded`].

use recode_core::Coded;

/// A result with [`BotsError`].
pub type Result<T> = std::result::Result<T, BotsError>;

/// What went wrong in the bots layer.
#[derive(Debug, thiserror::Error)]
pub enum BotsError {
    #[error("bots database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("bots file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("bots data error: {0}")]
    Json(#[from] serde_json::Error),
    #[error(
        "the bots database was written by a newer build (schema version {found}; this build reads up to {supported})"
    )]
    NewerSchema { found: i64, supported: i64 },
    #[error("{0} is not a Recodeing bots database")]
    NotOurs(String),
    #[error("{kind} `{id}` was not found")]
    NotFound { kind: &'static str, id: String },
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("not allowed: {0}")]
    Denied(String),
    #[error("limit reached: {0}")]
    Limit(String),
    #[error("the controller lease is held by another process (epoch {epoch})")]
    LeaseHeld { epoch: i64 },
    #[error("git failed: {0}")]
    Git(String),
    #[error("GitHub request failed: {0}")]
    GitHub(String),
    #[error("Linear request failed: {0}")]
    Linear(String),
    #[error("Slack request failed: {0}")]
    Slack(String),
    #[error("worker environment failed: {0}")]
    Environment(String),
    #[error("external process failed: {0}")]
    Process(String),
}

impl Coded for BotsError {
    fn code(&self) -> &'static str {
        match self {
            Self::Db(_) => "bots_db",
            Self::Io(_) => "bots_io",
            Self::Json(_) => "bots_json",
            Self::NewerSchema { .. } => "bots_store_too_new",
            Self::NotOurs(_) => "bots_store_foreign",
            Self::NotFound { .. } => "bots_not_found",
            Self::Invalid(_) => "bots_invalid",
            Self::Conflict(_) => "bots_conflict",
            Self::Denied(_) => "bots_denied",
            Self::Limit(_) => "bots_limit",
            Self::LeaseHeld { .. } => "bots_lease_held",
            Self::Git(_) => "bots_git",
            Self::GitHub(_) => "bots_github",
            Self::Linear(_) => "bots_linear",
            Self::Slack(_) => "bots_slack",
            Self::Environment(_) => "bots_environment",
            Self::Process(_) => "bots_process",
        }
    }
}

impl BotsError {
    pub(crate) fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }

    pub(crate) fn not_found(kind: &'static str, id: impl Into<String>) -> Self {
        Self::NotFound {
            kind,
            id: id.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_snake_case() {
        let errors = [
            BotsError::invalid("x"),
            BotsError::not_found("bot", "b"),
            BotsError::Conflict("c".into()),
            BotsError::Denied("d".into()),
            BotsError::Limit("l".into()),
            BotsError::LeaseHeld { epoch: 2 },
            BotsError::Linear("l".into()),
            BotsError::Slack("s".into()),
        ];
        for error in errors {
            let code = error.code();
            assert!(code.starts_with("bots_"), "{code}");
            assert!(code.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }
}
