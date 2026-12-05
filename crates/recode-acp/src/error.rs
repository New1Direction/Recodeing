//! Errors from serving an ACP connection.

use recode_core::Coded;

/// Why the ACP connection stopped with an error.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    /// The transport or the protocol layer failed: stdin or stdout broke, or the client sent
    /// something the connection cannot go on from.
    #[error("the ACP connection failed: {0}")]
    Connection(String),
}

impl Coded for AcpError {
    fn code(&self) -> &'static str {
        match self {
            Self::Connection(_) => "acp_connection",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_failure_has_a_stable_code() {
        let error = AcpError::Connection("stdin closed mid-line".into());
        assert_eq!(error.code(), "acp_connection");
        assert!(error.to_string().contains("stdin closed mid-line"));
    }
}
