//! Calls that run in the orb, as fenced orb tasks.

use super::{Step, ToolCtx, ToolRow};
use crate::coder::{PROJECT_ROOT, safe_to_retry};
use crate::host::{Host, OrbRec};
use crate::spool::ArtifactRef;
use crate::util::sha256_file;
use crate::{crash, tasks};
use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

impl ToolCtx<'_> {
    pub(super) fn dispatch(&self, row: &ToolRow) -> Result<Step> {
        let (_h, _rec, oc) = self.orb()?;
        let key = format!("agent:{}:{}:{}", self.run.id, row.call_id, row.attempt);
        let tid = self.submit(
            &oc,
            &key,
            &self.payload(row),
            (self.run.tool_timeout_secs + 30) * 1000,
        )?;
        crash::point("agent.tool.after_dispatch");
        self.tx(|c| {
            c.execute(
                "UPDATE agent_tool_calls SET state = 'Dispatched', orb_task_id = ?1 WHERE run_id = ?2 AND call_id = ?3",
                params![tid, self.run.id, row.call_id],
            )?;
            self.emit(c, "tool_dispatched", json!({ "call_id": row.call_id, "orb_task_id": tid, "client_key": key }))
        })?;
        Ok(Step::Pending)
    }

    /// Wait for an orb task; Ok(None) while running. On completion returns the
    /// verified result.json (sha checked against the fenced receipt).
    pub(super) fn task_result(
        &self,
        tid: i64,
    ) -> Result<Option<(tasks::Task, Result<Value, String>)>> {
        let (h, rec, oc) = self.orb_readonly()?;
        self.task_result_with(&h, &rec, &oc, tid)
    }

    pub(in crate::coder) fn task_result_with(
        &self,
        h: &Host,
        rec: &OrbRec,
        oc: &Connection,
        tid: i64,
    ) -> Result<Option<(tasks::Task, Result<Value, String>)>> {
        let t = tasks::get(oc, tid)?.context("orb task vanished")?;
        match t.state.as_str() {
            "Completed" if t.artifacts_promoted == 1 => {
                let arts: Vec<ArtifactRef> =
                    serde_json::from_str(t.artifacts.as_deref().unwrap_or("[]"))?;
                let dir = h.orb_paths(rec).artifacts().join(tid.to_string());
                let Some(a) = arts.iter().find(|a| a.name == "result.json") else {
                    return Ok(Some((t, Err("tool produced no result".into()))));
                };
                let path = dir.join("result.json");
                if sha256_file(&path)? != a.sha256 {
                    return Ok(Some((
                        t,
                        Err("result.json does not match its fenced receipt digest".into()),
                    )));
                }
                let v: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
                Ok(Some((t, Ok(v))))
            }
            "Completed" | "Pending" | "Claimed" | "Dispatched" | "Running" => Ok(None),
            "Failed" => Ok(Some((
                t.clone(),
                Err(format!(
                    "tool executor failed: {}",
                    t.result.unwrap_or_default()
                )),
            ))),
            "TimedOut" => Ok(Some((
                t,
                Err("the sandbox killed the tool at its deadline".into()),
            ))),
            "Paused" => Ok(Some((
                t.clone(),
                Err(format!("PAUSED:{}", t.paused_reason.unwrap_or_default())),
            ))),
            other => Ok(Some((t.clone(), Err(format!("orb task ended {other}"))))),
        }
    }

    pub(super) fn poll_dispatched(&self, row: &ToolRow) -> Result<Step> {
        let tid = row.orb_task_id.context("dispatched without task")?;
        let Some((task, res)) = self.task_result(tid)? else {
            return Ok(Step::Pending);
        };
        match res {
            Ok(v) => self.complete(row, &v, Some(&task)),
            Err(e) if e.starts_with("PAUSED:") => self.resolve_interrupted(row, &task, &e[7..]),
            Err(e) if e.contains("fenced receipt") => self.ambiguous(row, &e),
            Err(e) => self.complete(row, &json!({ "is_error": true, "output": e }), Some(&task)),
        }
    }

    /// The sandbox lost track of the tool (worker died mid-call). Decide by
    /// effect class whether the outcome is knowable; otherwise fail closed.
    fn resolve_interrupted(&self, row: &ToolRow, task: &tasks::Task, why: &str) -> Result<Step> {
        match row.class.as_str() {
            "read" => self.retry(
                row,
                &format!("read-only call interrupted ({why}); safe to repeat"),
            ),
            "mutate" => {
                let (h, rec, oc) = self.orb()?;
                let token = task.fence_token.unwrap_or(0);
                let intent_path = h
                    .orb_paths(&rec)
                    .staging()
                    .join(task.id.to_string())
                    .join(token.to_string())
                    .join("intent.json");
                let Ok(bytes) = std::fs::read(&intent_path) else {
                    return self.retry(
                        row,
                        "edit interrupted before its intent was recorded: file untouched",
                    );
                };
                let intent: Value = serde_json::from_slice(&bytes)?;
                let key = format!(
                    "agent:{}:{}:{}:probe",
                    self.run.id, row.call_id, row.attempt
                );
                let probe = json!({ "agent_tool": { "op": "probe_hash", "root": PROJECT_ROOT, "path": intent["path"] } });
                let pid = self.submit(&oc, &key, &probe, 60_000)?;
                let Some((_, res)) = self.task_result(pid)? else {
                    return Ok(Step::Pending);
                };
                let now = res.map_err(|e| anyhow!("probe failed: {e}"))?["data"]["sha256"].clone();
                if now == intent["post_sha256"] {
                    self.complete(row, &json!({ "is_error": false, "output": "OK", "data": {
                        "path": intent["path"], "recovered": "edit verified as applied after an interrupted execution" } }), Some(task))
                } else if now == intent["pre_sha256"] {
                    self.retry(row, "edit verified as not applied; repeating it")
                } else {
                    self.ambiguous(row, "file matches neither the pre- nor the post-edit hash")
                }
            }
            _ => {
                let args: Value = serde_json::from_str(&row.args).unwrap_or(json!({}));
                let cmd = args["command"].as_str().unwrap_or("");
                if row.class == "exec" && safe_to_retry(cmd, &self.run.verify_command) {
                    self.retry(
                        row,
                        &format!("read-only/test command interrupted ({why}); safe to repeat"),
                    )
                } else {
                    self.ambiguous(row, &format!("command may have partially run: {why}"))
                }
            }
        }
    }
}
