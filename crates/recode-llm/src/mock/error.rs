//! Failures in a script.

use recode_core::LlmError;
use serde::{Deserialize, Serialize};

/// A scripted failure.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MockError {
    /// One of [`super::ERROR_CODES`].
    pub code: String,
    /// The error text, for the codes that carry one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// HTTP status for the codes that carry one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// For `rate_limited`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// `false`: `stream()` itself fails. `true`: the stream starts, sends about half the reply,
    /// then ends with the error.
    pub mid_stream: bool,
    /// For `network_error`: there was no connection, so nothing was sent.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unsent: bool,
}

impl MockError {
    /// A failure with this code, returned by `stream()` itself.
    pub fn code(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            ..Self::default()
        }
    }

    pub(super) fn to_llm_error(&self, connection: &str, model: &str) -> LlmError {
        let connection = connection.to_string();
        let message = self
            .message
            .clone()
            .unwrap_or_else(|| "scripted by the mock provider".to_string());
        match self.code.as_str() {
            "no_credentials" => LlmError::NoCredentials {
                connection,
                hint: message,
            },
            "auth_failed" => LlmError::Auth {
                connection,
                status: self.status.unwrap_or(401),
            },
            "rate_limited" => LlmError::RateLimited {
                connection,
                retry_after_ms: self.retry_after_ms,
            },
            "overloaded" => LlmError::Overloaded {
                connection,
                status: self.status.unwrap_or(529),
            },
            "invalid_request" => LlmError::InvalidRequest {
                status: self.status.unwrap_or(400),
                message,
            },
            "context_overflow" => LlmError::ContextOverflow { message },
            "provider_error" => LlmError::Server {
                status: self.status.unwrap_or(500),
                message,
            },
            "network_error" if self.unsent => LlmError::NotConnected {
                connection,
                message,
            },
            "network_error" => LlmError::Network {
                connection,
                message,
            },
            "timeout" => LlmError::Timeout {
                connection,
                idle_ms: 0,
            },
            "outcome_unknown" => LlmError::Incomplete,
            "cancelled" => LlmError::Cancelled,
            "unknown_model" => LlmError::UnknownModel {
                connection,
                model: model.to_string(),
            },
            "routing_error" => LlmError::Routing(message),
            "plan_refused" => LlmError::Plan {
                connection,
                code: "scripted".to_string(),
                message,
            },
            "stream_error" => LlmError::Stream { message },
            other => LlmError::Stream {
                message: format!("the mock script names an unknown error code `{other}`"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockStep;

    #[test]
    fn a_script_says_whether_a_request_without_an_answer_was_sent() {
        let scripted = |text: &str| {
            let error: MockError = serde_json::from_str(text).unwrap();
            error.to_llm_error("mock", "m")
        };
        let sent = scripted(r#"{"code":"network_error"}"#);
        assert_eq!(sent.failure_cost_micro_usd(), None);
        let unsent = scripted(r#"{"code":"network_error","unsent":true,"message":"no route"}"#);
        assert_eq!(unsent.failure_cost_micro_usd(), Some(0));
        assert!(unsent.to_string().contains("no route"), "{unsent}");
        for error in [sent, unsent] {
            let again = MockStep::fail_with(&error).error.unwrap();
            assert_eq!(again.to_llm_error("mock", "m"), error);
        }
    }
}
