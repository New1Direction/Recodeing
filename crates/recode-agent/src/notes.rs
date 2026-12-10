//! The notes tool: a scratchpad kept across compaction.

use crate::*;

const MAX_NOTES_BYTES: usize = 16 * 1024;

pub(crate) fn notes_spec() -> ToolSpec {
    ToolSpec::builtin(
        "notes",
        "Read, write, or append working session notes that survive context compaction (`action`: read, write, append).",
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["read", "write", "append"]},
                "content": {"type": "string", "maxLength": MAX_NOTES_BYTES}
            },
            "required": ["action"],
            "additionalProperties": false
        }),
        Effect::IdempotentEffect,
    )
}

impl Agent {
    pub(crate) async fn call_notes(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(obj) = call.input.as_object() else {
            return Ok(ToolOutput::error("notes input must be a JSON object"));
        };
        if obj.keys().any(|k| k != "action" && k != "content") {
            return Ok(ToolOutput::error(
                "unexpected input field for notes; allowed: action, content",
            ));
        }
        let Some(action) = obj.get("action").and_then(Value::as_str) else {
            return Ok(ToolOutput::error(
                "`action` is required (one of: read, write, append)",
            ));
        };
        if !matches!(action, "read" | "write" | "append") {
            return Ok(ToolOutput::error(
                "`action` must be one of: read, write, append",
            ));
        }
        let content = match obj.get("content") {
            None => None,
            Some(Value::String(text)) => Some(text.as_str()),
            Some(_) => return Ok(ToolOutput::error("`content` must be a string")),
        };
        if action == "read" && content.is_some() {
            return Ok(ToolOutput::error(
                "`content` is only accepted with action=\"write\" or action=\"append\"",
            ));
        }
        if matches!(action, "write" | "append") && content.is_none() {
            return Ok(ToolOutput::error(
                "`content` string is required for action=\"write\" or action=\"append\"",
            ));
        }

        let mut check_spec = spec.clone();
        if action == "read" {
            check_spec.effect = Effect::ReadOnly;
        }
        let facts = recode_core::CallFacts::default();
        let (can_ask, approvals) = gate_channels;
        let outcome = self
            .gate
            .check(
                GateRequest::new(call, &check_spec, &facts)
                    .cwd(&self.root)
                    .can_ask(can_ask || approvals.is_some()),
            )
            .await;
        let decision = self
            .resolve_gate(outcome.decision, call, ask, approvals, cancel)
            .await;
        match decision {
            Decision::Allow => {}
            Decision::Block { code, message, by } => {
                return Ok(gate_blocked(code.as_str(), &message, &by));
            }
            Decision::Ask { .. } => {
                return Ok(ToolOutput::error("approval is not available for notes"));
            }
            Decision::AllowModified { .. } => {
                return Ok(ToolOutput::error("modified notes calls are not supported"));
            }
        }

        let Ok(mut guard) = self.notes.lock() else {
            return Ok(ToolOutput::error("notes store is unavailable"));
        };
        if action == "read" {
            return Ok(if guard.is_empty() {
                ToolOutput::ok("[notes empty]")
                    .with_data(serde_json::json!({"bytes": 0, "redacted": false}))
            } else {
                let bytes = guard.len();
                ToolOutput::ok(guard.clone())
                    .with_data(serde_json::json!({"bytes": bytes, "redacted": false}))
            });
        }
        let raw = content.unwrap_or_default();
        let (redacted, findings) = recode_tape::redact::redact_string(raw);
        let was_redacted = !findings.is_empty();
        let mut next = if action == "write" || guard.is_empty() {
            redacted
        } else {
            format!("{}\n{}", guard.as_str(), redacted)
        };
        if next.len() > MAX_NOTES_BYTES {
            return Ok(ToolOutput::error(format!(
                "notes would exceed {MAX_NOTES_BYTES} bytes; use action=\"write\" to summarize concisely"
            )));
        }
        std::mem::swap(&mut *guard, &mut next);
        Ok(
            ToolOutput::ok(format!("Saved session notes ({} bytes).", guard.len()))
                .with_data(serde_json::json!({"bytes": guard.len(), "redacted": was_redacted})),
        )
    }
}
