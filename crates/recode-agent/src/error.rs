//! What ends a turn, or keeps an agent from being set up. Each kind has a code that stays the same.

use crate::{budget, clean_text, recovery};
use recode_core::{Coded, LlmError};

/// An error from setting up or running the agent.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("cannot open project directory: {0}")]
    Project(#[from] std::io::Error),
    #[error("cannot set up the permission gate: {0}")]
    Gate(#[from] recode_gate::GateError),
    #[error("model request failed: {message}")]
    Model { code: &'static str, message: String },
    #[error("storage failed: {0}")]
    Store(#[from] recode_store::StoreError),
    #[error("cannot encode the conversation")]
    Encoding(#[from] serde_json::Error),
    #[error("{0}")]
    Session(String),
    #[error("credential-like text could not be safely handled; the turn stopped")]
    Redaction,
    /// The model kept writing something shaped like a credential. Says which shape.
    #[error(
        "the model's reply looked like it held a credential ({0}), so the turn stopped; nothing of that reply was saved or run"
    )]
    ReplyWithheld(String),
    #[error("cannot select skills: {0}")]
    Skill(String),
    #[error("cannot run the riff: {0}")]
    Riff(String),
    #[error("the message was not sent: {0}")]
    Hook(String),
    #[error("could not go back: {0}")]
    Rewind(String),
    /// Files were to move, and a turn is running in the project.
    #[error(transparent)]
    NotIdle(#[from] recovery::NotIdle),
    #[error("/mcp: {0}")]
    Mcp(String),
    #[error("model did not complete the turn: {0}")]
    Stop(String),
    #[error("the turn reached its limit of {0} model requests")]
    Limit(usize),
    #[error("the turn stopped: the same `{tool}` call failed {times} times in a row")]
    Stuck { tool: String, times: u32 },
    #[error("keep rolling stopped: {0}")]
    Rolling(String),
    /// The person's check of what a helper proposes did not come to an end that says anything.
    #[error("the check of the helper's proposal: {0}")]
    ProposalCheck(String),
    #[error(transparent)]
    Budget(#[from] budget::BudgetError),
}

impl AgentError {
    /// Whether a turn that was cancelled ended with this error for no other reason than that.
    pub fn is_only_a_stop(&self) -> bool {
        matches!(self, Self::Stop(_)) || self.code() == "cancelled"
    }
}

impl Coded for AgentError {
    fn code(&self) -> &'static str {
        match self {
            Self::Project(_) => "project_error",
            Self::Gate(error) => error.code(),
            Self::Model { code, .. } => code,
            Self::Store(error) => error.code(),
            Self::Encoding(_) => "encoding_error",
            Self::Session(_) => "session_error",
            Self::Redaction | Self::ReplyWithheld(_) => "redaction_blocked",
            Self::Skill(_) => "skill_error",
            Self::Riff(_) => "riff_error",
            Self::Hook(_) => "hook_blocked",
            Self::Rewind(_) => "rewind_refused",
            Self::NotIdle(error) => error.code(),
            Self::Mcp(_) => "mcp_error",
            Self::Stop(_) => "turn_incomplete",
            Self::Limit(_) => "turn_limit",
            Self::Stuck { .. } => "identical_failures",
            Self::Rolling(_) => "keep_rolling_stopped",
            Self::ProposalCheck(_) => "proposal_check_failed",
            Self::Budget(error) => error.code(),
        }
    }
}

impl From<LlmError> for AgentError {
    fn from(error: LlmError) -> Self {
        let message =
            clean_text(&error.to_string()).unwrap_or_else(|_| "provider returned an error".into());
        Self::Model {
            code: error.code(),
            message,
        }
    }
}
