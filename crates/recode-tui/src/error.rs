//! The terminal UI's error, with the code every error carries.

use recode_core::Coded;
use std::io;

#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    #[error("terminal I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("agent failed: {0}")]
    Agent(#[from] recode_agent::AgentError),
}

impl Coded for TuiError {
    fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "tui_io",
            Self::Agent(error) => error.code(),
        }
    }

    fn retryable(&self) -> bool {
        match self {
            Self::Io(_) => false,
            Self::Agent(error) => error.retryable(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_error_has_its_own_code_and_an_agent_error_keeps_the_agents() {
        assert_eq!(TuiError::from(io::Error::other("closed")).code(), "tui_io");
        let agent = TuiError::from(recode_agent::AgentError::Redaction);
        assert_eq!(agent.code(), "redaction_blocked");
    }
}
