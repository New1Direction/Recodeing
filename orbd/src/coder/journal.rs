//! The events and messages of a run: added, read back, and shown as one line.

use super::excerpt;
use crate::util::now_ms;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

/// Append an event. The next sequence number is taken inside the INSERT
/// itself, so concurrent writers on different connections (the CLI creating a
/// run, agentd, the gateway) can never pick the same seq.
pub fn emit(conn: &Connection, run: &str, root: &str, ty: &str, data: Value) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO agent_events (run_id, seq, root_goal_id, at, type, data)
         SELECT ?1, coalesce(max(seq), 0) + 1, ?2, ?3, ?4, ?5 FROM agent_events WHERE run_id = ?1
         RETURNING seq",
        params![run, root, now_ms(), ty, data.to_string()],
        |r| r.get(0),
    )?)
}

pub(super) fn append_msg(
    conn: &Connection,
    run: &str,
    role: &str,
    content: Option<&str>,
    tool_calls: Option<&Value>,
    tool_call_id: Option<&str>,
) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO agent_messages (run_id, seq, role, content, tool_calls, tool_call_id, created_at)
         SELECT ?1, coalesce(max(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6 FROM agent_messages WHERE run_id = ?1
         RETURNING seq",
        params![run, role, content, tool_calls.map(|v| v.to_string()), tool_call_id, now_ms()],
        |r| r.get(0),
    )?)
}

/// The conversation in OpenAI chat format (the session state).
pub fn history(conn: &Connection, run: &str) -> Result<Vec<Value>> {
    let mut st = conn.prepare("SELECT role, content, tool_calls, tool_call_id FROM agent_messages WHERE run_id = ?1 ORDER BY seq")?;
    let rows = st.query_map([run], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    let mut out = vec![];
    for row in rows {
        let (role, content, tcs, tcid) = row?;
        let mut m = json!({ "role": role, "content": content });
        if let Some(t) = tcs {
            m["tool_calls"] = serde_json::from_str(&t)?;
        }
        if let Some(id) = tcid {
            m["tool_call_id"] = json!(id);
        }
        out.push(m);
    }
    Ok(out)
}

pub(super) fn assistant_turns(conn: &Connection, run: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT count(*) FROM agent_messages WHERE run_id = ?1 AND role = 'assistant'",
        [run],
        |r| r.get(0),
    )?)
}

pub fn format_event(ty: &str, d: &Value) -> String {
    let s = |v: &Value| {
        v.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| v.to_string())
    };
    match ty {
        "model_response" => {
            let calls: Vec<String> = d["tool_calls"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|c| format!("{}({})", s(&c["name"]), excerpt(&s(&c["arguments"]), 80)))
                .collect();
            format!(
                "turn {} · {} tok in/{} out · ${:.5}{}{}",
                d["turn"],
                d["usage"]["prompt_tokens"],
                d["usage"]["completion_tokens"],
                d["usage"]["cost_usd"].as_f64().unwrap_or(0.0),
                d["content"]
                    .as_str()
                    .map(|c| format!(" · \"{}\"", excerpt(c, 120)))
                    .unwrap_or_default(),
                if calls.is_empty() {
                    String::new()
                } else {
                    format!(" → {}", calls.join(", "))
                }
            )
        }
        "tool_call" => format!(
            "{} {} [{}] {}",
            s(&d["call_id"]),
            s(&d["name"]),
            s(&d["class"]),
            excerpt(&d["args"].to_string(), 160)
        ),
        "tool_result" => format!(
            "{} {} {}{}",
            s(&d["call_id"]),
            if d["is_error"] == true { "ERROR" } else { "ok" },
            excerpt(&s(&d["output"]).replace('\n', " ⏎ "), 160),
            d["orb_task_id"]
                .as_i64()
                .map(|t| format!(" (orb task {t}, fence {})", d["fence_token"]))
                .unwrap_or_default()
        ),
        "diff" => format!(
            "{} {}",
            d["path"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!(
                    "{} files",
                    d["files"].as_array().map(|a| a.len()).unwrap_or(0)
                )),
            excerpt(&s(&d["patch"]).replace('\n', " ⏎ "), 160)
        ),
        "test_result" => format!(
            "{} `{}` exit {} · {} passed · {} failed",
            s(&d["phase"]),
            s(&d["command"]),
            d["exit_code"],
            d["passed"],
            d["failed"]
        ),
        "verification" => format!(
            "#{} passed={} {}",
            d["seq"],
            d["passed"],
            d["criteria"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|c| format!(
                    "[{}] {}",
                    if c["ok"] == true { "✓" } else { "✗" },
                    s(&c["name"])
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        _ => excerpt(&d.to_string(), 200),
    }
}
