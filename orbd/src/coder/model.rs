//! Model calls: journaled, reserved against the budget, and sent once.

use super::journal::{append_msg, assistant_turns};
use super::lease::check_lease;
use super::state::{budget_block, checkpoint_paused, set_state};
use super::{Ctx, emit, excerpt, gateway, hconn, history, load};
use crate::crash;
use crate::util::{now_ms, sha256_hex};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

fn completed_response(conn: &Connection, run: &str, turn: i64) -> Result<Option<Value>> {
    let r: Option<String> = conn
        .query_row(
            "SELECT response FROM model_calls WHERE run_id = ?1 AND turn = ?2 AND state = 'Completed'",
            params![run, turn],
            |r| r.get(0),
        )
        .optional()?;
    Ok(r.map(|s| serde_json::from_str(&s)).transpose()?)
}

// Caller holds an IMMEDIATE transaction and the current supervisor lease.
pub(super) fn lose_model_call(
    conn: &Connection,
    run: &str,
    turn: i64,
    attempt: i64,
    why: &str,
) -> Result<()> {
    let r = load(conn, run)?;
    let reserved: Option<f64> = conn.query_row(
        "SELECT reserved_usd FROM model_calls WHERE run_id = ?1 AND turn = ?2 AND attempt = ?3",
        params![run, turn, attempt],
        |r| r.get(0),
    )?;
    let upper = reserved.unwrap_or((r.max_usd - r.cost_usd - r.lost_cost_upper_usd).max(0.0));
    if conn.execute("UPDATE model_calls SET state = 'Lost', cost_usd = NULL, error = coalesce(error || '; ', '') || ?1, finished_at = ?2 WHERE run_id = ?3 AND turn = ?4 AND attempt = ?5 AND state IN ('Sent','Failed')", params![why, now_ms(), run, turn, attempt])? == 0 {
        return Ok(());
    }
    conn.execute("UPDATE agent_runs SET lost_model_calls = lost_model_calls + 1, lost_cost_upper_usd = lost_cost_upper_usd + ?1 WHERE id = ?2", params![upper, run])?;
    let reason = format!(
        "model turn {turn} attempt {attempt} uncertain; use agent retry-model to authorize new spending"
    );
    conn.execute("UPDATE agent_runs SET state = 'Paused', state_reason = ?1, updated_at = ?2 WHERE id = ?3 AND state NOT IN ('Completed','Cancelled')", params![reason, now_ms(), run])?;
    emit(
        conn,
        run,
        &r.root_goal_id,
        "model_call_lost",
        json!({"turn":turn,"attempt":attempt,"charged_upper_bound_usd":upper,"actual_cost_usd":null,"reason":why}),
    )?;
    if !matches!(r.state.as_str(), "Completed" | "Cancelled") {
        emit(
            conn,
            run,
            &r.root_goal_id,
            "run_paused",
            json!({"reason":reason}),
        )?;
    }
    Ok(())
}

pub(super) fn unresolved_model(conn: &Connection, run: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM model_calls c WHERE c.run_id = ?1 AND (c.turn = ?2 OR c.turn < 0) AND (c.state = 'Sent' OR (c.state IN ('Lost','Failed') AND c.retry_authorized_at IS NULL)) AND c.attempt = (SELECT max(attempt) FROM model_calls WHERE run_id = c.run_id AND turn = c.turn))", params![run, assistant_turns(conn, run)?], |r| r.get(0))?)
}

pub(super) fn h_model(ctx: &Ctx, b: &Value) -> Result<Value> {
    model_call(ctx, b, None)
}

/// Derive a bounded failure window from durable results, never process-local
/// counters. Successful polling is not a failure, and timing/task IDs are not
/// meaningful changes in outcome. Explicit resume/continuation starts a window.
fn repeated_tool_failure(conn: &Connection, run: &str) -> Result<Option<String>> {
    let mut st = conn.prepare(
        "SELECT t.name, t.args, t.result FROM agent_events e
         JOIN agent_tool_calls t ON t.run_id=e.run_id AND t.call_id=json_extract(e.data,'$.call_id')
         WHERE e.run_id=?1 AND e.type='tool_result' AND e.seq >
           coalesce((SELECT max(seq) FROM agent_events WHERE run_id=?1 AND type IN ('run_resumed','run_continued')),0)
         ORDER BY e.seq DESC LIMIT 6")?;
    let rows = st.query_map([run], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut recent = vec![];
    for row in rows {
        let (name, args, result) = row?;
        let args: Value = serde_json::from_str(&args)?;
        let result: Value = serde_json::from_str(&result)?;
        let failed = result["is_error"] == true
            || result["data"]["timed_out"] == true
            || result["data"]["exit_code"]
                .as_i64()
                .is_some_and(|code| code != 0);
        if !failed {
            break;
        }
        recent.push((
            name,
            args,
            result["output"].clone(),
            result["data"]["exit_code"].clone(),
        ));
    }
    let pattern = if recent.len() >= 3 && recent[..3].iter().all(|r| r == &recent[0]) {
        Some("3 consecutive identical failures")
    } else if recent.len() == 6
        && recent[0] != recent[1]
        && (0..4).all(|i| recent[i] == recent[i + 2])
    {
        Some("3 alternating failure pairs")
    } else {
        None
    };
    Ok(pattern.map(|pattern| format!("nonproductive tool loop: {pattern}; inspect tool results, use agent steer to change approach, then agent resume (budgets unchanged)")))
}

// Review calls use the ordinary durable model journal and spend accounting,
// but never enter the writer's assistant history or execute reviewer tools.
pub(super) fn model_call(ctx: &Ctx, b: &Value, reviewer: Option<&str>) -> Result<Value> {
    let db = hconn(&ctx.home)?;
    // Admission and attempt allocation share a write transaction. Two clients
    // cannot dispatch the same turn, or consume an operator grant twice.
    let conn = rusqlite::Transaction::new_unchecked(&db, rusqlite::TransactionBehavior::Immediate)?;
    check_lease(&conn, ctx.epoch)?;
    let run_id = b["run"].as_str().context("run")?;
    let turn = b["turn"].as_i64().context("turn")?;
    if reviewer.is_none() && turn < 0 {
        bail!("negative model turns are reserved for supervisor review");
    }
    let mut run = load(&conn, run_id)?;
    if let Some(model) = reviewer {
        crate::skills::review_model(&run.model, model)?;
        run.model = model.to_string();
    }
    // Reject before journaling a dispatch/reservation: saved per-model prices
    // cannot authorize a different model, including CLI and reviewer requests.
    if std::env::var("ORBD_MODEL_ONLY").is_ok_and(|model| model != run.model) {
        bail!(
            "model differs from the workbench's priced model; select it in Setup before starting work"
        );
    }
    if let Some(resp) = completed_response(&conn, run_id, turn)? {
        return Ok(json!({ "response": resp, "replayed": true }));
    }
    if run.state
        != if reviewer.is_some() {
            "Verifying"
        } else {
            "Running"
        }
    {
        return Ok(json!({ "stop": run.state }));
    }
    let expected = assistant_turns(&conn, run_id)?;
    if reviewer.is_none() && turn != expected {
        return Ok(json!({ "error": format!("turn {turn} is not the next turn ({expected})") }));
    }
    let previous: Option<(String, Option<i64>, String)> = conn.query_row(
        "SELECT state, retry_authorized_at, request_sha256 FROM model_calls WHERE run_id = ?1 AND turn = ?2 ORDER BY attempt DESC LIMIT 1",
        params![run_id, turn], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?;
    if let Some((state, authorization, _)) = &previous {
        if state == "Sent" {
            return Ok(json!({ "pending": true }));
        }
        if authorization.is_none() {
            conn.execute("UPDATE agent_runs SET state = 'Paused', state_reason = 'model attempt requires explicit retry authorization' WHERE id = ?1", [run_id])?;
            emit(
                &conn,
                run_id,
                &run.root_goal_id,
                "run_paused",
                json!({"reason":"unresolved model attempt", "turn":turn}),
            )?;
            conn.commit()?;
            return Ok(json!({ "stop": "Paused" }));
        }
    }
    if let Some(why) = budget_block(&run) {
        conn.commit()?;
        set_state(
            &db,
            ctx.epoch,
            &run,
            "Failed",
            Some(&format!("budget exceeded: {why}")),
        )?;
        return Ok(json!({ "stop": "Failed", "reason": why }));
    }
    let req = &b["request"];
    let sent: Vec<Value> = req["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m["role"] != "system")
        .collect();
    if reviewer.is_none() && sent != history(&conn, run_id)? {
        return Ok(json!({ "error": "request history does not match the journal" }));
    }
    if reviewer.is_none()
        && let Some(reason) = repeated_tool_failure(&conn, run_id)?
    {
        conn.execute(
            "UPDATE agent_runs SET state='Paused', state_reason=?1, updated_at=?2 WHERE id=?3",
            params![reason, now_ms(), run_id],
        )?;
        emit(
            &conn,
            run_id,
            &run.root_goal_id,
            "run_paused",
            json!({"reason":reason}),
        )?;
        conn.commit()?;
        checkpoint_paused(&db, ctx.epoch, &run)?;
        return Ok(json!({"stop":"Paused", "reason":reason}));
    }
    let used = run.prompt_tokens + run.completion_tokens;
    let mut max_out = req["max_tokens"]
        .as_i64()
        .unwrap_or(4096)
        .min(run.max_tokens - used)
        .max(1);
    // Strict spend ceiling. Upper bound for this call: every request byte as a
    // prompt token (tokens <= bytes) plus max_out completion tokens. With known
    // prices the call is shrunk or refused so the ceiling cannot be crossed;
    // with unknown prices the whole remaining budget is reserved.
    let remaining = run.max_usd - run.cost_usd - run.lost_cost_upper_usd;
    let mut request_bytes = serde_json::to_string(&req["messages"])?.len()
        + serde_json::to_string(&req["tools"])?.len();
    if gateway::provider()?.0 == "ANTHROPIC_API_KEY" {
        // Haiku 4.5 adds up to 588 tool-system tokens outside the supplied text.
        // Reserve 1024 in addition to the conservative one-token-per-byte bound.
        request_bytes += 1024;
    }
    let reserved = match gateway::pricing(&run.model) {
        Some((p_in, p_out)) => {
            let prompt_upper = request_bytes as f64 * p_in;
            let afford = if p_out > 0.0 {
                ((remaining - prompt_upper) / p_out).floor()
            } else {
                f64::MAX
            };
            if prompt_upper > remaining || afford < 1.0 {
                let why = format!(
                    "the next model call could exceed the spend ceiling (${remaining:.6} left, prompt alone up to ${prompt_upper:.6})"
                );
                conn.commit()?;
                set_state(
                    &db,
                    ctx.epoch,
                    &run,
                    "Failed",
                    Some(&format!("budget exceeded: {why}")),
                )?;
                return Ok(json!({ "stop": "Failed", "reason": why }));
            }
            max_out = max_out.min(afford.min(i64::MAX as f64) as i64);
            prompt_upper + max_out as f64 * p_out
        }
        None if gateway::provider()?.0 == "ANTHROPIC_API_KEY" => {
            // A known local refusal is not a dispatched/ambiguous attempt.
            conn.commit()?;
            set_state(
                &db,
                ctx.epoch,
                &run,
                "Failed",
                Some("Anthropic model prices are not configured; no request dispatched"),
            )?;
            return Ok(json!({"stop":"Failed", "reason":"model prices required"}));
        }
        None => remaining.max(0.0),
    };
    let mut body = json!({
        "model": run.model,
        "messages": req["messages"],
        "tools": req["tools"],
        "tool_choice": req.get("tool_choice").cloned().unwrap_or(json!("auto")),
        "max_tokens": max_out,
    });
    if reviewer.is_some() {
        body.as_object_mut().unwrap().remove("tools");
        body.as_object_mut().unwrap().remove("tool_choice");
    }
    let body_s = body.to_string();
    if previous
        .as_ref()
        .is_some_and(|(_, _, sha)| *sha != sha256_hex(body_s.as_bytes()))
    {
        let reason = "replacement request does not match the authorized request hash";
        conn.execute(
            "UPDATE agent_runs SET state = 'Paused', state_reason = ?1 WHERE id = ?2",
            params![reason, run_id],
        )?;
        emit(
            &conn,
            run_id,
            &run.root_goal_id,
            "run_paused",
            json!({"reason":reason,"turn":turn}),
        )?;
        conn.commit()?;
        return Ok(json!({"stop":"Paused", "error":reason}));
    }
    let attempt: i64 = conn.query_row(
        "INSERT INTO model_calls (run_id, turn, attempt, state, request, request_sha256, started_at, reserved_usd)
         SELECT ?1, ?2, coalesce(max(attempt), 0) + 1, 'Sent', ?3, ?4, ?5, ?6
         FROM model_calls WHERE run_id = ?1 AND turn = ?2 RETURNING attempt",
        params![run_id, turn, body_s, sha256_hex(body_s.as_bytes()), now_ms(), reserved],
        |r| r.get(0),
    )?;
    emit(
        &conn,
        run_id,
        &run.root_goal_id,
        "model_request",
        json!({
                "turn": turn, "attempt": attempt, "messages": sent.len() + 1, "max_tokens": max_out, "reserved_usd": reserved,
                "request_sha256": sha256_hex(body_s.as_bytes()),
        }),
    )?;
    conn.commit()?;
    let conn = db;
    crash::point("agent.model.before_upstream");
    let started = now_ms();
    let res = gateway::call(&ctx.home, &body);
    crash::point("agent.model.after_upstream");
    let mut resp = match res {
        Ok(v) => v,
        Err(e) => {
            let tx = rusqlite::Transaction::new_unchecked(
                &conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            check_lease(&tx, ctx.epoch)?;
            lose_model_call(&tx, run_id, turn, attempt, &format!("{e:#}"))?;
            tx.commit()?;
            return Ok(json!({ "stop": "Paused", "error": format!("{e:#}") }));
        }
    };
    // Normalise tool call ids so the journal is self-consistent.
    let mut msg = resp["choices"][0]["message"].clone();
    if let Some(tcs) = msg["tool_calls"].as_array_mut() {
        for (i, tc) in tcs.iter_mut().enumerate() {
            if tc["id"].as_str().unwrap_or("").is_empty() {
                tc["id"] = json!(format!("call_{turn}_{i}"));
            }
            tc["type"] = json!("function");
        }
        resp["choices"][0]["message"]["tool_calls"] = msg["tool_calls"].clone();
    }
    let tool_calls = msg["tool_calls"]
        .as_array()
        .filter(|a| !a.is_empty())
        .map(|a| Value::Array(a.clone()));
    let content = msg["content"].as_str().map(str::to_string);
    let usage = resp["usage"].clone();
    let pt = usage["prompt_tokens"].as_i64().filter(|n| *n >= 0);
    let ct = usage["completion_tokens"].as_i64().filter(|n| *n >= 0);
    let priced = ["ORBD_PRICE_IN_PER_MTOK", "ORBD_PRICE_OUT_PER_MTOK"]
        .iter()
        .all(|k| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .is_some_and(|p| p.is_finite() && p >= 0.0)
        });
    let cost = usage
        .get("cost")
        .map(|v| v.as_f64())
        .unwrap_or_else(|| priced.then(|| gateway::cost(&usage)))
        .filter(|c| c.is_finite() && *c >= 0.0);
    let resp_s = resp.to_string();
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
    check_lease(&tx, ctx.epoch)?;
    let (Some(pt), Some(ct), Some(cost)) = (pt, ct, cost) else {
        // Keep the received evidence, but never turn missing billing into $0
        // or release the reservation. No assistant turn is committed/replayed.
        tx.execute("UPDATE model_calls SET response = ?1, upstream_id = ?2 WHERE run_id = ?3 AND turn = ?4 AND attempt = ?5",
            params![resp_s, resp["id"].as_str(), run_id, turn, attempt])?;
        lose_model_call(
            &tx,
            run_id,
            turn,
            attempt,
            "response usage/cost missing or invalid; actual provider charge unknown",
        )?;
        tx.commit()?;
        return Ok(json!({"stop":"Paused", "error":"unknown model usage/cost"}));
    };
    tx.execute(
        "UPDATE model_calls SET state = 'Completed', response = ?1, prompt_tokens = ?2, completion_tokens = ?3,
           cost_usd = ?4, upstream_id = ?5, finished_at = ?6 WHERE run_id = ?7 AND turn = ?8 AND attempt = ?9",
        params![resp_s, pt, ct, cost, resp["id"].as_str(), now_ms(), run_id, turn, attempt],
    )?;
    tx.execute(
        "UPDATE agent_runs SET turns = turns + 1, prompt_tokens = prompt_tokens + ?1, completion_tokens = completion_tokens + ?2,
           cost_usd = cost_usd + ?3, updated_at = ?4 WHERE id = ?5",
        params![pt, ct, cost, now_ms(), run_id],
    )?;
    if reviewer.is_none() {
        append_msg(
            &tx,
            run_id,
            "assistant",
            content.as_deref(),
            tool_calls.as_ref(),
            None,
        )?;
    }
    let calls: Vec<Value> = tool_calls.as_ref().and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().map(|tc| json!({
        "id": tc["id"], "name": tc["function"]["name"], "arguments": excerpt(tc["function"]["arguments"].as_str().unwrap_or(""), 500),
    })).collect();
    emit(
        &tx,
        run_id,
        &run.root_goal_id,
        "model_response",
        json!({
            "turn": turn, "attempt": attempt, "content": content.as_deref().map(|c| excerpt(c, 2000)), "tool_calls": calls,
            "usage": { "prompt_tokens": pt, "completion_tokens": ct, "cost_usd": cost },
            "latency_ms": now_ms() - started, "response_sha256": sha256_hex(resp_s.as_bytes()),
        }),
    )?;
    tx.commit()?;
    Ok(json!({ "response": resp }))
}
