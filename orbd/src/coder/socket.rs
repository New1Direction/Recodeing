//! HTTP over a Unix socket (loop <-> supervisor).

use super::journal::assistant_turns;
use super::model::h_model;
use super::operator::deliver_steering;
use super::tools::h_tool;
use super::verify::h_finish;
use super::{Ctx, engine, hconn, history, load};
use crate::tasks;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

fn read_request(s: &mut UnixStream) -> Result<(String, Value)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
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
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok((
        path,
        if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body)?
        },
    ))
}

fn respond(s: &mut UnixStream, code: u16, v: &Value) {
    let body = v.to_string();
    let _ = s.write_all(format!("HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
}

pub(super) fn h_state(ctx: &Ctx, b: &Value) -> Result<Value> {
    let conn = hconn(&ctx.home)?;
    let id = b["run"].as_str().context("run")?;
    deliver_steering(&conn, id)?;
    let run = load(&conn, id)?;
    Ok(json!({
        "state": run.state, "reason": run.state_reason, "model": run.model, "root_goal_id": run.root_goal_id,
        "turn": assistant_turns(&conn, id)?, "messages": history(&conn, id)?,
        "usage": { "turns": run.turns, "tool_calls": run.tool_calls, "tokens": run.prompt_tokens + run.completion_tokens, "cost_usd": run.cost_usd },
        "limits": { "max_turns": run.max_turns, "max_tool_calls": run.max_tool_calls, "max_tokens": run.max_tokens, "max_usd": run.max_usd, "deadline_at": run.deadline_at },
        "engine": run.engine, "engine_session": run.engine_session,
        "inflight": if run.engine == "orbd" { vec![] } else { engine::inflight(&conn, id)? },
    }))
}

pub(super) fn handle(ctx: Arc<Ctx>, mut s: UnixStream) {
    let res = read_request(&mut s).and_then(|(path, body)| match path.as_str() {
        "/v1/state" => h_state(&ctx, &body),
        "/v1/model" => h_model(&ctx, &body),
        "/v1/tool" => h_tool(&ctx, &body),
        "/v1/finish" => h_finish(&ctx, &body),
        "/v1/engine/bind" => engine::h_bind(&ctx, &body),
        "/v1/engine/session" => engine::h_session(&ctx, &body),
        "/v1/engine/event" => engine::h_event(&ctx, &body),
        "/v1/engine/fail" => engine::h_fail(&ctx, &body),
        other => Err(anyhow!("no route {other}")),
    });
    match res {
        Ok(v) => respond(&mut s, 200, &v),
        Err(e) => {
            if e.downcast_ref::<tasks::FencedError>().is_some() {
                eprintln!("agentd: fenced ({e}); exiting");
                std::process::exit(3);
            }
            respond(&mut s, 500, &json!({ "error": format!("{e:#}") }));
        }
    }
}
