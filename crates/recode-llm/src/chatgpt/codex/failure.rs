//! What a failure that Codex tells of is called here. It has the name that it has on the direct way.

use super::super::CONNECTION;
use crate::live_models::seconds_of;
use recode_core::LlmError;
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How Codex begins to say that OpenAI did not take a request, where it names no status (0.180.0). The last one is HTTP 500.
const NOT_TAKEN: [&str; 5] = [
    "Connection failed",
    "Selected model is at capacity",
    "Policy-restricted capacity is unavailable",
    "rate limit exceeded",
    "We\u{2019}re currently experiencing high demand",
];
/// How it begins when OpenAI may have had the request, and nobody knows what became of it.
const BROKE_OFF: [&str; 3] = [
    "stream disconnected",
    "request timed out",
    "Error while reading the server response",
];
/// Why it makes its line anew before a reply begins: once an hour, and when OpenAI no longer has the reply before. These
/// are OpenAI's words, and Codex begins them like a break.
const NEW_LINE: [&str; 2] = ["connection limit reached", "previous response"];

/// Codex's name for an error, and the HTTP status where it has one.
pub(super) fn kind_of(error: &Value) -> (&str, Option<u16>) {
    let info = &error["codexErrorInfo"];
    let Some((kind, about)) = info.as_object().and_then(|info| info.iter().next()) else {
        return (info.as_str().unwrap_or_default(), None);
    };
    let status = about["httpStatusCode"].as_u64();
    let status = status.and_then(|status| u16::try_from(status).ok());
    (kind.as_str(), status)
}

fn is_new_line(words: &str) -> bool {
    let words = words.to_lowercase();
    NEW_LINE.iter().any(|new| words.contains(new))
}

/// Whether Codex asks again because OpenAI did not take the request. `words` are Codex's, and `status` is the answer's.
pub(super) fn is_refused(words: &str, status: Option<u16>) -> bool {
    matches!(status, Some(400..))
        || NOT_TAKEN.iter().any(|begins| words.starts_with(begins))
        || is_new_line(words)
}

/// Whether Codex asks again because a line broke off while OpenAI may have worked.
pub(super) fn is_break(words: &str) -> bool {
    BROKE_OFF.iter().any(|begins| words.starts_with(begins)) && !is_new_line(words)
}

/// Codex gave up with `error`. `is_at_work` says that OpenAI had begun with a reply of `model`, or may have.
pub(super) fn of(error: &Value, is_at_work: bool, model: &str) -> LlmError {
    let connection = CONNECTION.to_string();
    let message = error["message"].as_str().unwrap_or("no reason").to_owned();
    let (kind, status) = kind_of(error);
    if kind == "contextWindowExceeded" {
        return LlmError::ContextOverflow { message };
    }
    // What was answered before the refusal is billed.
    if is_at_work {
        return LlmError::Stream { message };
    }
    // A refused request comes with OpenAI's answer.
    let answer = serde_json::from_str::<Value>(&message).ok();
    let answer = answer
        .as_ref()
        .and_then(|answer| answer.pointer("/error/message"));
    match (kind, status) {
        ("unauthorized", _) | (_, Some(401 | 403)) => LlmError::Auth {
            connection,
            status: status.unwrap_or(401),
        },
        ("serverOverloaded" | "policyCapacityUnavailable", _) | (_, Some(503 | 529)) => {
            LlmError::Overloaded {
                connection,
                status: status.unwrap_or(503),
            }
        }
        // It passes by itself. An allowance that is used up has another name.
        ("rateLimitExceeded", _) => LlmError::Overloaded {
            connection,
            status: 429,
        },
        (_, Some(429)) => LlmError::RateLimited {
            connection,
            retry_after_ms: wait(&message),
        },
        ("internalServerError", _) | (_, Some(500..)) => LlmError::Server {
            status: status.unwrap_or(500),
            message,
        },
        _ if message.starts_with(NOT_TAKEN[0]) => LlmError::NotConnected {
            connection,
            message,
        },
        ("modelNotFound", _) => LlmError::UnknownModel {
            connection,
            model: model.to_owned(),
        },
        (limit, _) if limit.ends_with("LimitExceeded") || limit.ends_with("BudgetExceeded") => {
            LlmError::Plan {
                connection,
                code: limit.to_owned(),
                message,
            }
        }
        _ => match answer.and_then(Value::as_str) {
            Some(words) => LlmError::InvalidRequest {
                status: 400,
                message: words.to_owned(),
            },
            None if kind == "badRequest" => LlmError::InvalidRequest {
                status: 400,
                message,
            },
            None => LlmError::Stream { message },
        },
    }
}

/// The milliseconds until the time at the end of `message`, which is written as `Try again at 2027-01-02 01:32:52 UTC.`
fn wait(message: &str) -> Option<u64> {
    let (_, at) = message.rsplit_once("Try again at ")?;
    let (date, time) = at.strip_suffix(" UTC.")?.split_once(' ')?;
    let day = u64::try_from(seconds_of(date)?).ok()?;
    let mut parts = time.splitn(3, ':').map(|part| part.parse::<u64>().ok());
    let (hours, minutes, seconds) = (parts.next()??, parts.next()??, parts.next()??);
    let at = Duration::from_secs(day + hours * 3_600 + minutes * 60 + seconds);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(at.saturating_sub(now).as_millis()).ok()
}
