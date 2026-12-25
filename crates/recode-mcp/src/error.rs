//! This crate's error type.

use recode_core::Coded;

/// Everything that can go wrong while configuring, starting or talking to an MCP server.
///
/// The text is fit to show a person. This crate itself only ever puts the names of environment
/// variables and headers into it, never their values. Where the text quotes a server (its
/// stderr, its own error message), the values that server was given from the environment are
/// taken out first and the quote is kept short; see [`crate::expand::Secrets`] for what that
/// does and does not catch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpError {
    /// The server's settings entry cannot be used as written.
    #[error("MCP server `{server}` is not configured correctly: {reason}")]
    Config { server: String, reason: String },
    /// A `${NAME}` in `env` or `headers` names a variable that is not set and has no default.
    #[error(
        "MCP server `{server}` needs the environment variable `{name}`, which is not set (use `${{{name}:-default}}` to give a default)"
    )]
    MissingEnv { server: String, name: String },
    /// No server with this name is configured.
    #[error("no MCP server named `{0}` is configured")]
    UnknownServer(String),
    /// No tool with this name is offered by any running server.
    #[error("no MCP tool named `{0}`")]
    UnknownTool(String),
    /// The server is running but does not offer this tool: it never listed it, it stopped
    /// listing it, the tool was left out as unusable, or `include_tools` leaves it out.
    #[error("MCP server `{server}` does not offer a tool named `{tool}`")]
    ToolNotOffered { server: String, tool: String },
    /// The tool was offered from the list its server gave last time, and the server, started for
    /// this call, describes it differently now.
    #[error(
        "MCP server `{server}` was started for this call and describes `{tool}` differently than \
         when it was offered, so the call was not sent; look at its current description first"
    )]
    ToolChanged { server: String, tool: String },
    /// The server exists but is not running.
    #[error("MCP server `{server}` is not running: {state}")]
    NotReady { server: String, state: String },
    /// The server could not be started or did not complete its first exchange.
    #[error("MCP server `{server}` did not start: {reason}")]
    StartFailed { server: String, reason: String },
    /// The server did not finish starting before its deadline.
    #[error("MCP server `{server}` did not finish starting within {millis} ms")]
    StartTimeout { server: String, millis: u64 },
    /// The server answered a request with a JSON-RPC error.
    #[error("MCP server `{server}` answered with an error (code {code}): {message}")]
    Protocol {
        server: String,
        code: i64,
        message: String,
    },
    /// The connection broke, or the server process went away.
    #[error("the connection to MCP server `{server}` failed: {reason}")]
    Transport { server: String, reason: String },
    /// The server did not answer in time. Whether it did the work is unknown.
    #[error(
        "MCP server `{server}` did not answer within {millis} ms; whether it did the work is unknown"
    )]
    Timeout { server: String, millis: u64 },
    /// The request was cancelled from our side.
    #[error("the request to MCP server `{server}` was cancelled")]
    Cancelled { server: String },
    /// The server wants an OAuth login before it will answer.
    #[error("MCP server `{server}` needs a login (OAuth) before it can be used")]
    NeedsLogin {
        server: String,
        /// The `WWW-Authenticate` challenge the server sent, when it sent one.
        challenge: Option<String>,
    },
    /// The OAuth login did not complete.
    #[error("login to MCP server `{server}` failed: {reason}")]
    Login { server: String, reason: String },
    /// A file this crate owns could not be read or written.
    #[error("could not read or write `{path}`: {reason}")]
    Io { path: String, reason: String },
    /// The server sent something this client does not handle.
    #[error("MCP server `{server}` sent something this client cannot use: {reason}")]
    Unsupported { server: String, reason: String },
    /// Tool metadata resembles a credential, or a definition repeats a protected value supplied
    /// to the server.
    #[error(
        "MCP server `{server}` advertised credential-like tool metadata or a protected environment value"
    )]
    SensitiveToolMetadata { server: String },
    /// A protected value occurred where changing a result would corrupt its structure or bytes.
    #[error(
        "MCP server `{server}` returned a protected environment value in a structured key or image payload; the result was withheld"
    )]
    SensitiveToolResult { server: String },
}

impl Coded for McpError {
    fn code(&self) -> &'static str {
        match self {
            McpError::Config { .. } => "mcp_config_invalid",
            McpError::MissingEnv { .. } => "mcp_missing_env",
            McpError::UnknownServer(_) => "mcp_unknown_server",
            McpError::UnknownTool(_) | McpError::ToolNotOffered { .. } => "mcp_unknown_tool",
            McpError::ToolChanged { .. } => "mcp_tool_changed",
            McpError::NotReady { .. } => "mcp_not_ready",
            McpError::StartFailed { .. } => "mcp_start_failed",
            McpError::StartTimeout { .. } => "mcp_start_timeout",
            McpError::Protocol { .. } => "mcp_protocol_error",
            McpError::Transport { .. } => "mcp_transport_error",
            McpError::Timeout { .. } => "mcp_timeout",
            McpError::Cancelled { .. } => "mcp_cancelled",
            McpError::NeedsLogin { .. } => "mcp_needs_login",
            McpError::Login { .. } => "mcp_login_failed",
            McpError::Io { .. } => "mcp_io",
            McpError::Unsupported { .. } => "mcp_unsupported",
            McpError::SensitiveToolMetadata { .. } => "mcp_sensitive_metadata",
            McpError::SensitiveToolResult { .. } => "mcp_sensitive_result",
        }
    }

    /// Only a start that ran out of time may succeed if simply tried again. A tool call that
    /// timed out or lost its connection may already have had its effect, so it is never retried
    /// on its own.
    fn retryable(&self) -> bool {
        matches!(self, McpError::StartTimeout { .. })
    }
}

impl McpError {
    pub(crate) fn io(path: &std::path::Path, error: impl std::fmt::Display) -> Self {
        McpError::Io {
            path: path.display().to_string(),
            reason: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_and_messages_name_the_server() {
        let error = McpError::MissingEnv {
            server: "db".into(),
            name: "DB_TOKEN".into(),
        };
        assert_eq!(error.code(), "mcp_missing_env");
        let text = error.to_string();
        assert!(
            text.contains("`db`") && text.contains("`DB_TOKEN`"),
            "{text}"
        );
        assert!(text.contains("${DB_TOKEN:-default}"), "{text}");
        assert!(!error.retryable());
        let metadata = McpError::SensitiveToolMetadata {
            server: "db".into(),
        };
        assert_eq!(metadata.code(), "mcp_sensitive_metadata");
        assert!(!metadata.retryable());
        let result = McpError::SensitiveToolResult {
            server: "db".into(),
        };
        assert_eq!(result.code(), "mcp_sensitive_result");
        assert!(!result.retryable());
        assert!(
            McpError::StartTimeout {
                server: "db".into(),
                millis: 10
            }
            .retryable()
        );
        let envelope = recode_core::error::envelope(&McpError::UnknownServer("x".into()));
        assert_eq!(envelope["error"]["code"], "mcp_unknown_server");
    }
}
