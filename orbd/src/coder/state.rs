//! Changes of a run's state, the workspace checkpoint a pause leaves, and the budget check.

use super::lease::check_lease;
use super::{Ctx, Run, agentd, emit, history, load};
use crate::host::Host;
use crate::util::now_ms;
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

pub(super) fn set_state(
    conn: &Connection,
    ctx: &Ctx,
    run: &Run,
    state: &str,
    reason: Option<&str>,
) -> Result<()> {
    // The deadline monitor and the request handlers can both fail a run. Fence the
    // operation before signalling, then check the lease again inside the commit.
    // Never keep an SQLite write transaction open while waiting for a process.
    check_lease(conn, ctx.epoch)?;
    let changed = agentd::with_stopped_loop(ctx, &run.id, || {
        publish_state(conn, ctx.epoch, run, state, reason)
    })?;
    if changed && state == "Paused" {
        checkpoint_paused(conn, ctx.epoch, run)?;
    }
    Ok(())
}

fn publish_state(
    conn: &Connection,
    epoch: i64,
    run: &Run,
    state: &str,
    reason: Option<&str>,
) -> Result<bool> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    check_lease(&tx, epoch)?;
    let terminal = matches!(state, "Completed" | "Failed" | "Cancelled");
    let changed = tx.execute(
        "UPDATE agent_runs SET state = ?1, state_reason = ?2, updated_at = ?3,
           pause_requested = CASE WHEN ?1 = 'Paused' THEN 0 ELSE pause_requested END,
           finished_at = CASE WHEN ?4 THEN ?3 ELSE finished_at END
         WHERE id = ?5 AND state NOT IN ('Failed','Cancelled','Completed')",
        params![state, reason, now_ms(), terminal, run.id],
    )?;
    if changed == 0 {
        // Another path finished the run while we waited. Keep its reason and event.
        return Ok(false);
    }
    emit(
        &tx,
        &run.id,
        &run.root_goal_id,
        &format!("run_{}", state.to_lowercase()),
        json!({ "reason": reason }),
    )?;
    tx.commit()?;
    Ok(true)
}

pub(super) fn workspace_observation(conn: &Connection, run: &Run) -> Value {
    let observed = conn
        .path()
        .and_then(|p| Path::new(p).parent())
        .context("host database has no path")
        .and_then(Host::open)
        .and_then(|h| crate::contract::workspace_identity(&h, &run.orb));
    match observed {
        Ok(identity) => json!({"status":"observed", "identity":identity}),
        Err(_) => {
            json!({"status":"unknown", "reason":"workspace unavailable, unsupported or exceeds bounded checkpoint limits"})
        }
    }
}

/// Only a settled tool/model boundary can supply a freshness baseline. Never
/// bless an interrupted call, and never hold a database write lock over Docker.
pub(super) fn checkpoint_paused(conn: &Connection, epoch: i64, run: &Run) -> Result<()> {
    let seq: i64 = conn.query_row(
        "SELECT coalesce(max(seq),0) FROM agent_events WHERE run_id=?1",
        [&run.id],
        |r| r.get(0),
    )?;
    let busy: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM agent_tool_calls WHERE run_id=?1 AND state!='Completed') OR EXISTS(SELECT 1 FROM model_calls WHERE run_id=?1 AND state='Sent')", [&run.id], |r| r.get(0))?;
    let messages = history(conn, &run.id)?;
    let answered: HashSet<&str> = messages
        .iter()
        .filter_map(|m| m["tool_call_id"].as_str())
        .collect();
    let unanswered = messages
        .iter()
        .filter_map(|m| m["tool_calls"].as_array())
        .flatten()
        .any(|c| !answered.contains(c["id"].as_str().unwrap_or("")));
    let observation = if run.state == "Running" && !busy && !unanswered {
        workspace_observation(conn, run)
    } else {
        json!({"status":"unknown", "reason":"pause was not at a settled execution boundary"})
    };
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    check_lease(&tx, epoch)?;
    let current: i64 = tx.query_row(
        "SELECT coalesce(max(seq),0) FROM agent_events WHERE run_id=?1",
        [&run.id],
        |r| r.get(0),
    )?;
    if load(&tx, &run.id)?.state == "Paused" && current == seq {
        emit(
            &tx,
            &run.id,
            &run.root_goal_id,
            "workspace_checkpoint",
            observation,
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn budget_block(run: &Run) -> Option<String> {
    let tokens = run.prompt_tokens + run.completion_tokens;
    if run.turns >= run.max_turns {
        return Some(format!("max model turns ({}) reached", run.max_turns));
    }
    if tokens >= run.max_tokens {
        return Some(format!(
            "max tokens ({}) reached ({tokens} used)",
            run.max_tokens
        ));
    }
    let spent = run.cost_usd + run.lost_cost_upper_usd;
    if spent >= run.max_usd {
        return Some(format!(
            "max spend ${:.4} reached (${:.4} known + ${:.4} reserved for lost calls)",
            run.max_usd, run.cost_usd, run.lost_cost_upper_usd
        ));
    }
    if now_ms() > run.deadline_at {
        return Some("wall-clock deadline passed".into());
    }
    None
}
