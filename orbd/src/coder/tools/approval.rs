//! Calls a person has to approve, and the push that is prepared for them to see.

use super::{Step, ToolCtx, ToolRow};
use crate::coder::{Effect, PROJECT_ROOT, effects, excerpt, parse_effect};
use crate::util::{nonce, now_ms, sha256_file, sha256_hex};
use anyhow::{Result, bail};
use rusqlite::params;
use serde_json::{Value, json};

impl ToolCtx<'_> {
    pub(super) fn request_approval(
        &self,
        row: &ToolRow,
        kind: &str,
        summary: &str,
        payload: Value,
    ) -> Result<Step> {
        let id = format!("apr-{}", &nonce()[..8]);
        let ps = payload.to_string();
        self.tx(|c| {
            c.execute(
                "INSERT INTO agent_approvals (id, run_id, call_id, kind, summary, payload, payload_sha256, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'Pending', ?8) ON CONFLICT (run_id, call_id) DO NOTHING",
                params![id, self.run.id, row.call_id, kind, summary, ps, sha256_hex(ps.as_bytes()), now_ms()],
            )?;
            c.execute(
                "UPDATE agent_tool_calls SET state = 'AwaitingApproval' WHERE run_id = ?1 AND call_id = ?2",
                params![self.run.id, row.call_id],
            )?;
            c.execute(
                "UPDATE agent_runs SET state = 'AwaitingApproval', state_reason = ?1, updated_at = ?2 WHERE id = ?3 AND state = 'Running'",
                params![format!("approval {id}: {summary}"), now_ms(), self.run.id],
            )?;
            self.emit(c, "approval_requested", json!({ "approval_id": id, "call_id": row.call_id, "kind": kind, "summary": summary, "payload": payload }))
        })?;
        Ok(Step::Pending)
    }

    pub(super) fn poll_probe(&self, row: &ToolRow) -> Result<Step> {
        let args: Value = serde_json::from_str(&row.args).unwrap_or(json!({}));
        let Some(Ok(Effect::GitPush { src, dst })) =
            parse_effect(args["command"].as_str().unwrap_or(""))
        else {
            bail!("probing a non-push call");
        };
        let (h, rec, oc) = self.orb()?;
        let key = format!("agent:{}:{}:bundle", self.run.id, row.call_id);
        let tid = self.submit(
            &oc,
            &key,
            &json!({ "agent_tool": { "op": "git_bundle", "root": PROJECT_ROOT, "rev": src } }),
            120_000,
        )?;
        let Some((_t, res)) = self.task_result(tid)? else {
            return Ok(Step::Pending);
        };
        let v =
            match res {
                Ok(v) if !v["is_error"].as_bool().unwrap_or(true) => v,
                Ok(v) => return self.complete(row, &v, None),
                Err(e) => return self.complete(
                    row,
                    &json!({ "is_error": true, "output": format!("could not prepare push: {e}") }),
                    None,
                ),
            };
        let bundle = h
            .orb_paths(&rec)
            .artifacts()
            .join(tid.to_string())
            .join("push.bundle");
        let payload = json!({
            "kind": "git_push", "remote": self.run.push_remote, "branch": dst, "commit": v["data"]["commit"],
            "stat": v["data"]["stat"], "bundle": bundle, "bundle_sha256": sha256_file(&bundle)?,
        });
        let summary = format!(
            "push {} to {} ({})",
            excerpt(v["data"]["commit"].as_str().unwrap_or(""), 12),
            dst,
            self.run.push_remote.as_deref().unwrap_or("")
        );
        self.request_approval(row, "git_push", &summary, payload)
    }

    pub(super) fn poll_approval(&self, row: &ToolRow) -> Result<Step> {
        let (state, kind, payload, reason): (String, String, String, Option<String>) = self.conn.query_row(
            "SELECT state, kind, payload, reason FROM agent_approvals WHERE run_id = ?1 AND call_id = ?2",
            params![self.run.id, row.call_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        match state.as_str() {
            "Pending" => Ok(Step::Pending),
            "Denied" => self.complete(row, &json!({ "is_error": true, "output": format!("denied by a human reviewer: {}", reason.unwrap_or_default()) }), None),
            _ if kind == "destructive_command" => self.dispatch(row),
            _ => effects::execute(self, row, &kind, &serde_json::from_str(&payload)?),
        }
    }
}
