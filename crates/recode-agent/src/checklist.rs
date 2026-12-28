//! Built-in agent tools (`checklist_read`, `checklist_update`) backed by Markdown checklists.

use crate::{Agent, AgentError};
use recode_core::checklist::{Checklist, ChecklistStatus};
use recode_core::{Effect, ToolCall, ToolOutput, ToolSpec};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) fn specs() -> [ToolSpec; 2] {
    [
        ToolSpec::builtin(
            "checklist_read",
            "Read the active Visual QA / Testing Checklist (title, counts, items, and evidence notes) so you can see remaining checks and verify what passed or failed.",
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
            Effect::ReadOnly,
        ),
        ToolSpec::builtin(
            "checklist_update",
            "Update an item in the active Visual QA / Testing Checklist (`pending`, `running`, `pass`, `fail`, `skip`) with an optional single-line evidence note saved to disk and reflected live in the TUI.",
            json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Checklist item number (`1`, `#2`) or unique case-insensitive title substring."
                    },
                    "status": {
                        "type": "string",
                        "enum": ["pending", "running", "pass", "fail", "skip"],
                        "description": "Verification status to record."
                    },
                    "evidence": {
                        "type": "string",
                        "description": "Optional single-line verification evidence or measurement (redacted before saving)."
                    }
                },
                "required": ["id", "status"],
                "additionalProperties": false
            }),
            Effect::IdempotentEffect,
        ),
    ]
}

pub(crate) fn run_read(path: &Path) -> ToolOutput {
    let cl = match Checklist::load(path) {
        Ok(cl) => cl,
        Err(err) => {
            return ToolOutput::error(format!("cannot read checklist {}: {err}", path.display()));
        }
    };
    let payload = json!({
        "title": cl.title,
        "path": path.display().to_string(),
        "summary": cl.summary(),
        "items": cl.items,
    });
    match serde_json::to_string_pretty(&payload) {
        Ok(text) => ToolOutput::ok(text).with_data(payload),
        Err(err) => ToolOutput::error(format!("cannot encode checklist output: {err}")),
    }
}

pub(crate) fn run_update(path: &Path, input: &Value) -> ToolOutput {
    let Some(id) = input.get("id").and_then(Value::as_str) else {
        return ToolOutput::error("checklist_update requires string field `id`");
    };
    let Some(raw_status) = input.get("status").and_then(Value::as_str) else {
        return ToolOutput::error("checklist_update requires string field `status`");
    };
    let Some(status) = ChecklistStatus::from_str_lossy(raw_status) else {
        return ToolOutput::error(format!(
            "invalid checklist status `{raw_status}`; use pending, running, pass, fail, or skip"
        ));
    };
    let evidence = input
        .get("evidence")
        .and_then(Value::as_str)
        .map(|s| recode_tape::redact::redact_string(s).0);

    let mut cl = match Checklist::load(path) {
        Ok(cl) => cl,
        Err(err) => {
            return ToolOutput::error(format!("cannot load checklist {}: {err}", path.display()));
        }
    };
    let updated = match cl.set_status(id, status, evidence) {
        Ok(item) => item,
        Err(err) => return ToolOutput::error(err),
    };
    if let Err(err) = cl.save() {
        return ToolOutput::error(format!("cannot save checklist {}: {err}", path.display()));
    }

    let payload = json!({
        "path": path.display().to_string(),
        "item": updated,
        "summary": cl.summary(),
    });
    match serde_json::to_string_pretty(&payload) {
        Ok(text) => ToolOutput::ok(text).with_data(payload),
        Err(err) => ToolOutput::error(format!("cannot encode checklist update: {err}")),
    }
}

impl Agent {
    pub(crate) async fn call_checklist_tool(
        &self,
        call: &ToolCall,
    ) -> Result<ToolOutput, AgentError> {
        let Some(path) = self.checklist_path.as_deref() else {
            return Ok(ToolOutput::error(
                "No checklist file is attached to this session (launch with `--checklist <FILE>` or `/checklist load <FILE>`).",
            ));
        };
        if let Err(moved) = recode_tools::check_in_place(path) {
            return Ok(ToolOutput::error(format!(
                "the checklist cannot be used: {moved}"
            )));
        }
        let path = path.to_path_buf();
        let name = call.name.clone();
        let input = call.input.clone();
        match tokio::task::spawn_blocking(move || match name.as_str() {
            "checklist_read" => run_read(&path),
            "checklist_update" => run_update(&path, &input),
            _ => ToolOutput::error(format!("unknown checklist tool `{name}`")),
        })
        .await
        {
            Ok(out) => Ok(out),
            Err(err) => Ok(ToolOutput::error(format!("checklist task failed: {err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_and_update_redacts_secrets_and_persists_markdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qa.md");
        std::fs::write(
            &path,
            "# App QA\n- [ ] Auth flow works\n- [ ] FPS stays 60+\n",
        )
        .unwrap();

        let read_out = run_read(&path);
        assert!(!read_out.is_error, "{}", read_out.text());
        assert_eq!(read_out.data["summary"]["total"], 2);

        let leaked = "sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqr1234567890";
        let upd_out = run_update(
            &path,
            &json!({
                "id": "1",
                "status": "pass",
                "evidence": format!("token {leaked} verified")
            }),
        );
        assert!(!upd_out.is_error, "{}", upd_out.text());
        assert_eq!(upd_out.data["item"]["status"], "pass");
        assert!(!upd_out.text().contains(leaked));

        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("- [x] Auth flow works"));
        assert!(!saved.contains(leaked));
        assert!(saved.contains("[REDACTED"));
    }
}
