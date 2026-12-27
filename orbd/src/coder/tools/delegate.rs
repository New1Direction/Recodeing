//! Calls handed to a runner on another machine.

use super::{Step, ToolCtx, ToolRow};
use crate::coder::excerpt;
use crate::util::now_ms;
use anyhow::{Context, Result};
use rusqlite::params;
use serde_json::{Value, json};

impl ToolCtx<'_> {
    /// Submit a delegated job: export the orb's working tree (content-addressed),
    /// then an idempotent runner job keyed by this call. Budgets stay on the host.
    pub(super) fn delegate(&self, row: &ToolRow, args: &Value) -> Result<Step> {
        if self.run.runner_jobs >= self.run.max_runner_jobs {
            return self.complete(row, &json!({ "is_error": true, "output": format!("budget: max delegated runner jobs ({}) reached", self.run.max_runner_jobs) }), None);
        }
        let op = args["operation"].as_str().unwrap_or("");
        let h = self.host()?;
        let limits = orbd_runner::proto::Limits::default();
        let key = format!("agent:{}:{}", self.run.id, row.call_id);
        let source = crate::runners::export_orb_source(
            &h,
            &self.run.orb,
            &format!("{key}:source"),
            limits.max_source_bytes,
        )?;
        let mut req = json!({ "runner": args.get("runner").and_then(|v| v.as_str()) });
        if op.starts_with("xcodebuild") {
            req["os"] = json!("macos");
        }
        let timeout = args["timeout_secs"].as_i64().unwrap_or(900).clamp(10, 3600);
        let job = crate::runners::submit(
            self.conn,
            &crate::runners::JobRequest {
                client_key: Some(key),
                root_goal_id: self.run.root_goal_id.clone(),
                run_id: Some(self.run.id.clone()),
                orb: Some(self.run.orb.clone()),
                operation: op.into(),
                args: args.get("args").cloned().unwrap_or(json!({})),
                note: Some(format!(
                    "delegated by agent run {} ({})",
                    self.run.id, row.call_id
                )),
                requirements: req,
                source: source.clone(),
                timeout_secs: timeout,
                deadline_at: Some((now_ms() + timeout * 1000 + 120_000).min(self.run.deadline_at)),
                max_attempts: 2,
                limits,
            },
        )?;
        self.tx(|c| {
            c.execute(
                "UPDATE agent_tool_calls SET state = 'Delegated', runner_job_id = ?1 WHERE run_id = ?2 AND call_id = ?3",
                params![job, self.run.id, row.call_id],
            )?;
            c.execute("UPDATE agent_runs SET runner_jobs = runner_jobs + 1 WHERE id = ?1", [&self.run.id])?;
            self.emit(c, "runner_job_submitted", json!({ "call_id": row.call_id, "job_id": job, "operation": op, "source": source }))
        })?;
        Ok(Step::Pending)
    }

    pub(super) fn poll_delegated(&self, row: &ToolRow) -> Result<Step> {
        let job = row
            .runner_job_id
            .clone()
            .context("delegated without a job")?;
        // Mirror the runner job's durable history into the agent's event stream.
        let evs = crate::runners::events_since(self.conn, &job, row.mirrored_seq, false)?;
        if let Some(last) = evs.last().and_then(|e| e["seq"].as_i64()) {
            self.tx(|c| {
                for e in &evs {
                    self.emit(c, "runner_event", json!({ "call_id": row.call_id, "job_id": job, "type": e["type"], "fence_token": e["fence_token"],
                        "runner_id": e["runner_id"], "data": e["data"] }))?;
                }
                c.execute("UPDATE agent_tool_calls SET mirrored_seq = ?1 WHERE run_id = ?2 AND call_id = ?3", params![last, self.run.id, row.call_id])?;
                Ok(())
            })?;
        }
        let j = crate::runners::job_json(self.conn, &job)?;
        match j["state"].as_str().unwrap_or("") {
            "Completed" => {
                let r = &j["result"];
                let h = self.host()?;
                // Artifacts are re-verified from the content-addressed store.
                let arts: Vec<Value> = r["artifacts"].as_array().cloned().unwrap_or_default().iter().map(|a| {
                    let ok = crate::runners::read_blob(&h.home, a["sha256"].as_str().unwrap_or("")).map(|b| b.len() as u64 == a["size"].as_u64().unwrap_or(u64::MAX)).unwrap_or(false);
                    json!({ "name": a["name"], "sha256": a["sha256"], "size": a["size"], "verified": ok })
                }).collect();
                let runner = crate::runners::runners_json(self.conn)?.into_iter().find(|x| x["id"] == j["runner_id"]).unwrap_or(json!({}));
                let diags: Vec<Value> = r["diagnostics"].as_array().cloned().unwrap_or_default().into_iter().take(20).collect();
                let summary = json!({
                    "job_id": job, "status": r["status"], "exit_code": r["exit_code"], "duration_ms": r["duration_ms"],
                    "tests": r["tests"], "diagnostics": diags, "argv": r["argv"],
                    "runner": { "name": runner["name"], "id": j["runner_id"], "os": runner["os"], "os_version": runner["os_version"], "arch": runner["arch"] },
                    "source": { "sha256": j["source_sha256"], "identity": j["source_identity"] },
                    "artifacts": arts, "attempt": j["attempt"], "fence_token": j["fence_token"],
                    "log_tail": excerpt(r["log_tail"].as_str().unwrap_or(""), 3000),
                });
                let res = self.complete(row, &json!({ "is_error": false, "output": serde_json::to_string_pretty(&summary)?, "data": summary }), None)?;
                self.tx(|c| self.emit(c, "test_result", json!({
                    "phase": "runner", "call_id": row.call_id, "job_id": job, "command": r["argv"], "exit_code": r["exit_code"],
                    "passed": r["tests"]["passed"], "failed": r["tests"]["failed"], "runner": runner["name"],
                })))?;
                Ok(res)
            }
            s @ ("TimedOut" | "Interrupted" | "Cancelled") => {
                self.complete(row, &json!({ "is_error": true, "output": format!("delegated job {job} ended {s} without a result") }), None)
            }
            _ => Ok(Step::Pending),
        }
    }
}
