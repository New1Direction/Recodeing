//! Operator actions that set a stopped run going again: a model retry, a resume, a continuation.

use super::journal::{append_msg, assistant_turns};
use super::model::unresolved_model;
use super::state::{budget_block, workspace_observation};
use super::tools::tool_row;
use super::{emit, load};
use crate::util::now_ms;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Authorize exactly one successor attempt. Never clears a lost reservation.
pub fn retry_model(
    conn: &Connection,
    run_id: &str,
    turn: i64,
    attempt: i64,
    reason: &str,
) -> Result<()> {
    if reason.trim().is_empty() {
        bail!("model retry needs a reason");
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let run = load(&tx, run_id)?;
    let expected = if turn < 0 {
        -(run.verifications + 1)
    } else {
        assistant_turns(&tx, run_id)?
    };
    if run.engine != "orbd" || run.state != "Paused" || turn != expected {
        bail!("model retry requires the paused first-party run's unresolved turn");
    }
    let (latest, state, reserved, granted, sha): (i64, String, Option<f64>, Option<i64>, String) = tx.query_row(
        "SELECT attempt, state, reserved_usd, retry_authorized_at, request_sha256 FROM model_calls WHERE run_id = ?1 AND turn = ?2 ORDER BY attempt DESC LIMIT 1", params![run_id, turn], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    if latest != attempt || state != "Lost" || granted.is_some() {
        bail!(
            "not a recovered unresolved model attempt; restart agentd to recover legacy failures first"
        );
    }
    if let Some(why) = budget_block(&run) {
        bail!("cannot authorize model retry: {why}");
    }
    let reserve = reserved.context("no known reservation for replacement")?;
    if reserve > run.max_usd - run.cost_usd - run.lost_cost_upper_usd {
        bail!("remaining cumulative budget cannot cover replacement reservation");
    }
    let tools: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_tool_calls WHERE run_id = ?1 AND state = 'Ambiguous')",
        [run_id],
        |r| r.get(0),
    )?;
    if tools {
        bail!(
            "interrupted tools require their own resolution; model authorization does not resolve them"
        );
    }
    let who = std::env::var("USER").unwrap_or_else(|_| "operator".into());
    tx.execute("UPDATE model_calls SET retry_authorized_by = ?1, retry_authorized_at = ?2, retry_reason = ?3 WHERE run_id = ?4 AND turn = ?5 AND attempt = ?6", params![who, now_ms(), reason, run_id, turn, attempt])?;
    tx.execute("UPDATE agent_runs SET state = ?1, state_reason = NULL, pause_requested = 0, updated_at = ?2 WHERE id = ?3", params![if turn < 0 { "Verifying" } else { "Running" }, now_ms(),run_id])?;
    emit(
        &tx,
        run_id,
        &run.root_goal_id,
        "model_retry_authorized",
        json!({"turn":turn,"previous_attempt":attempt,"next_attempt":attempt+1,"request_sha256":sha,"by":who,"reason":reason,"lost_cost_upper_usd":run.lost_cost_upper_usd}),
    )?;
    tx.commit()?;
    Ok(())
}

/// Resume a paused run; model spending is a separate operator authorization.
pub fn resume(conn: &Connection, run_id: &str, resolve: Option<(&str, &str)>) -> Result<()> {
    let before = load(conn, run_id)?;
    if before.state != "Paused" {
        bail!("run {run_id} is {}", before.state);
    }
    if unresolved_model(conn, run_id)? {
        bail!("unresolved model request: use agent retry-model, not tool --resolve");
    }
    let seq: i64 = conn.query_row(
        "SELECT coalesce(max(seq),0) FROM agent_events WHERE run_id=?1",
        [run_id],
        |r| r.get(0),
    )?;
    let baseline: Option<String> = conn.query_row(
        "SELECT data FROM agent_events WHERE run_id=?1 AND type='workspace_checkpoint' AND seq > coalesce((SELECT max(seq) FROM agent_events WHERE run_id=?1 AND type IN ('run_paused','tool_ambiguous','model_call_lost','run_resumed','run_continued')),0) ORDER BY seq DESC LIMIT 1",
        [run_id], |r| r.get(0)).optional()?;
    let baseline: Value = baseline
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or(json!({}));
    let current = if baseline["status"] == "observed" {
        workspace_observation(conn, &before)
    } else {
        json!({"status":"unknown"})
    };
    let freshness = if current["status"] != "observed" {
        "unknown"
    } else if current["identity"] == baseline["identity"] {
        "unchanged"
    } else {
        "changed"
    };
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let run = load(&tx, run_id)?;
    let latest: i64 = tx.query_row(
        "SELECT coalesce(max(seq),0) FROM agent_events WHERE run_id=?1",
        [run_id],
        |r| r.get(0),
    )?;
    if latest != seq {
        bail!("run changed during workspace observation; inspect it and retry resume");
    }
    if run.state != "Paused" {
        bail!("run {run_id} is {}", run.state);
    }
    if unresolved_model(&tx, run_id)? {
        bail!("unresolved model request: use agent retry-model, not tool --resolve");
    }
    if let Some((call, how)) = resolve {
        let row = tool_row(&tx, run_id, call)?.with_context(|| format!("no tool call {call}"))?;
        if row.state != "Ambiguous" {
            bail!("tool call {call} is {}, not Ambiguous", row.state);
        }
        match how {
            "retry" => {
                // What was approved stays approved: nobody can be asked about the same call twice.
                tx.execute("UPDATE agent_tool_calls SET state = iif(EXISTS (SELECT 1 FROM agent_approvals WHERE run_id = ?1 AND call_id = ?2 AND state = 'Approved'), 'AwaitingApproval', 'Intent'), attempt = attempt + 1, orb_task_id = NULL WHERE run_id = ?1 AND call_id = ?2", params![run_id, call])?;
                tx.execute("UPDATE agent_effects SET state = 'Executing', result = ?3 WHERE run_id = ?1 AND call_id = ?2 AND state = 'Ambiguous'", params![run_id, call, crate::approved_push::ASKED_AGAIN])?;
            }
            "fail" | "applied" => {
                let out = if how == "fail" {
                    "ERROR: the operator marked this interrupted call as failed; inspect the workspace before continuing"
                } else {
                    "OK (the operator confirmed this interrupted call took effect)"
                };
                tx.execute(
                    "UPDATE agent_tool_calls SET state = 'Completed', is_error = ?1, result = ?2, finished_at = ?3 WHERE run_id = ?4 AND call_id = ?5",
                    params![how == "fail", json!({ "is_error": how == "fail", "output": out }).to_string(), now_ms(), run_id, call],
                )?;
                append_msg(&tx, run_id, "tool", Some(out), None, Some(call))?;
                tx.execute("UPDATE agent_effects SET state = ?1 WHERE run_id = ?2 AND call_id = ?3 AND state = 'Ambiguous'", params![if how == "fail" { "Failed" } else { "Done" }, run_id, call])?;
            }
            other => bail!("resolution must be retry, fail or applied (got {other})"),
        }
        emit(
            &tx,
            run_id,
            &run.root_goal_id,
            "operator_resolved",
            json!({ "call_id": call, "resolution": how }),
        )?;
    }
    let ambiguous: i64 = tx.query_row(
        "SELECT count(*) FROM agent_tool_calls WHERE run_id = ?1 AND state = 'Ambiguous'",
        [run_id],
        |r| r.get(0),
    )?;
    if ambiguous > 0 {
        bail!(
            "run has {ambiguous} ambiguous tool call(s); resume with --resolve <call_id>=retry|fail|applied"
        );
    }
    emit(
        &tx,
        run_id,
        &run.root_goal_id,
        "workspace_freshness",
        json!({"status":freshness, "baseline":baseline, "current":current}),
    )?;
    if freshness != "unchanged" {
        let message = format!(
            "Host resume freshness: {freshness}. Previous workspace observations may be stale. Reinspect relevant source, tests and Git status before relying on old tool output or making further edits. This is not permission to replay uncertain effects or increase any budget."
        );
        tx.execute("INSERT INTO agent_steering (run_id,message,requested_by,created_at) VALUES (?1,?2,'host:resume-freshness',?3)", params![run_id,message,now_ms()])?;
    }
    tx.execute("UPDATE agent_runs SET state = 'Running', state_reason = NULL, pause_requested = 0, updated_at = ?1 WHERE id = ?2", params![now_ms(), run_id])?;
    emit(&tx, run_id, &run.root_goal_id, "run_resumed", json!({}))?;
    tx.commit()?;
    Ok(())
}

/// Persistent sessions: continue a finished run's conversation with a new instruction.
pub fn continue_run(conn: &Connection, run_id: &str, message: &str, extra_secs: i64) -> Result<()> {
    if message.trim().is_empty() {
        bail!("a continuation needs an instruction");
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let run = load(&tx, run_id)?;
    let managed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM goals WHERE id=?1)",
        [&run.root_goal_id],
        |r| r.get(0),
    )?;
    if managed {
        bail!(
            "goal-owned runs cannot be continued outside their immutable plan; authorize a new goal"
        );
    }
    if run.engine != "orbd" {
        bail!("external engines remain disabled");
    }
    if !matches!(run.state.as_str(), "Completed" | "Failed") {
        bail!(
            "only Completed or Failed runs can be continued (run is {})",
            run.state
        );
    }
    let other: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_runs WHERE orb=?1 AND id!=?2 AND state IN ('Running','Paused','AwaitingApproval','Verifying'))", params![run.orb, run_id], |r| r.get(0))?;
    if other {
        bail!("another run owns this orb; stop that run or use a separate orb");
    }
    if unresolved_model(&tx, run_id)? {
        bail!("unresolved model request; continue cannot authorize model spending");
    }
    append_msg(&tx, run_id, "user", Some(message), None, None)?;
    tx.execute(
        "UPDATE agent_runs SET state = 'Running', state_reason = NULL, receipt_path = NULL, finished_at = NULL, network_restored = 0,
           deadline_at = max(deadline_at, ?1), updated_at = ?2 WHERE id = ?3",
        params![now_ms() + extra_secs * 1000, now_ms(), run_id],
    )?;
    emit(
        &tx,
        run_id,
        &run.root_goal_id,
        "run_continued",
        json!({ "message": message }),
    )?;
    tx.commit()?;
    Ok(())
}
