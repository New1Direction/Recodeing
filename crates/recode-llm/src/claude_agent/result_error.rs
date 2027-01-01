//! What a failed Claude Code `result` line means, as an [`LlmError`].
//!
//! # Limits
//!
//! - The kind of failure is read from Claude Code's own fields (`api_error_status`, the
//!   `assistant` line's `error`, a rejected rate-limit event) and, for a sign-in problem, its
//!   text. A failure none of those describe is a broken stream.

use super::CONNECTION;
use recode_core::LlmError;
use serde_json::Value;

/// The error of a reply that had begun. Claude Code reports a failed request after whatever it streamed, and by then the
/// provider may have done work that it bills for: a broken stream of unknown cost, whatever caused it.
pub(super) fn part_way(error: LlmError) -> LlmError {
    let what = match error {
        LlmError::Stream { message } => message,
        other => other.to_string(),
    };
    let message = format!("Claude Code reported an error part-way through the reply: {what}");
    LlmError::Stream { message }
}

/// The error a failed `result` line reports. `assistant_error` is the `error` of the turn's
/// `assistant` line and `rejected_rate_limit` the turn's rejected rate-limit event, if any.
pub(super) fn map_result_error(
    msg: &Value,
    api_status: Option<u16>,
    assistant_error: Option<&str>,
    rejected_rate_limit: Option<&Value>,
) -> LlmError {
    let raw_text = msg
        .get("result")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            msg.get("errors").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        })
        .unwrap_or_default()
        .replace("Please run /login", "Run `claude auth login` in a terminal");

    let is_rate_limit = assistant_error == Some("rate_limit")
        || (rejected_rate_limit.is_some() && api_status == Some(429));
    if is_rate_limit {
        let window = rejected_rate_limit
            .and_then(|r| r.get("rateLimitType"))
            .and_then(Value::as_str)
            .map(|s| s.replace('_', " "));
        let base = if raw_text.trim().is_empty() {
            match window {
                Some(w) => format!("Claude plan usage limit reached ({w})."),
                None => "Claude plan usage limit reached.".to_string(),
            }
        } else {
            raw_text
        };
        return LlmError::Plan {
            connection: CONNECTION.to_string(),
            code: "plan_refused".to_string(),
            message: base,
        };
    }

    let is_auth = assistant_error == Some("authentication_failed")
        || api_status == Some(401)
        || raw_text.contains("claude auth login")
        || raw_text.to_ascii_lowercase().contains("not logged in");
    if is_auth {
        return LlmError::Auth {
            connection: CONNECTION.to_string(),
            status: api_status.unwrap_or(401),
        };
    }

    if let Some(status) = api_status {
        if status == 529 {
            return LlmError::Overloaded {
                connection: CONNECTION.to_string(),
                status,
            };
        }
        if status >= 500 {
            return LlmError::Server {
                status,
                message: if raw_text.trim().is_empty() {
                    format!("Anthropic returned HTTP {status} via Claude Code")
                } else {
                    raw_text
                },
            };
        }
        if status >= 400 {
            return LlmError::InvalidRequest {
                status,
                message: if raw_text.trim().is_empty() {
                    format!("Claude Code request failed (HTTP {status})")
                } else {
                    raw_text
                },
            };
        }
    }

    LlmError::Stream {
        message: if raw_text.trim().is_empty() {
            "Claude Code could not finish its reply".to_string()
        } else {
            raw_text
        },
    }
}
