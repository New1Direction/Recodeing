//! The evidence receipt of a completed run.

use super::lease::check_lease;
use super::{emit, hconn, history, load, run_dir};
use crate::crash;
use crate::host::Host;
use crate::util::{atomic_write, now_ms, sha256_hex};
use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Evidence receipt: everything needed to audit the run, content-addressed.
pub fn write_receipt(home: &Path, epoch: i64, run_id: &str) -> Result<PathBuf> {
    let conn = hconn(home)?;
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
    check_lease(&tx, epoch)?;
    let path = persist_receipt(home, &tx, run_id)?;
    tx.commit()?;
    Ok(path)
}

/// Caller holds the SQLite write transaction throughout file publication.
pub(super) fn persist_receipt(home: &Path, conn: &Connection, run_id: &str) -> Result<PathBuf> {
    let run = load(conn, run_id)?;
    if run.state != "Completed" {
        bail!("cannot issue a completion receipt for {}", run.state);
    }
    if let Some(path) = run.receipt_path {
        return Ok(path.into());
    }
    let q = |sql: &str| -> Result<Vec<Value>> {
        let mut st = conn.prepare(sql)?;
        let cols: Vec<String> = st.column_names().map(str::to_string).collect();
        let rows = st.query_map([run_id], |r| {
            let mut m = serde_json::Map::new();
            for (i, c) in cols.iter().enumerate() {
                let v: rusqlite::types::Value = r.get(i)?;
                m.insert(
                    c.clone(),
                    match v {
                        rusqlite::types::Value::Null => Value::Null,
                        rusqlite::types::Value::Integer(i) => i.into(),
                        rusqlite::types::Value::Real(f) => f.into(),
                        rusqlite::types::Value::Text(t) => serde_json::from_str::<Value>(&t)
                            .ok()
                            .filter(|v| v.is_array() || v.is_object())
                            .unwrap_or(Value::String(t)),
                        rusqlite::types::Value::Blob(_) => "<blob>".into(),
                    },
                );
            }
            Ok(Value::Object(m))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    };
    let h = Host::open(home)?;
    let rec = h.must(&run.orb)?;
    let worker_identity: Option<String> = h.orb_db(&rec).ok().and_then(|c| {
        c.query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| {
            r.get(0)
        })
        .ok()
    });
    let transcript = serde_json::to_string(&history(conn, run_id)?)?;
    let receipt = json!({
        "receipt_version": 1,
        "run": run.id, "root_goal_id": run.root_goal_id, "orb": run.orb, "goal": run.goal, "model": run.model,
        "state": run.state, "base_commit": run.base_commit,
        "sandbox": { "orb_container": rec.container_id, "worker_identity": worker_identity },
        "usage": { "turns": run.turns, "tool_calls": run.tool_calls, "prompt_tokens": run.prompt_tokens,
                   "completion_tokens": run.completion_tokens, "cost_usd": run.cost_usd, "lost_model_calls": run.lost_model_calls,
                   "lost_cost_upper_usd": run.lost_cost_upper_usd, "spend_accounted_usd": run.cost_usd + run.lost_cost_upper_usd },
        "network": run.network,
        "model_calls": q("SELECT turn, attempt, state, request_sha256, prompt_tokens, completion_tokens, cost_usd, reserved_usd, upstream_id FROM model_calls WHERE run_id = ?1 ORDER BY turn, attempt")?,
        "tool_calls": q("SELECT call_id, turn, name, class, state, attempt, orb_task_id, fence_token, is_error, result_sha256 FROM agent_tool_calls WHERE run_id = ?1 ORDER BY started_at")?,
        "approvals": q("SELECT id, kind, state, decided_by, payload_sha256 FROM agent_approvals WHERE run_id = ?1")?,
        "effects": q("SELECT idempotency_key, kind, state, executions, result FROM agent_effects WHERE run_id = ?1")?,
        "verifications": q("SELECT seq, passed, in_orb_exit, independent_exit, diff_sha256, modified_files, criteria, image FROM agent_verifications WHERE run_id = ?1 ORDER BY seq")?,
        "kind": run.kind, "project": run.project, "parent_run": run.parent_run, "restrictions": run.restrictions,
        "proof_bundles": q("SELECT seq, path, manifest_sha256, passed FROM proof_bundles WHERE run_id = ?1 ORDER BY seq")?,
        "diff": { "path": run_dir(home, run_id).join(format!("final-{}.diff", run.verifications)), "sha256": conn.query_row("SELECT diff_sha256 FROM agent_runs WHERE id = ?1", [run_id], |r| r.get::<_, Option<String>>(0))? },
        "transcript_sha256": sha256_hex(transcript.as_bytes()),
        "messages": conn.query_row("SELECT count(*) FROM agent_messages WHERE run_id = ?1", [run_id], |r| r.get::<_, i64>(0))?,
        "events": conn.query_row("SELECT count(*) FROM agent_events WHERE run_id = ?1", [run_id], |r| r.get::<_, i64>(0))?,
        "issued_at": now_ms(),
    });
    let path = run_dir(home, run_id).join("receipt.json");
    let bytes = serde_json::to_vec_pretty(&receipt)?;
    crash::point("agent.receipt.before_write");
    atomic_write(&path, &bytes)?;
    crash::point("agent.receipt.after_write");
    let sha = sha256_hex(&bytes);
    conn.execute(
        "UPDATE agent_runs SET receipt_path = ?1, receipt_sha256 = ?2 WHERE id = ?3",
        params![path.to_string_lossy(), sha, run_id],
    )?;
    emit(
        conn,
        run_id,
        &run.root_goal_id,
        "run_completed",
        json!({ "receipt": path, "receipt_sha256": sha, "usage": receipt["usage"] }),
    )?;
    Ok(path)
}
