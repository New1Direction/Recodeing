//! What the gate writes down about a decision.
//!
//! The gate never writes to the tape itself. Every stage that had something to say returns a
//! [`GateRecord`], and the caller appends them to the tape under the record's `event` name. The
//! names are stable:
//!
//! | Event | Written when |
//! | --- | --- |
//! | `workspace.guard` | A write lands outside the project roots (asked about, or allowed and noted) |
//! | `guardrail.block` | A write to a guarded file was blocked |
//! | `command_guard.block` | A catastrophic command was blocked |
//! | `command_guard.ask` | A destructive or outward-facing command will be asked about |
//! | `command_guard.flag` | Such a command was noticed and allowed by the mode |
//! | `edit_policy` | The mode ruled: allow or ask |
//! | `rule.allow`, `rule.ask`, `rule.reject` | A rule from settings matched |
//! | `rule.delegate` | A delegate program was asked; `data.exit_code` holds its answer |
//! | `hook.PreToolUse`, `hook.PostToolUse`, `hook.UserPromptSubmit`, `hook.Stop` | A hook ran |
//! | `approval.command`, `approval.tool` | A remembered approval answered in place of the person |
//! | `ask.allow`, `ask.deny`, `ask.unavailable` | The person answered, or could not be asked |
//! | `gate.error` | The gate could not finish and refused the call |
//!
//! Limits: records say what the gate decided, not what then happened. Whether the tool ran, and
//! how it ended, is for the caller to record. Records carry hook command lines and paths as
//! they are; redaction before anything is hashed or stored is the tape's job.

use crate::error::BlockCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a stage did with the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordOutcome {
    /// The stage let the call through, or waived an earlier ask.
    Allow,
    /// The stage wants the person asked.
    Ask,
    /// The stage refused the call.
    Block,
    /// The stage changed the call's input.
    Modify,
    /// The stage noticed something and took no action.
    Note,
    /// Something went wrong that does not stop the call.
    Warn,
}

/// One entry for the tape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateRecord {
    /// The dotted event name. See the module table.
    pub event: String,
    /// What the stage did with the call.
    pub outcome: RecordOutcome,
    /// Set when `outcome` is `block`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<BlockCode>,
    /// One sentence in plain words.
    pub message: String,
    /// Small machine-readable facts: a path, a rule index, a command class. Never tool input in
    /// full and never file contents.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl GateRecord {
    /// A record with no block code.
    pub fn new(
        event: impl Into<String>,
        outcome: RecordOutcome,
        message: impl Into<String>,
        data: Value,
    ) -> GateRecord {
        GateRecord {
            event: event.into(),
            outcome,
            code: None,
            message: message.into(),
            data,
        }
    }

    /// A record of a refusal.
    pub fn block(
        event: impl Into<String>,
        code: BlockCode,
        message: impl Into<String>,
        data: Value,
    ) -> GateRecord {
        GateRecord {
            event: event.into(),
            outcome: RecordOutcome::Block,
            code: Some(code),
            message: message.into(),
            data,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn records_serialize_compactly() {
        let record = GateRecord::new(
            "edit_policy",
            RecordOutcome::Allow,
            "free mode",
            Value::Null,
        );
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(
            value,
            json!({"event": "edit_policy", "outcome": "allow", "message": "free mode"})
        );

        let record = GateRecord::block(
            "guardrail.block",
            BlockCode::GuardedFile,
            "no",
            json!({"path": "/w/app/.env"}),
        );
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["code"], "guarded_file");
        assert_eq!(value["outcome"], "block");
        assert_eq!(value["data"]["path"], "/w/app/.env");
        let back: GateRecord = serde_json::from_value(value).unwrap();
        assert_eq!(back, record);
    }
}
