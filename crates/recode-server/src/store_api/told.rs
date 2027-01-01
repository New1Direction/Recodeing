//! What a saved chat tells a page besides the messages in it: what a helper reported, and how the last turn ended.

use recode_line::encode::stop_name;
use recode_store::{RunRecord, RunState};
use recode_tape::redact::redact_string;
use serde_json::{Value, json};

/// The line that said how the turn ended when it did. `None` where nobody knows: before the first turn, while one
/// runs, and after its process died in the middle of it.
pub(super) fn ending_of(last: Option<&RunRecord>, take_id: &str) -> Option<Value> {
    let run = last?;
    let mut line = match run.state {
        RunState::Finished => {
            json!({ "subtype": "turn_finished", "stop_reason": stop_name(run.stop.as_ref()?) })
        }
        RunState::Failed => {
            let why = run.error_message.as_deref().unwrap_or_default();
            json!({ "subtype": "turn_failed", "error_code": run.error_code, "error": redact_string(why).0 })
        }
        RunState::Running | RunState::Interrupted => return None,
    };
    line["type"] = json!("system");
    line["created_ms"] = json!(run.ended_ms);
    line["parent_tool_use_id"] = Value::Null;
    line["session_id"] = json!(take_id);
    Some(line)
}

/// A helper report, shown as a finished tool row rather than as something the person typed.
pub(super) fn helper_report_event(stored: &recode_store::StoredMessage, take_id: &str) -> Value {
    let text = redact_string(&stored.message.text()).0;
    json!({
        "type": "user",
        "message": { "role": "user", "content": [{
            "type": "tool_result",
            "tool_use_id": format!("helper-report-{}", stored.seq),
            "is_error": false,
            "content": [{ "type": "text", "text": text }],
        }]},
        "parent_tool_use_id": null,
        "session_id": take_id,
        "tool": { "name": "background helper" },
    })
}
