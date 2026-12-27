//! How a call ends: its result recorded, left as ambiguous, or the call tried again.

use super::{Step, ToolCtx, ToolRow};
use crate::coder::journal::append_msg;
use crate::coder::{PROJECT_ROOT, excerpt, is_test_command, parse_test_counts, shell_quote};
use crate::tasks;
use crate::util::{now_ms, sha256_hex};
use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde_json::{Value, json};
use std::process::Command;

impl ToolCtx<'_> {
    pub(in crate::coder) fn complete(
        &self,
        row: &ToolRow,
        result: &Value,
        task: Option<&tasks::Task>,
    ) -> Result<Step> {
        let is_error = result["is_error"].as_bool().unwrap_or(true);
        let output = result["output"].as_str().unwrap_or("").to_string();
        let mut content = if is_error {
            format!("ERROR: {output}")
        } else {
            output.clone()
        };
        if matches!(
            row.name.as_str(),
            "list_files" | "read_file" | "edit_file" | "execute_command"
        ) {
            content = format!(
                "Repository root: {PROJECT_ROOT} (file paths are relative; each command starts here, before any cd in that command)\n\n{content}"
            );
        }
        let integrity = if row.name == "edit_file" && !is_error {
            Some(crate::integrity::inspect(
                result["data"]["diff"].as_str().unwrap_or(""),
            ))
        } else if row.name == "execute_command" && task.is_some() {
            let scan = self.host().and_then(|h| h.must(&self.run.orb)).and_then(|rec| {
                let cid = rec.container_id.context("orb has no container")?;
                // HEAD may have been committed by the agent; compare to the
                // authorized base. Final export also includes untracked files.
                let script = format!("set -o pipefail; git --no-pager diff --no-ext-diff --no-textconv {} -- | head -c 1048577", shell_quote(&self.run.base_commit));
                let out = Command::new("timeout").args(["10", "docker", "exec", "-w", PROJECT_ROOT, &cid, "bash", "-c", &script]).output()?;
                if !out.status.success() && out.status.code() != Some(141) { bail!("incremental diff unavailable"); }
                Ok(crate::integrity::inspect(&String::from_utf8_lossy(&out.stdout)))
            });
            Some(scan.unwrap_or_else(|_| json!({"policy":"imorb.integrity.v1", "warnings":[], "truncated":true, "truncation_reasons":["diff_unavailable"]})))
        } else {
            None
        };
        if let Some(report) = &integrity
            && (report["truncated"] == true
                || report["warnings"].as_array().is_some_and(|w| !w.is_empty()))
        {
            content.push_str(&format!("\n\nHost test-integrity warnings (heuristic review signals, not proof of weakening):\n{}", report));
        }
        let result_s = result.to_string();
        let sha = sha256_hex(result_s.as_bytes());
        self.tx(|c| {
            c.execute(
                "UPDATE agent_tool_calls SET state = 'Completed', is_error = ?1, result = ?2, result_sha256 = ?3,
                   fence_token = ?4, artifacts = ?5, finished_at = ?6 WHERE run_id = ?7 AND call_id = ?8",
                params![is_error, result_s, sha, task.and_then(|t| t.fence_token), task.and_then(|t| t.artifacts.clone()),
                        now_ms(), self.run.id, row.call_id],
            )?;
            append_msg(c, &self.run.id, "tool", Some(&content), None, Some(&row.call_id))?;
            self.emit(c, "tool_result", json!({
                "call_id": row.call_id, "name": row.name, "is_error": is_error, "output": excerpt(&output, 2000),
                "exit_code": result["data"]["exit_code"], "timed_out": result["data"]["timed_out"],
                "result_sha256": sha, "orb_task_id": task.map(|t| t.id), "fence_token": task.and_then(|t| t.fence_token),
            }))?;
            if let Some(report) = &integrity {
                self.emit(c, "test_integrity", json!({"phase":"incremental", "call_id":row.call_id, "report":report}))?;
            }
            let data = &result["data"];
            if row.name == "edit_file" && !is_error {
                self.emit(c, "diff", json!({
                    "call_id": row.call_id, "path": data["path"], "created": data["created"],
                    "pre_sha256": data["pre_sha256"], "post_sha256": data["post_sha256"],
                    "patch": excerpt(data["diff"].as_str().unwrap_or(""), 8000),
                }))?;
            }
            if row.name == "execute_command" {
                let args: Value = serde_json::from_str(&row.args).unwrap_or(json!({}));
                let cmd = args["command"].as_str().unwrap_or("");
                if is_test_command(cmd, &self.run.verify_command) {
                    let (p, f) = parse_test_counts(&output);
                    self.emit(c, "test_result", json!({
                        "call_id": row.call_id, "phase": "agent", "command": cmd, "exit_code": data["exit_code"],
                        "timed_out": data["timed_out"], "passed": p, "failed": f,
                    }))?;
                }
            }
            Ok(())
        })?;
        Ok(Step::Done(
            json!({ "is_error": is_error, "output": output }),
        ))
    }

    pub(in crate::coder) fn ambiguous(&self, row: &ToolRow, why: &str) -> Result<Step> {
        let reason = format!(
            "ambiguous interrupted tool call {} ({}): {why}",
            row.call_id, row.name
        );
        self.tx(|c| {
            c.execute(
                "UPDATE agent_tool_calls SET state = 'Ambiguous', finished_at = ?1 WHERE run_id = ?2 AND call_id = ?3",
                params![now_ms(), self.run.id, row.call_id],
            )?;
            c.execute(
                "UPDATE agent_runs SET state = 'Paused', state_reason = ?1, updated_at = ?2 WHERE id = ?3",
                params![reason, now_ms(), self.run.id],
            )?;
            self.emit(c, "tool_ambiguous", json!({ "call_id": row.call_id, "name": row.name, "reason": why }))?;
            self.emit(c, "run_paused", json!({ "reason": reason }))?;
            Ok(())
        })?;
        Ok(Step::Stop("Paused".into()))
    }

    pub(super) fn retry(&self, row: &ToolRow, why: &str) -> Result<Step> {
        self.tx(|c| {
            c.execute(
                "UPDATE agent_tool_calls SET state = 'Intent', attempt = attempt + 1, orb_task_id = NULL WHERE run_id = ?1 AND call_id = ?2",
                params![self.run.id, row.call_id],
            )?;
            self.emit(c, "tool_retry", json!({ "call_id": row.call_id, "name": row.name, "attempt": row.attempt + 1, "reason": why }))
        })?;
        Ok(Step::Pending)
    }
}
