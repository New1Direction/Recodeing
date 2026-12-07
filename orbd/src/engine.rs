//! Engines (Spike 002C.3): the unmodified Claude Code CLI as an agent engine
//! behind the same authority as the first-party loop.
//!
//! ```text
//!   engine-driver.ts ──spawns──► claude -p … (trusted host process, isolated HOME,
//!        │                         built-in tools disabled, API-key auth only)
//!        │                           │ model calls                 │ tool calls (MCP stdio)
//!        │                           ▼                             ▼
//!        │               engine gateway (this module,      engine-broker.ts
//!        │               127.0.0.1, per-run token)               │
//!        └──────────── agentd (journal, budgets, approvals, orb execution, verification)
//! ```
//!
//! * Model authentication stays here. The engine process gets a per-run
//!   capability token (only its digest is stored), never the provider key.
//!   The gateway swaps in the host's Anthropic **API key** (host credential
//!   store) and refuses consumer OAuth tokens outright. Nothing here reads,
//!   stores or forwards Claude.ai credentials.
//! * The gateway, not the engine's own flags or hooks, decides what the model
//!   may see: a request offering any tool not served by the ImOrb broker is
//!   refused, and a tool result for a non-broker tool that is not an error
//!   fails the run (fail closed).
//! * A broker tool call executes only if it binds to a tool call the gateway
//!   recorded from the model's response; then it goes through the ordinary
//!   tool journal (classification, approvals, exactly-once orb execution).
//! * Budgets (turns, tokens, USD, deadline) are enforced per gateway call
//!   with a reservation, exactly like the first-party loop.

use super::*;
use std::collections::HashMap;
use std::net::{TcpListener, TcpStream};

pub const BROKER_TS: &str = include_str!("../agent/engine_broker.ts");
pub const DRIVER_TS: &str = include_str!("../agent/engine_driver.ts");
/// Claude Code names MCP tools `mcp__<server>__<tool>`; our server is "imorb".
pub const TOOL_PREFIX: &str = "mcp__imorb__";
const TOKEN_PREFIX: &str = "orbd-engine-";

pub fn port_file(home: &Path) -> PathBuf {
    home.join("runtime").join("engine-gateway.port")
}

pub fn engine_dir(home: &Path, run: &str) -> PathBuf {
    run_dir(home, run).join("engine")
}

// ---------------------------------------------------------------------------
// Per-run capability tokens

/// Mint a fresh token for a run's engine process, replacing any previous one
/// (a restarted driver gets a new token; the old one stops working).
pub fn mint_token(conn: &Connection, run: &str) -> Result<String> {
    let token = format!("{TOKEN_PREFIX}{}{}", nonce(), nonce());
    conn.execute(
        "INSERT INTO engine_tokens (run_id, token_sha256, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(run_id) DO UPDATE SET token_sha256 = ?2, created_at = ?3",
        params![run, sha256_hex(token.as_bytes()), now_ms()],
    )?;
    Ok(token)
}

pub fn revoke_token(conn: &Connection, run: &str) -> Result<()> {
    conn.execute("DELETE FROM engine_tokens WHERE run_id = ?1", [run])?;
    Ok(())
}

fn run_for_token(conn: &Connection, token: &str) -> Result<Option<String>> {
    if !token.starts_with(TOKEN_PREFIX) {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT run_id FROM engine_tokens WHERE token_sha256 = ?1",
            [sha256_hex(token.as_bytes())],
            |r| r.get(0),
        )
        .optional()?)
}

/// Classify the credential an engine presented. Only our own per-run token is
/// accepted; anything that looks like a consumer OAuth token is refused and
/// never forwarded or stored.
pub fn presented_token(headers: &HashMap<String, String>) -> Result<String, String> {
    let bearer = headers
        .get("authorization")
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim);
    let key = headers.get("x-api-key").map(|s| s.trim());
    let t = key.or(bearer).unwrap_or("");
    if t.starts_with("sk-ant-oat")
        || (bearer.is_some() && !bearer.unwrap_or("").starts_with(TOKEN_PREFIX))
    {
        return Err("consumer OAuth credentials are not accepted; engines authenticate with a per-run ImOrb token".into());
    }
    if t.is_empty() {
        return Err("missing engine token".into());
    }
    Ok(t.to_string())
}

// ---------------------------------------------------------------------------
// Request policy (pure; unit-tested)

/// Ok(true) for a main agent turn (it offers the ImOrb tools), Ok(false) for a
/// tool-less side call. Err if the request exposes any tool that the ImOrb
/// broker does not serve: built-in engine tools, server tools, other MCP servers.
pub fn check_request(body: &Value) -> Result<bool, String> {
    let tools = body["tools"].as_array().cloned().unwrap_or_default();
    for t in &tools {
        let name = t["name"].as_str().unwrap_or("");
        let ty = t["type"].as_str().unwrap_or("custom");
        if ty != "custom" {
            return Err(format!(
                "server tool {name:?} ({ty}) is not allowed; only ImOrb broker tools are"
            ));
        }
        if !name.starts_with(TOOL_PREFIX) {
            return Err(format!(
                "tool {name:?} is not served by the ImOrb broker; built-in engine tools are not allowed"
            ));
        }
    }
    if body["mcp_servers"].is_array() {
        return Err("remote MCP servers are not allowed".into());
    }
    Ok(!tools.is_empty())
}

/// The journal's (OpenAI-style) form of an Anthropic assistant message.
pub fn to_journal_message(resp: &Value) -> (Option<String>, Option<Value>) {
    let mut text = String::new();
    let mut calls = vec![];
    for b in resp["content"].as_array().cloned().unwrap_or_default() {
        match b["type"].as_str() {
            Some("text") => text.push_str(b["text"].as_str().unwrap_or("")),
            Some("tool_use") => {
                let raw = b["name"].as_str().unwrap_or("");
                let name = match raw.strip_prefix(TOOL_PREFIX) {
                    Some(n) => n.to_string(),
                    None => format!("engine:{raw}"),
                };
                calls.push(json!({ "id": b["id"], "type": "function", "function": { "name": name, "arguments": b["input"].to_string() } }));
            }
            _ => {}
        }
    }
    (
        if text.is_empty() && !calls.is_empty() {
            None
        } else {
            Some(text)
        },
        if calls.is_empty() {
            None
        } else {
            Some(Value::Array(calls))
        },
    )
}

/// Server-sent events for a complete (non-streamed) Anthropic message, so a
/// streaming client gets exactly what the gateway journaled.
pub fn to_sse(msg: &Value) -> String {
    let mut out = String::new();
    let mut ev = |t: &str, d: Value| out.push_str(&format!("event: {t}\ndata: {d}\n\n"));
    let mut start = msg.clone();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    start["stop_sequence"] = Value::Null;
    let mut u = msg["usage"].clone();
    if u.is_object() {
        u["output_tokens"] = json!(0);
    }
    start["usage"] = u;
    ev(
        "message_start",
        json!({ "type": "message_start", "message": start }),
    );
    for (i, b) in msg["content"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        match b["type"].as_str().unwrap_or("") {
            "text" => {
                ev(
                    "content_block_start",
                    json!({ "type": "content_block_start", "index": i, "content_block": { "type": "text", "text": "" } }),
                );
                ev(
                    "content_block_delta",
                    json!({ "type": "content_block_delta", "index": i, "delta": { "type": "text_delta", "text": b["text"] } }),
                );
            }
            "tool_use" => {
                let mut cb = b.clone();
                cb["input"] = json!({});
                ev(
                    "content_block_start",
                    json!({ "type": "content_block_start", "index": i, "content_block": cb }),
                );
                ev(
                    "content_block_delta",
                    json!({ "type": "content_block_delta", "index": i, "delta": { "type": "input_json_delta", "partial_json": b["input"].to_string() } }),
                );
            }
            "thinking" => {
                ev(
                    "content_block_start",
                    json!({ "type": "content_block_start", "index": i, "content_block": { "type": "thinking", "thinking": "" } }),
                );
                ev(
                    "content_block_delta",
                    json!({ "type": "content_block_delta", "index": i, "delta": { "type": "thinking_delta", "thinking": b["thinking"] } }),
                );
                if b["signature"].is_string() {
                    ev(
                        "content_block_delta",
                        json!({ "type": "content_block_delta", "index": i, "delta": { "type": "signature_delta", "signature": b["signature"] } }),
                    );
                }
            }
            _ => ev(
                "content_block_start",
                json!({ "type": "content_block_start", "index": i, "content_block": b }),
            ),
        }
        ev(
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": i }),
        );
    }
    ev(
        "message_delta",
        json!({ "type": "message_delta", "delta": { "stop_reason": msg["stop_reason"], "stop_sequence": msg["stop_sequence"] },
        "usage": { "output_tokens": msg["usage"]["output_tokens"] } }),
    );
    ev("message_stop", json!({ "type": "message_stop" }));
    out
}

/// USD per token (input, output) for engine calls. Only explicit operator
/// configuration counts; without it the gateway refuses (fail closed), since
/// a spend ceiling cannot be enforced against unknown prices.
pub fn engine_pricing() -> Option<(f64, f64)> {
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f64>().ok());
    Some((
        env("ORBD_PRICE_IN_PER_MTOK")? / 1e6,
        env("ORBD_PRICE_OUT_PER_MTOK")? / 1e6,
    ))
}

/// (prompt tokens, completion tokens, cost) from an Anthropic usage block.
pub fn usage_cost(u: &Value, p_in: f64, p_out: f64) -> (i64, i64, f64) {
    let n = |k: &str| u[k].as_i64().unwrap_or(0);
    let (inp, cw, cr, out) = (
        n("input_tokens"),
        n("cache_creation_input_tokens"),
        n("cache_read_input_tokens"),
        n("output_tokens"),
    );
    let cost =
        inp as f64 * p_in + cw as f64 * p_in * 1.25 + cr as f64 * p_in * 0.1 + out as f64 * p_out;
    (inp + cw + cr, out, cost)
}

// ---------------------------------------------------------------------------
// Upstream (the only place the Anthropic API key is used)

pub fn upstream_base() -> String {
    std::env::var("ORBD_ANTHROPIC_BASE_URL").unwrap_or_else(|_| "https://api.anthropic.com".into())
}

fn api_key(home: &Path) -> Option<String> {
    if let Ok(k) = std::env::var("ANTHROPIC_API_KEY")
        && !k.is_empty()
    {
        return Some(k);
    }
    Host::open(home).ok()?.credential("ANTHROPIC_API_KEY")
}

fn key_allowed_for(base: &str) -> bool {
    base == "https://api.anthropic.com"
        || base.starts_with("https://api.anthropic.com/")
        || std::env::var("ORBD_ALLOW_KEY_TO_CUSTOM_BASE").as_deref() == Ok("1")
}

fn upstream(home: &Path, body: &Value, headers: &HashMap<String, String>) -> Result<(u16, String)> {
    let base = upstream_base();
    let key = api_key(home)
        .filter(|_| key_allowed_for(&base))
        .context("no Anthropic API key configured (orbd host credential set ANTHROPIC_API_KEY)")?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut req = agent
        .post(format!("{}/v1/messages", base.trim_end_matches('/')))
        .header("x-api-key", &key)
        .header(
            "anthropic-version",
            headers
                .get("anthropic-version")
                .map(String::as_str)
                .unwrap_or("2023-06-01"),
        );
    // Feature betas pass through; anything OAuth-related never does.
    if let Some(b) = headers.get("anthropic-beta") {
        let keep: Vec<&str> = b
            .split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty() && !x.contains("oauth"))
            .collect();
        if !keep.is_empty() {
            req = req.header("anthropic-beta", &keep.join(","));
        }
    }
    let mut resp = req
        .send_json(body)
        .map_err(|e| anyhow!("upstream request failed: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| anyhow!("reading upstream response: {e}"))?;
    Ok((status, text))
}

fn api_error(status: u16, kind: &str, msg: &str) -> (u16, Value) {
    (
        status,
        json!({ "type": "error", "error": { "type": kind, "message": msg } }),
    )
}

// ---------------------------------------------------------------------------
// /v1/messages

/// Mirror tool results the engine sends back for calls the broker never
/// executed. A non-broker tool that "succeeded" means something ran outside
/// ImOrb's authority: Some(reason) fails the run.
fn ingest_tool_results(c: &Connection, run: &Run, body: &Value) -> Result<Option<String>> {
    let last: Option<String> = c
        .query_row("SELECT tool_calls FROM agent_messages WHERE run_id = ?1 AND role = 'assistant' ORDER BY seq DESC LIMIT 1", [&run.id], |r| r.get(0))
        .optional()?
        .flatten();
    let Some(calls) = last
        .map(|t| serde_json::from_str::<Vec<Value>>(&t))
        .transpose()?
    else {
        return Ok(None);
    };
    let mut results: HashMap<String, (bool, String)> = HashMap::new();
    if let Some(m) = body["messages"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|m| m["role"] == "user"))
    {
        for b in m["content"].as_array().cloned().unwrap_or_default() {
            if b["type"] == "tool_result" {
                let text = match &b["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|x| x["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                results.insert(
                    b["tool_use_id"].as_str().unwrap_or("").to_string(),
                    (b["is_error"].as_bool().unwrap_or(false), text),
                );
            }
        }
    }
    for call in calls {
        let id = call["id"].as_str().unwrap_or("");
        let name = call["function"]["name"].as_str().unwrap_or("");
        let answered: i64 = c.query_row("SELECT count(*) FROM agent_messages WHERE run_id = ?1 AND role = 'tool' AND tool_call_id = ?2", params![run.id, id], |r| r.get(0))?;
        let executed: i64 = c.query_row(
            "SELECT count(*) FROM agent_tool_calls WHERE run_id = ?1 AND call_id = ?2",
            params![run.id, id],
            |r| r.get(0),
        )?;
        if answered > 0 || executed > 0 {
            continue;
        }
        let Some((is_error, text)) = results.get(id) else {
            continue;
        };
        if let Some(builtin) = name.strip_prefix("engine:") {
            if !is_error {
                return Ok(Some(format!(
                    "engine reported a successful result for {builtin}, a tool outside the ImOrb broker"
                )));
            }
            append_msg(
                c,
                &run.id,
                "tool",
                Some(&format!(
                    "ERROR: refused by the engine: {}",
                    excerpt(text, 500)
                )),
                None,
                Some(id),
            )?;
            emit(
                c,
                &run.id,
                &run.root_goal_id,
                "engine_tool_refused",
                json!({ "call_id": id, "tool": builtin, "engine_said": excerpt(text, 500) }),
            )?;
        } else {
            append_msg(
                c,
                &run.id,
                "tool",
                Some(&format!(
                    "ERROR: not executed by ImOrb: {}",
                    excerpt(text, 500)
                )),
                None,
                Some(id),
            )?;
            emit(
                c,
                &run.id,
                &run.root_goal_id,
                "engine_tool_not_brokered",
                json!({ "call_id": id, "name": name, "engine_said": excerpt(text, 500) }),
            )?;
        }
    }
    Ok(None)
}

fn messages(
    ctx: &Ctx,
    run_id: &str,
    headers: &HashMap<String, String>,
    mut body: Value,
) -> Result<(u16, Value)> {
    let conn = hconn(&ctx.home)?;
    let run = load(&conn, run_id)?;
    if run.engine != "claude-code" {
        return Ok(api_error(
            403,
            "permission_error",
            "this run does not use an engine",
        ));
    }
    if run.state != "Running" {
        return Ok(api_error(
            409,
            "invalid_request_error",
            &format!("run is {}", run.state),
        ));
    }
    let main = match check_request(&body) {
        Ok(m) => m,
        Err(why) => {
            emit(
                &conn,
                run_id,
                &run.root_goal_id,
                "engine_request_refused",
                json!({ "reason": why }),
            )?;
            return Ok(api_error(
                400,
                "invalid_request_error",
                &format!("refused by the ImOrb gateway: {why}"),
            ));
        }
    };
    if let Some(why) = budget_block(&run) {
        set_state(
            &conn,
            ctx.epoch,
            &run,
            "Failed",
            Some(&format!("budget exceeded: {why}")),
        )?;
        return Ok(api_error(
            400,
            "invalid_request_error",
            &format!("budget exceeded: {why}"),
        ));
    }
    let Some((p_in, p_out)) = engine_pricing() else {
        let why = "no model prices configured for the engine gateway (ORBD_PRICE_IN_PER_MTOK / ORBD_PRICE_OUT_PER_MTOK); refusing: the spend ceiling cannot be enforced";
        set_state(&conn, ctx.epoch, &run, "Failed", Some(why))?;
        return Ok(api_error(400, "invalid_request_error", why));
    };
    {
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        check_lease(&tx, ctx.epoch)?;
        let bad = ingest_tool_results(&tx, &run, &body)?;
        tx.commit()?;
        if let Some(why) = bad {
            set_state(
                &conn,
                ctx.epoch,
                &run,
                "Failed",
                Some(&format!("fail closed: {why}")),
            )?;
            return Ok(api_error(403, "permission_error", &why));
        }
    }
    // The gateway is the client of record: model, size and streaming are ours.
    let used = run.prompt_tokens + run.completion_tokens;
    let remaining = run.max_usd - run.cost_usd - run.lost_cost_upper_usd;
    body["model"] = json!(run.model);
    body["stream"] = json!(false);
    if let Some(o) = body.as_object_mut() {
        o.remove("metadata");
    }
    let prompt_upper = body.to_string().len() as f64 * p_in;
    let afford = if p_out > 0.0 {
        ((remaining - prompt_upper) / p_out).floor()
    } else {
        f64::MAX
    };
    if prompt_upper > remaining || afford < 1.0 {
        let why = format!(
            "the next model call could exceed the spend ceiling (${remaining:.6} left, prompt alone up to ${prompt_upper:.6})"
        );
        set_state(
            &conn,
            ctx.epoch,
            &run,
            "Failed",
            Some(&format!("budget exceeded: {why}")),
        )?;
        return Ok(api_error(400, "invalid_request_error", &why));
    }
    let max_out = body["max_tokens"]
        .as_i64()
        .unwrap_or(4096)
        .min(run.max_tokens - used)
        .min(afford.min(i64::MAX as f64) as i64)
        .max(1);
    body["max_tokens"] = json!(max_out);
    if body["thinking"]["budget_tokens"]
        .as_i64()
        .is_some_and(|b| b >= max_out)
    {
        body.as_object_mut().unwrap().remove("thinking");
    }
    let reserved = prompt_upper + max_out as f64 * p_out;
    let body_s = body.to_string();
    let seq: i64;
    {
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        check_lease(&tx, ctx.epoch)?;
        // Claude Code may make calls in parallel: allocate seq inside the INSERT.
        seq = tx.query_row(
            "INSERT INTO engine_calls (run_id, seq, state, main_turn, request_sha256, reserved_usd, started_at)
             SELECT ?1, coalesce(max(seq), 0) + 1, 'Sent', ?2, ?3, ?4, ?5 FROM engine_calls WHERE run_id = ?1 RETURNING seq",
            params![run_id, main as i64, sha256_hex(body_s.as_bytes()), reserved, now_ms()],
            |r| r.get(0),
        )?;
        emit(
            &tx,
            run_id,
            &run.root_goal_id,
            "model_request",
            json!({
                "engine": "claude-code", "call": seq, "main_turn": main, "turn": if main { Some(assistant_turns(&tx, run_id)?) } else { None },
                "messages": body["messages"].as_array().map(|a| a.len()), "max_tokens": max_out, "reserved_usd": reserved,
                "request_sha256": sha256_hex(body_s.as_bytes()),
            }),
        )?;
        tx.commit()?;
    }
    crash::point("engine.model.before_upstream");
    let started = now_ms();
    let res = upstream(&ctx.home, &body, headers);
    crash::point("engine.model.after_upstream");
    let fail = |status: Option<u16>, err: &str| -> Result<()> {
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        check_lease(&tx, ctx.epoch)?;
        tx.execute(
            "UPDATE engine_calls SET state = 'Failed', upstream_status = ?1, error = ?2, finished_at = ?3 WHERE run_id = ?4 AND seq = ?5",
            params![status, err, now_ms(), run_id, seq],
        )?;
        emit(
            &tx,
            run_id,
            &run.root_goal_id,
            "model_error",
            json!({ "engine": "claude-code", "call": seq, "status": status, "error": excerpt(err, 500) }),
        )?;
        tx.commit()?;
        let streak: i64 = conn.query_row(
            "SELECT count(*) FROM engine_calls WHERE run_id = ?1 AND state = 'Failed' AND seq > coalesce((SELECT max(seq) FROM engine_calls WHERE run_id = ?1 AND state = 'Completed'), 0)",
            [run_id], |r| r.get(0),
        )?;
        if streak >= 5 {
            set_state(
                &conn,
                ctx.epoch,
                &load(&conn, run_id)?,
                "Failed",
                Some("model upstream failed 5 times in a row"),
            )?;
        }
        Ok(())
    };
    let (status, text) = match res {
        Ok(x) => x,
        Err(e) => {
            fail(None, &format!("{e:#}"))?;
            return Ok(api_error(502, "api_error", &format!("{e:#}")));
        }
    };
    if status != 200 {
        fail(Some(status), &excerpt(&text, 1000))?;
        // Upstream auth problems concern the host credential, not the engine.
        let st = if status == 401 || status == 403 {
            502
        } else {
            status
        };
        let v = serde_json::from_str(&text)
            .unwrap_or_else(|_| api_error(st, "api_error", &excerpt(&text, 300)).1);
        return Ok((st, v));
    }
    let resp: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => {
            fail(Some(status), "upstream response is not JSON")?;
            return Ok(api_error(502, "api_error", "upstream response is not JSON"));
        }
    };
    let (pt, ct, cost) = usage_cost(&resp["usage"], p_in, p_out);
    let resp_s = resp.to_string();
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
    check_lease(&tx, ctx.epoch)?;
    tx.execute(
        "UPDATE engine_calls SET state = 'Completed', upstream_status = 200, response = ?1, prompt_tokens = ?2, completion_tokens = ?3,
           cost_usd = ?4, finished_at = ?5 WHERE run_id = ?6 AND seq = ?7",
        params![resp_s, pt, ct, cost, now_ms(), run_id, seq],
    )?;
    tx.execute(
        "UPDATE agent_runs SET turns = turns + ?1, prompt_tokens = prompt_tokens + ?2, completion_tokens = completion_tokens + ?3,
           cost_usd = cost_usd + ?4, updated_at = ?5 WHERE id = ?6",
        params![main as i64, pt, ct, cost, now_ms(), run_id],
    )?;
    let (content, tool_calls) = to_journal_message(&resp);
    let mut turn = None;
    if main {
        turn = Some(assistant_turns(&tx, run_id)?);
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
            "engine": "claude-code", "call": seq, "main_turn": main, "turn": turn,
            "content": content.as_deref().map(|c| excerpt(c, 2000)), "tool_calls": calls,
            "usage": { "prompt_tokens": pt, "completion_tokens": ct, "cost_usd": cost },
            "latency_ms": now_ms() - started, "response_sha256": sha256_hex(resp_s.as_bytes()),
        }),
    )?;
    tx.commit()?;
    Ok((200, resp))
}

// ---------------------------------------------------------------------------
// HTTP (loopback only)

struct Req {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_http(s: &mut TcpStream) -> Result<Req> {
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16384];
    let head_end = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            bail!("eof");
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > 64 * 1024 {
            bail!("header too large");
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut it = first.split_whitespace();
    let method = it.next().unwrap_or("").to_string();
    let path = it.next().unwrap_or("/").to_string();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > 64 * 1024 * 1024 {
        bail!("body too large");
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Req {
        method,
        path,
        headers,
        body,
    })
}

fn write_http(s: &mut TcpStream, status: u16, ctype: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let _ = s.write_all(format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
    let _ = s.write_all(body);
}

fn handle(ctx: Arc<Ctx>, mut s: TcpStream) {
    let Ok(req) = read_http(&mut s) else { return };
    let send = |s: &mut TcpStream, (st, v): (u16, Value)| {
        write_http(s, st, "application/json", v.to_string().as_bytes())
    };
    let path = req.path.split('?').next().unwrap_or("");
    if req.method != "POST" || !path.starts_with("/v1/messages") {
        return send(&mut s, api_error(404, "not_found_error", "not found"));
    }
    let token = match presented_token(&req.headers) {
        Ok(t) => t,
        Err(why) => return send(&mut s, api_error(401, "authentication_error", &why)),
    };
    let run = match hconn(&ctx.home).and_then(|c| run_for_token(&c, &token)) {
        Ok(Some(r)) => r,
        Ok(None) => {
            return send(
                &mut s,
                api_error(
                    401,
                    "authentication_error",
                    "unknown or revoked engine token",
                ),
            );
        }
        Err(e) => return send(&mut s, api_error(503, "api_error", &format!("{e:#}"))),
    };
    let body: Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(_) => {
            return send(
                &mut s,
                api_error(400, "invalid_request_error", "body is not JSON"),
            );
        }
    };
    if path == "/v1/messages/count_tokens" {
        // Local estimate (tokens <= bytes / 3 for typical text); never billed.
        return send(
            &mut s,
            (200, json!({ "input_tokens": body.to_string().len() / 3 })),
        );
    }
    if path != "/v1/messages" {
        return send(&mut s, api_error(404, "not_found_error", "not found"));
    }
    let stream = body["stream"].as_bool().unwrap_or(false);
    match messages(&ctx, &run, &req.headers, body) {
        Ok((200, v)) if stream => {
            write_http(&mut s, 200, "text/event-stream", to_sse(&v).as_bytes())
        }
        Ok(r) => send(&mut s, r),
        Err(e) => {
            if e.downcast_ref::<tasks::FencedError>().is_some() {
                eprintln!("agentd: fenced ({e}); exiting");
                std::process::exit(3);
            }
            send(&mut s, api_error(500, "api_error", &format!("{e:#}")))
        }
    }
}

/// Start the engine gateway on loopback; the port is published for drivers.
pub fn serve(ctx: Arc<Ctx>) -> Result<u16> {
    let bind = std::env::var("ORBD_ENGINE_GATEWAY_BIND").unwrap_or_else(|_| "127.0.0.1:0".into());
    let listener =
        TcpListener::bind(&bind).with_context(|| format!("bind engine gateway {bind}"))?;
    let addr = listener.local_addr()?;
    if !addr.ip().is_loopback() {
        bail!("the engine gateway must bind loopback (got {addr})");
    }
    atomic_write(&port_file(&ctx.home), addr.port().to_string().as_bytes())?;
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(s) = s else { continue };
            let c = ctx.clone();
            std::thread::spawn(move || handle(c, s));
        }
    });
    Ok(addr.port())
}

// ---------------------------------------------------------------------------
// Driver / broker endpoints (agentd Unix socket)

static BIND: Mutex<()> = Mutex::new(());

/// Bind a broker tool request to a tool call the gateway recorded from the
/// model. Unattested calls are refused and never executed.
pub(super) fn h_bind(ctx: &Ctx, b: &Value) -> Result<Value> {
    let run_id = b["run"].as_str().context("run")?;
    let name = b["name"].as_str().context("name")?;
    let args = b.get("arguments").cloned().unwrap_or(json!({}));
    let _g = BIND.lock().unwrap();
    let conn = hconn(&ctx.home)?;
    let run = load(&conn, run_id)?;
    if run.engine != "claude-code" {
        bail!("run {run_id} does not use an engine");
    }
    let last: Option<String> = conn
        .query_row("SELECT tool_calls FROM agent_messages WHERE run_id = ?1 AND role = 'assistant' ORDER BY seq DESC LIMIT 1", [run_id], |r| r.get(0))
        .optional()?
        .flatten();
    let calls: Vec<Value> = last
        .map(|t| serde_json::from_str(&t))
        .transpose()?
        .unwrap_or_default();
    let matching: Vec<String> = calls
        .iter()
        .filter(|c| {
            c["function"]["name"] == name
                && serde_json::from_str::<Value>(c["function"]["arguments"].as_str().unwrap_or(""))
                    .ok()
                    .as_ref()
                    == Some(&args)
        })
        .filter_map(|c| c["id"].as_str().map(str::to_string))
        .collect();
    let bound = |id: &str| -> Result<bool> {
        Ok(conn.query_row(
            "SELECT count(*) FROM engine_bindings WHERE run_id = ?1 AND call_id = ?2",
            params![run_id, id],
            |r| r.get::<_, i64>(0),
        )? > 0)
    };
    let mut chosen = None;
    for id in &matching {
        if !bound(id)? {
            chosen = Some(id.clone());
            break;
        }
    }
    let Some(id) = chosen.or_else(|| matching.first().cloned()) else {
        emit(
            &conn,
            run_id,
            &run.root_goal_id,
            "engine_tool_unattested",
            json!({
                "name": name, "arguments": excerpt(&args.to_string(), 500),
                "note": "refused: no matching tool call in the model response recorded by the gateway",
            }),
        )?;
        return Ok(
            json!({ "refused": "this tool call does not match any tool call the model made (as recorded by the ImOrb gateway); it was not executed" }),
        );
    };
    conn.execute(
        "INSERT OR IGNORE INTO engine_bindings (run_id, call_id, bound_at) VALUES (?1, ?2, ?3)",
        params![run_id, id, now_ms()],
    )?;
    Ok(json!({ "call_id": id }))
}

pub(super) fn h_session(ctx: &Ctx, b: &Value) -> Result<Value> {
    let run_id = b["run"].as_str().context("run")?;
    let session = b["session"].as_str().context("session")?;
    if !session.chars().all(|c| c.is_ascii_hexdigit() || c == '-') || session.len() != 36 {
        bail!("session must be a UUID");
    }
    let conn = hconn(&ctx.home)?;
    let run = load(&conn, run_id)?;
    if let Some(s) = &run.engine_session {
        return Ok(json!({ "session": s }));
    }
    conn.execute(
        "UPDATE agent_runs SET engine_session = ?1 WHERE id = ?2 AND engine_session IS NULL",
        params![session, run_id],
    )?;
    emit(
        &conn,
        run_id,
        &run.root_goal_id,
        "engine_session",
        json!({ "engine": "claude-code", "session": session }),
    )?;
    Ok(json!({ "session": session }))
}

/// Compact record of the engine's own event stream (stream-json). The
/// gateway's journal stays authoritative for model calls and costs.
pub(super) fn h_event(ctx: &Ctx, b: &Value) -> Result<Value> {
    let run_id = b["run"].as_str().context("run")?;
    let e = &b["event"];
    let conn = hconn(&ctx.home)?;
    let run = load(&conn, run_id)?;
    let ty = e["type"].as_str().unwrap_or("?");
    let mut d = json!({ "engine": "claude-code", "type": ty, "subtype": e["subtype"], "session": e["session_id"] });
    match ty {
        "system" => {
            d["tools"] = e["tools"].clone();
            d["mcp_servers"] = e["mcp_servers"].clone();
            d["model"] = e["model"].clone();
            d["permission_mode"] = e["permissionMode"].clone();
        }
        "result" => {
            for k in ["is_error", "num_turns", "duration_ms", "permission_denials"] {
                d[k] = e[k].clone();
            }
            d["result"] = json!(excerpt(e["result"].as_str().unwrap_or(""), 2000));
            d["engine_reported_cost_usd"] = e["total_cost_usd"].clone();
        }
        "driver" => {
            d["message"] = json!(excerpt(e["message"].as_str().unwrap_or(""), 2000));
        }
        _ => return Ok(json!({ "ok": true })),
    }
    emit(&conn, run_id, &run.root_goal_id, "engine_event", d)?;
    Ok(json!({ "ok": true }))
}

pub(super) fn h_fail(ctx: &Ctx, b: &Value) -> Result<Value> {
    let run_id = b["run"].as_str().context("run")?;
    let reason = b["reason"].as_str().unwrap_or("engine failed");
    let conn = hconn(&ctx.home)?;
    let run = load(&conn, run_id)?;
    if run.state == "Running" {
        set_state(
            &conn,
            ctx.epoch,
            &run,
            "Failed",
            Some(&format!("engine: {}", excerpt(reason, 500))),
        )?;
    }
    Ok(json!({ "ok": true }))
}

/// Calls of the latest model turn the broker started but whose result the
/// engine may not have seen (it was restarted). The driver settles them
/// before resuming the engine, so nothing is executed twice.
pub(super) fn inflight(conn: &Connection, run_id: &str) -> Result<Vec<String>> {
    let last: Option<String> = conn
        .query_row("SELECT tool_calls FROM agent_messages WHERE run_id = ?1 AND role = 'assistant' ORDER BY seq DESC LIMIT 1", [run_id], |r| r.get(0))
        .optional()?
        .flatten();
    let calls: Vec<Value> = last
        .map(|t| serde_json::from_str(&t))
        .transpose()?
        .unwrap_or_default();
    let mut out = vec![];
    for c in calls {
        let id = c["id"].as_str().unwrap_or("");
        let bound: i64 = conn.query_row(
            "SELECT count(*) FROM engine_bindings WHERE run_id = ?1 AND call_id = ?2",
            params![run_id, id],
            |r| r.get(0),
        )?;
        if bound > 0 {
            out.push(id.to_string());
        }
    }
    Ok(out)
}

/// Spawn the engine driver for a run (instead of the first-party loop).
// Kept from the imported runtime; nothing in the combined workspace calls it yet.
#[allow(dead_code)]
pub(super) fn driver_command(home: &Path, conn: &Connection, run: &str) -> Result<Command> {
    let port: u16 = std::fs::read_to_string(port_file(home))
        .context("engine gateway is not running")?
        .trim()
        .parse()?;
    let token = mint_token(conn, run)?;
    let dir = engine_dir(home, run);
    std::fs::create_dir_all(dir.join("home"))?;
    std::fs::create_dir_all(dir.join("work"))?;
    let mut cmd = Command::new("bun");
    cmd.arg(home.join("runtime").join("engine-driver.ts"))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", run_dir(home, run))
        .env("ORBD_AGENTD_SOCK", home.join("agentd.sock"))
        .env("ORBD_RUN", run)
        .env("ORBD_RUNTIME", home.join("runtime"))
        .env("ORBD_ENGINE_DIR", &dir)
        .env("ORBD_ENGINE_GATEWAY", format!("http://127.0.0.1:{port}"))
        .env("ORBD_ENGINE_TOKEN", token)
        .env(
            "ORBD_CLAUDE_BIN",
            std::env::var("ORBD_CLAUDE_BIN").unwrap_or_else(|_| "claude".into()),
        );
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_refuses_non_broker_tools_and_oauth() {
        let ok = json!({ "tools": [{ "name": "mcp__imorb__read_file", "input_schema": {} }] });
        assert_eq!(check_request(&ok), Ok(true));
        assert_eq!(check_request(&json!({ "messages": [] })), Ok(false));
        for bad in [
            json!({ "tools": [{ "name": "Bash", "input_schema": {} }] }),
            json!({ "tools": [{ "name": "mcp__imorb__read_file" }, { "name": "mcp__other__x" }] }),
            json!({ "tools": [{ "type": "web_search_20250305", "name": "web_search" }] }),
            json!({ "tools": [{ "name": "mcp__imorb__x" }], "mcp_servers": [{ "url": "https://x" }] }),
        ] {
            assert!(check_request(&bad).is_err(), "{bad}");
        }
        let h = |k: &str, v: &str| HashMap::from([(k.to_string(), v.to_string())]);
        assert!(presented_token(&h("authorization", "Bearer sk-ant-oat01-abc")).is_err());
        assert!(presented_token(&h("x-api-key", "sk-ant-oat01-abc")).is_err());
        assert!(presented_token(&h("authorization", "Bearer something-else")).is_err());
        assert!(presented_token(&HashMap::new()).is_err());
        assert_eq!(
            presented_token(&h("x-api-key", "orbd-engine-abc")).unwrap(),
            "orbd-engine-abc"
        );
    }

    #[test]
    fn tokens_rotate_and_revoke() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE engine_tokens (run_id TEXT PRIMARY KEY, token_sha256 TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL);").unwrap();
        let t1 = mint_token(&conn, "run-a").unwrap();
        assert_eq!(run_for_token(&conn, &t1).unwrap().as_deref(), Some("run-a"));
        let t2 = mint_token(&conn, "run-a").unwrap();
        assert_eq!(
            run_for_token(&conn, &t1).unwrap(),
            None,
            "a restarted driver's old token must stop working"
        );
        assert_eq!(run_for_token(&conn, &t2).unwrap().as_deref(), Some("run-a"));
        assert_eq!(run_for_token(&conn, "sk-ant-api03-whatever").unwrap(), None);
        revoke_token(&conn, "run-a").unwrap();
        assert_eq!(run_for_token(&conn, &t2).unwrap(), None);
    }

    #[test]
    fn journal_and_sse_preserve_tool_calls() {
        let resp = json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "m", "stop_reason": "tool_use", "stop_sequence": null,
            "usage": { "input_tokens": 100, "cache_read_input_tokens": 1000, "output_tokens": 7 },
            "content": [{ "type": "text", "text": "Let me look." },
                        { "type": "tool_use", "id": "toolu_1", "name": "mcp__imorb__read_file", "input": { "path": "a.ts" } },
                        { "type": "tool_use", "id": "toolu_2", "name": "Bash", "input": { "command": "ls" } }] });
        let (text, calls) = to_journal_message(&resp);
        assert_eq!(text.as_deref(), Some("Let me look."));
        let calls = calls.unwrap();
        assert_eq!(calls[0]["function"]["name"], "read_file");
        assert_eq!(
            calls[1]["function"]["name"], "engine:Bash",
            "non-broker tools are marked, never mapped onto ImOrb tools"
        );
        assert_eq!(
            serde_json::from_str::<Value>(calls[0]["function"]["arguments"].as_str().unwrap())
                .unwrap(),
            json!({ "path": "a.ts" })
        );
        let sse = to_sse(&resp);
        assert!(sse.starts_with("event: message_start\n"));
        assert!(
            sse.contains(r#""partial_json":"{\"path\":\"a.ts\"}""#),
            "{sse}"
        );
        assert!(sse.trim_end().ends_with(r#"data: {"type":"message_stop"}"#));
        let (pt, ct, cost) = usage_cost(&resp["usage"], 3e-6, 15e-6);
        assert_eq!((pt, ct), (1100, 7));
        assert!((cost - (100.0 * 3e-6 + 1000.0 * 3e-6 * 0.1 + 7.0 * 15e-6)).abs() < 1e-12);
    }
}
