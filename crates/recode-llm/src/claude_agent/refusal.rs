//! Reading a refusal out of Claude Code's stream-json output.
//!
//! When the model's safeguards decline a request, Claude Code reports it twice: an `assistant`
//! line it writes itself (`error: "invalid_request"`, `message.stop_reason: "refusal"`,
//! `message.stop_details: {type, category, explanation}`, `message.model: "<synthetic>"`), and a
//! failed `result`. The API's own `message_delta` may carry the same `stop_reason` first. Either
//! one makes the request end with [`StopReason::Refusal`], not with an error, so the agent can see
//! that the provider declined rather than that the stream broke.
//!
//! # Limits
//!
//! - Only `stop_reason: "refusal"` counts. A refusal Claude Code describes in its text alone is
//!   still an error.
//! - The category and explanation are the provider's words: trimmed and cut to a fixed length,
//!   and otherwise passed on as they are.

use recode_core::StopReason;
use serde_json::Value;

/// The most characters kept from the provider's category or explanation.
const MAX_DETAIL_CHARS: usize = 400;

/// The refusal an `assistant` line's `message` reports, if it reports one.
pub(super) fn from_message(message: Option<&Value>) -> Option<StopReason> {
    let message = message?;
    refusal(message.get("stop_reason"), message.get("stop_details"))
}

/// The refusal a `message_delta` stream event's `delta` reports, if it reports one.
pub(super) fn from_delta(delta: Option<&Value>) -> Option<StopReason> {
    let delta = delta?;
    refusal(delta.get("stop_reason"), delta.get("stop_details"))
}

fn refusal(stop_reason: Option<&Value>, details: Option<&Value>) -> Option<StopReason> {
    if stop_reason.and_then(Value::as_str) != Some("refusal") {
        return None;
    }
    let detail = |key: &str| {
        details
            .and_then(|d| d.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| text.chars().take(MAX_DETAIL_CHARS).collect::<String>())
    };
    Some(StopReason::Refusal {
        category: detail("category"),
        explanation: detail("explanation"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_refusal_keeps_its_category_and_explanation() {
        let message = json!({
            "model": "<synthetic>",
            "stop_reason": "refusal",
            "stop_details": {"type": "refusal", "category": "cyber", "explanation": "  Blocked.  "}
        });
        assert_eq!(
            from_message(Some(&message)),
            Some(StopReason::Refusal {
                category: Some("cyber".into()),
                explanation: Some("Blocked.".into()),
            })
        );
    }

    #[test]
    fn only_a_refusal_stop_reason_counts() {
        assert_eq!(from_delta(Some(&json!({"stop_reason": "end_turn"}))), None);
        assert_eq!(from_message(Some(&json!({"content": []}))), None);
        assert_eq!(from_message(None), None);
        assert_eq!(
            from_delta(Some(&json!({"stop_reason": "refusal"}))),
            Some(StopReason::Refusal {
                category: None,
                explanation: None
            })
        );
    }

    #[test]
    fn long_details_are_cut() {
        let long = "x".repeat(MAX_DETAIL_CHARS + 50);
        let delta = json!({"stop_reason": "refusal", "stop_details": {"explanation": long}});
        let Some(StopReason::Refusal { explanation, .. }) = from_delta(Some(&delta)) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            explanation.map(|e| e.chars().count()),
            Some(MAX_DETAIL_CHARS)
        );
    }
}
