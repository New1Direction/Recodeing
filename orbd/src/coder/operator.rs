//! Operator actions (CLI). These are human decisions, recorded with the user.

use super::journal::{append_msg, assistant_turns};
use super::{emit, history, load};
use crate::util::{now_ms, sha256_file};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

/// Queue a human instruction without interrupting or replaying an in-flight tool.
pub fn steer(conn: &Connection, run_id: &str, message: &str) -> Result<i64> {
    if message.trim().is_empty() {
        bail!("steering message must not be empty");
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let run = load(&tx, run_id)?;
    if run.engine != "orbd"
        || !matches!(
            run.state.as_str(),
            "Running" | "Paused" | "AwaitingApproval"
        )
    {
        bail!("steering requires an active first-party run; finished runs use continue");
    }
    let who = std::env::var("USER").unwrap_or_else(|_| "operator".into());
    tx.execute("INSERT INTO agent_steering (run_id, message, requested_by, created_at) VALUES (?1, ?2, ?3, ?4)", params![run_id, message, who, now_ms()])?;
    let id = tx.last_insert_rowid();
    emit(
        &tx,
        run_id,
        &run.root_goal_id,
        "steering_queued",
        json!({ "id": id, "message": message, "by": who }),
    )?;
    tx.commit()?;
    Ok(id)
}

pub(super) fn deliver_steering(conn: &Connection, run_id: &str) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let run = load(&tx, run_id)?;
    if run.state != "Running" || run.engine != "orbd" {
        return Ok(());
    }
    // A replacement grant binds to the original request, not queued steering.
    let attempted: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM model_calls WHERE run_id = ?1 AND turn = ?2)",
        params![run_id, assistant_turns(&tx, run_id)?],
        |r| r.get(0),
    )?;
    if attempted {
        return Ok(());
    }
    let messages = history(&tx, run_id)?;
    let answered: HashSet<&str> = messages
        .iter()
        .filter_map(|m| m["tool_call_id"].as_str())
        .collect();
    for m in &messages {
        if let Some(calls) = m["tool_calls"].as_array()
            && calls
                .iter()
                .any(|c| !answered.contains(c["id"].as_str().unwrap_or("")))
        {
            return Ok(());
        }
    }
    let pending: Vec<(i64, String)> = tx.prepare("SELECT id, message FROM agent_steering WHERE run_id = ?1 AND delivered_at IS NULL ORDER BY id")?
        .query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    for (id, message) in pending {
        append_msg(&tx, run_id, "user", Some(&message), None, None)?;
        tx.execute(
            "UPDATE agent_steering SET delivered_at = ?1 WHERE id = ?2",
            params![now_ms(), id],
        )?;
        emit(
            &tx,
            run_id,
            &run.root_goal_id,
            "steering_delivered",
            json!({ "id": id }),
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Review records intent only: it never applies a patch, pushes, or deploys.
pub fn review_result(conn: &Connection, run_id: &str, accept: bool, reason: &str) -> Result<()> {
    if reason.trim().is_empty() {
        bail!("review needs a reason");
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let run = load(&tx, run_id)?;
    if !matches!(run.state.as_str(), "Completed" | "Failed" | "Cancelled") {
        bail!("review requires a finished run");
    }
    let (receipt_sha, diff_sha): (Option<String>, Option<String>) = tx.query_row(
        "SELECT receipt_sha256, diff_sha256 FROM agent_runs WHERE id = ?1",
        [run_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if accept {
        if run.state != "Completed" {
            bail!("only independently completed results can be accepted");
        }
        let path = run
            .receipt_path
            .as_ref()
            .context("receipt is not ready yet")?;
        if Some(sha256_file(Path::new(path))?) != receipt_sha {
            bail!("receipt hash mismatch");
        }
        let receipt: Value = serde_json::from_slice(&std::fs::read(path)?)?;
        let diff = receipt["diff"]["path"]
            .as_str()
            .context("receipt has no diff")?;
        if Some(sha256_file(Path::new(diff))?) != diff_sha {
            bail!("diff hash mismatch");
        }
        let (path, sha, passed): (String, String, bool) = tx.query_row("SELECT path, manifest_sha256, passed FROM proof_bundles WHERE run_id = ?1 ORDER BY seq DESC LIMIT 1", [run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let dir = Path::new(&path);
        if !passed
            || sha256_file(&dir.join("manifest.json"))? != sha
            || !crate::proof::verify_bundle(dir)?.is_empty()
        {
            bail!("proof failed or has been modified");
        }
    }
    let who = std::env::var("USER").unwrap_or_else(|_| "operator".into());
    emit(
        &tx,
        run_id,
        &run.root_goal_id,
        "result_reviewed",
        json!({
            "decision": if accept { "accept" } else { "reject" }, "reason": reason, "by": who,
            "receipt_sha256": receipt_sha, "diff_sha256": diff_sha, "state": run.state,
            "note": "human review only; no apply, push or deploy",
        }),
    )?;
    tx.commit()?;
    Ok(())
}

pub fn decide_approval(
    conn: &Connection,
    id: &str,
    approve: bool,
    reason: Option<&str>,
) -> Result<()> {
    let (run_id, state): (String, String) = conn
        .query_row(
            "SELECT run_id, state FROM agent_approvals WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .with_context(|| format!("no approval {id}"))?;
    if state != "Pending" {
        bail!("approval {id} is already {state}");
    }
    let run = load(conn, &run_id)?;
    let who = std::env::var("USER").unwrap_or_else(|_| "operator".into());
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE agent_approvals SET state = ?1, decided_by = ?2, reason = ?3, decided_at = ?4 WHERE id = ?5 AND state = 'Pending'",
        params![if approve { "Approved" } else { "Denied" }, who, reason, now_ms(), id],
    )?;
    let pending: i64 = tx.query_row(
        "SELECT count(*) FROM agent_approvals WHERE run_id = ?1 AND state = 'Pending'",
        [&run_id],
        |r| r.get(0),
    )?;
    if pending == 0 {
        tx.execute("UPDATE agent_runs SET state = 'Running', state_reason = NULL WHERE id = ?1 AND state = 'AwaitingApproval'", [&run_id])?;
    }
    emit(
        &tx,
        &run_id,
        &run.root_goal_id,
        "approval_decided",
        json!({ "approval_id": id, "approved": approve, "by": who, "reason": reason }),
    )?;
    tx.commit()?;
    Ok(())
}

pub fn request_flag(conn: &Connection, run: &str, flag: &str) -> Result<()> {
    let col = match flag {
        "pause" => "pause_requested",
        "cancel" => "cancel_requested",
        _ => bail!("unknown flag"),
    };
    let n = conn.execute(&format!("UPDATE agent_runs SET {col} = 1 WHERE id = ?1 AND state IN ('Running','AwaitingApproval','Verifying','Paused')"), [run])?;
    if n == 0 {
        bail!("run {run} is not active");
    }
    if flag == "cancel" {
        conn.execute("UPDATE agent_runs SET state = 'Cancelled', state_reason = 'cancelled by operator', finished_at = ?1 WHERE id = ?2 AND state = 'Paused'", params![now_ms(), run])?;
    }
    Ok(())
}
