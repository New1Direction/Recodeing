//! Tool execution: the journal row of a call and its steps, from the first to its result.

use super::journal::assistant_turns;
use super::lease::check_lease;
use super::state::set_state;
use super::{
    Ctx, Effect, LONG_POLL_MS, PROJECT_ROOT, Run, classify, effects, emit, excerpt, hconn, load,
    parse_effect,
};
use crate::host::{Host, OrbRec};
use crate::util::now_ms;
use crate::{crash, tasks};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::time::Duration;

mod approval;
mod delegate;
mod host_tools;
mod outcome;
mod sandbox;

#[derive(Debug, Clone)]
pub(super) struct ToolRow {
    pub(super) call_id: String,
    name: String,
    args: String,
    class: String,
    pub(super) state: String,
    attempt: i64,
    orb_task_id: Option<i64>,
    result: Option<String>,
    is_error: Option<i64>,
    runner_job_id: Option<String>,
    mirrored_seq: i64,
}

pub(super) fn tool_row(conn: &Connection, run: &str, call: &str) -> Result<Option<ToolRow>> {
    Ok(conn
        .query_row(
            "SELECT call_id, name, args, class, state, attempt, orb_task_id, result, is_error, runner_job_id, mirrored_seq
             FROM agent_tool_calls WHERE run_id = ?1 AND call_id = ?2",
            params![run, call],
            |r| {
                Ok(ToolRow {
                    call_id: r.get(0)?,
                    name: r.get(1)?,
                    args: r.get(2)?,
                    class: r.get(3)?,
                    state: r.get(4)?,
                    attempt: r.get(5)?,
                    orb_task_id: r.get(6)?,
                    result: r.get(7)?,
                    is_error: r.get(8)?,
                    runner_job_id: r.get(9)?,
                    mirrored_seq: r.get(10)?,
                })
            },
        )
        .optional()?)
}

/// The call must be one the model actually made, in the latest assistant turn.
fn find_call(conn: &Connection, run: &str, call_id: &str) -> Result<(i64, Value)> {
    let (seq, tcs): (i64, Option<String>) = conn.query_row(
        "SELECT seq, tool_calls FROM agent_messages WHERE run_id = ?1 AND role = 'assistant' ORDER BY seq DESC LIMIT 1",
        [run],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let calls: Vec<Value> = tcs
        .map(|t| serde_json::from_str(&t))
        .transpose()?
        .unwrap_or_default();
    let call = calls
        .into_iter()
        .find(|c| c["id"] == call_id)
        .with_context(|| format!("{call_id} is not a tool call of the latest model turn"))?;
    let turn = assistant_turns(conn, run)? - 1;
    let _ = seq;
    Ok((turn, call))
}

pub(super) enum Step {
    Done(Value),
    Pending,
    Stop(String),
}

pub(super) struct ToolCtx<'a> {
    pub(super) ctx: &'a Ctx,
    pub(super) conn: &'a Connection,
    pub(super) run: &'a Run,
}

impl ToolCtx<'_> {
    fn host(&self) -> Result<Host> {
        Host::open(&self.ctx.home)
    }

    pub(super) fn orb(&self) -> Result<(Host, OrbRec, Connection)> {
        let h = self.host()?;
        let mut rec = h.must(&self.run.orb)?;
        if rec.state != "Running" {
            h.start(&rec.name)?;
            rec = h.must(&self.run.orb)?;
        }
        crate::host::ensure_orb_isolation(&rec)?;
        let oc = h.orb_db(&rec)?;
        Ok((h, rec, oc))
    }

    fn orb_readonly(&self) -> Result<(Host, OrbRec, Connection)> {
        let h = self.host()?;
        let rec = h.must(&self.run.orb)?;
        let oc = h.orb_db(&rec)?;
        Ok((h, rec, oc))
    }

    pub(super) fn tx<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(
            self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        check_lease(&tx, self.ctx.epoch)?;
        let v = f(&tx)?;
        tx.commit()?;
        Ok(v)
    }

    pub(super) fn emit(&self, c: &Connection, ty: &str, data: Value) -> Result<()> {
        emit(c, &self.run.id, &self.run.root_goal_id, ty, data)?;
        Ok(())
    }

    fn payload(&self, row: &ToolRow) -> Value {
        json!({ "agent_tool": {
            "op": "tool", "name": row.name, "args": serde_json::from_str::<Value>(&row.args).unwrap_or(json!({})),
            "root": PROJECT_ROOT, "timeout_secs": self.run.tool_timeout_secs,
            "run": self.run.id, "root_goal_id": self.run.root_goal_id, "call_id": row.call_id,
        }})
    }

    /// Submit (idempotently) and return the orb task id.
    pub(super) fn submit(
        &self,
        oc: &Connection,
        key: &str,
        payload: &Value,
        timeout_ms: i64,
    ) -> Result<i64> {
        tasks::submit_keyed(oc, key, &payload.to_string(), timeout_ms)
    }

    fn start(&self, row: &ToolRow) -> Result<Step> {
        let args: Value = serde_json::from_str(&row.args).unwrap_or(json!({}));
        match row.class.as_str() {
            "host" => {
                let out = self.host_tool(&row.name, &args);
                match out {
                    Ok(v) => self.complete(
                        row,
                        &json!({ "is_error": false, "output": serde_json::to_string_pretty(&v)? }),
                        None,
                    ),
                    Err(e) => self.complete(
                        row,
                        &json!({ "is_error": true, "output": format!("{e:#}") }),
                        None,
                    ),
                }
            }
            "delegate" => self.delegate(row, &args),
            "privileged" => {
                let cmd = args["command"].as_str().unwrap_or("");
                match parse_effect(cmd) {
                    Some(Ok(Effect::GitPush { dst, .. })) => {
                        if self.run.push_remote.is_none() {
                            return self.complete(row, &json!({ "is_error": true, "output": "pushes are not enabled for this run" }), None);
                        }
                        if !dst.starts_with(&self.run.push_prefix) {
                            return self.complete(row, &json!({ "is_error": true, "output": format!("push denied by policy: branch must start with {}", self.run.push_prefix) }), None);
                        }
                        self.tx(|c| {
                            c.execute("UPDATE agent_tool_calls SET state = 'Probing' WHERE run_id = ?1 AND call_id = ?2", params![self.run.id, row.call_id])?;
                            Ok(())
                        })?;
                        Ok(Step::Pending)
                    }
                    Some(Ok(Effect::Connector { kind, params: p })) => {
                        if effects::connector(&self.ctx.home, &kind)?.is_none() {
                            return self.complete(row, &json!({ "is_error": true, "output": format!("no connector is configured for effect {kind:?}") }), None);
                        }
                        self.request_approval(
                            row,
                            &kind,
                            &format!("{kind} {}", excerpt(&p.to_string(), 200)),
                            json!({ "kind": kind, "params": p }),
                        )
                    }
                    _ => self.complete(
                        row,
                        &json!({ "is_error": true, "output": "unparseable effect" }),
                        None,
                    ),
                }
            }
            "destructive" if self.run.permissions != "autonomous" => {
                let cmd = args["command"].as_str().unwrap_or("").to_string();
                self.request_approval(
                    row,
                    "destructive_command",
                    &format!("run destructive command in sandbox: {}", excerpt(&cmd, 200)),
                    json!({ "command": cmd }),
                )
            }
            _ => self.dispatch(row),
        }
    }

    fn advance(&self, call_id: &str, client_problem: Option<&str>) -> Result<Step> {
        let row = match tool_row(self.conn, &self.run.id, call_id)? {
            Some(r) => r,
            None => {
                if self.run.state != "Running" {
                    return Ok(Step::Stop(self.run.state.clone()));
                }
                let (turn, call) = find_call(self.conn, &self.run.id, call_id)?;
                if self.run.tool_calls >= self.run.max_tool_calls {
                    let why = format!(
                        "budget exceeded: max tool calls ({}) reached",
                        self.run.max_tool_calls
                    );
                    set_state(self.conn, self.ctx.epoch, self.run, "Failed", Some(&why))?;
                    return Ok(Step::Stop("Failed".into()));
                }
                let name = call["function"]["name"].as_str().unwrap_or("").to_string();
                let args = call["function"]["arguments"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                let (class, problem) = classify(self.run, &name, &args, client_problem);
                self.tx(|c| {
                    c.execute(
                        "INSERT INTO agent_tool_calls (run_id, call_id, turn, name, args, class, state, started_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'Intent', ?7)",
                        params![self.run.id, call_id, turn, name, args, class, now_ms()],
                    )?;
                    c.execute("UPDATE agent_runs SET tool_calls = tool_calls + 1, updated_at = ?1 WHERE id = ?2", params![now_ms(), self.run.id])?;
                    let args_v: Value = serde_json::from_str(&args).unwrap_or(json!(excerpt(&args, 500)));
                    self.emit(c, "tool_call", json!({ "call_id": call_id, "turn": turn, "name": name, "args": args_v, "class": class }))
                })?;
                crash::point("agent.tool.after_intent");
                let row = tool_row(self.conn, &self.run.id, call_id)?.unwrap();
                if let Some(p) = problem {
                    return self.complete(&row, &json!({ "is_error": true, "output": p }), None);
                }
                row
            }
        };
        match row.state.as_str() {
            "Completed" => {
                let v: Value = serde_json::from_str(row.result.as_deref().unwrap_or("{}"))?;
                Ok(Step::Done(
                    json!({ "is_error": row.is_error.unwrap_or(1) != 0, "output": v["output"], "recorded": true }),
                ))
            }
            "Ambiguous" => Ok(Step::Stop("Paused".into())),
            "Intent" => self.start(&row),
            "Probing" => self.poll_probe(&row),
            "AwaitingApproval" => self.poll_approval(&row),
            "Dispatched" => self.poll_dispatched(&row),
            "Delegated" => self.poll_delegated(&row),
            other => bail!("unknown tool state {other}"),
        }
    }
}

pub(super) fn h_tool(ctx: &Ctx, b: &Value) -> Result<Value> {
    let run_id = b["run"].as_str().context("run")?;
    let call_id = b["call_id"].as_str().context("call_id")?;
    let client_problem = b["client_validation"].as_str();
    let until = now_ms() + LONG_POLL_MS;
    let conn = hconn(&ctx.home)?;
    loop {
        let run = load(&conn, run_id)?;
        let tc = ToolCtx {
            ctx,
            conn: &conn,
            run: &run,
        };
        match tc.advance(call_id, client_problem)? {
            Step::Done(v) => return Ok(v),
            Step::Stop(s) => return Ok(json!({ "stop": s })),
            Step::Pending if now_ms() > until => return Ok(json!({ "pending": true })),
            Step::Pending => std::thread::sleep(Duration::from_millis(150)),
        }
    }
}
