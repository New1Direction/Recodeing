//! Structured non-fatal gate telemetry and scoped session overrides for Walk Away runs.
//!
//! Translates [`GateOutcome`] verdicts into `recode-walkaway@v1` [`EgressAuditEntry`] records and
//! structured non-fatal tool denials so an unattended agent adapts rather than crashing.

use crate::approvals::{Approvals, CommandKey};
use crate::error::BlockCode;
use crate::gate::{Decision, GateOutcome};
use recode_core::ToolCall;
use recode_core::walkaway::{EgressAuditEntry, OverrideScope, PolicyVerdict};
use serde_json::{Value, json};
use std::path::PathBuf;

/// Whether a gate block code belongs to the non-overridable safety floor (stages 2 and 3).
pub fn is_floor_block(code: BlockCode) -> bool {
    matches!(
        code,
        BlockCode::GuardedFile | BlockCode::CatastrophicCommand | BlockCode::GateFailed
    )
}

/// Extract a concise target string (command line, path, or tool name) from a tool call.
pub fn summarize_call_target(call: &ToolCall) -> (String, String) {
    if let Some(cmd) = call.input.get("command").and_then(Value::as_str) {
        let trimmed: String = cmd.trim().chars().take(160).collect();
        return (call.name.clone(), trimmed);
    }
    if let Some(path) = call.input.get("path").and_then(Value::as_str) {
        let trimmed: String = path.trim().chars().take(160).collect();
        return (trimmed, call.name.clone());
    }
    (call.name.clone(), call.name.clone())
}

/// Convert a [`GateOutcome`] into a structured audit entry for live telemetry and `recode-store`.
pub fn outcome_to_audit_entry(
    run_id: &str,
    seq: u64,
    timestamp_ms: u64,
    call: &ToolCall,
    outcome: &GateOutcome,
    override_scope: Option<OverrideScope>,
) -> EgressAuditEntry {
    let (target, method) = summarize_call_target(call);
    let (verdict, reason) = match &outcome.decision {
        Decision::Allow => (PolicyVerdict::Allowed, outcome.decided_by.clone()),
        Decision::AllowModified { by, .. } => (PolicyVerdict::Allowed, format!("modified:{by}")),
        Decision::Ask { .. } => (PolicyVerdict::Gated, "approval_required".to_string()),
        Decision::Block { code, message, by } => (
            PolicyVerdict::Gated,
            format!(
                "{}:{by}: {}",
                code.as_str(),
                message.chars().take(160).collect::<String>()
            ),
        ),
    };
    EgressAuditEntry {
        id: format!("gate-{run_id}-{seq}"),
        run_id: run_id.to_string(),
        seq,
        timestamp_ms,
        source: "recode-gate".to_string(),
        target,
        method,
        port: None,
        verdict,
        reason,
        override_scope,
    }
}

/// Structured, non-fatal JSON denial returned to the agent when `recode-gate` clips an action.
pub fn structured_denial_json(tool: &str, code: BlockCode, by: &str, message: &str) -> Value {
    json!({
        "error": "gate_denied",
        "non_fatal": true,
        "source": "recode-gate",
        "tool": tool,
        "code": code.as_str(),
        "decided_by": by,
        "verdict": "GATED",
        "overridable": !is_floor_block(code),
        "message": message,
        "guidance": "The action was denied by policy. Adapt your approach without repeating the blocked action.",
    })
}

/// Apply an operator-requested scoped override (`AllowOnce` or `AllowForRun`) to `approvals`.
///
/// Refuses overrides for floor-level blocks (`GuardedFile`, `CatastrophicCommand`, `GateFailed`).
pub fn apply_scoped_override(
    approvals: &Approvals,
    tool: &str,
    command: Option<&str>,
    cwd: Option<PathBuf>,
    code: Option<BlockCode>,
    scope: OverrideScope,
) -> Result<(), &'static str> {
    if code.is_some_and(is_floor_block) {
        return Err(
            "safety floor blocks (guarded files and catastrophic commands) cannot be overridden",
        );
    }
    if let Some(cmd) = command.filter(|c| !c.trim().is_empty()) {
        let key = CommandKey {
            tool: tool.to_string(),
            command: cmd.to_string(),
            cwd,
        };
        match scope {
            OverrideScope::AllowOnce => approvals.allow_command_once(key),
            OverrideScope::AllowForRun => approvals.allow_command(key),
        }
    } else {
        match scope {
            OverrideScope::AllowOnce => approvals.allow_tool_once(tool),
            OverrideScope::AllowForRun => approvals.allow_tool(tool),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_override_supports_allow_once_and_blocks_safety_floor() {
        let approvals = Approvals::new();
        assert!(
            apply_scoped_override(
                &approvals,
                "execute_command",
                Some("rm -rf /"),
                None,
                Some(BlockCode::CatastrophicCommand),
                OverrideScope::AllowOnce,
            )
            .is_err()
        );
        apply_scoped_override(
            &approvals,
            "execute_command",
            Some("curl https://example.com"),
            Some(PathBuf::from("/work")),
            Some(BlockCode::ApprovalUnavailable),
            OverrideScope::AllowOnce,
        )
        .unwrap();
        let key = CommandKey {
            tool: "execute_command".into(),
            command: "curl https://example.com".into(),
            cwd: Some(PathBuf::from("/work")),
        };
        assert!(approvals.take_command_once(&key));
        assert!(!approvals.take_command_once(&key));
    }

    #[test]
    fn structured_denial_is_non_fatal_and_identifies_source() {
        let payload = structured_denial_json(
            "execute_command",
            BlockCode::RuleReject,
            "rule.reject",
            "Blocked by policy",
        );
        assert_eq!(payload["non_fatal"], true);
        assert_eq!(payload["source"], "recode-gate");
        assert_eq!(payload["verdict"], "GATED");
        assert_eq!(payload["overridable"], true);
    }
}
