//! Irreversible effects: approved, then executed by the host exactly once.

use super::tools::{Step, ToolCtx, ToolRow};
use super::{Run, excerpt, run_dir};
use crate::approved_push::{self, Outcome};
use crate::crash;
use crate::util::now_ms;
use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn connector(home: &Path, kind: &str) -> Result<Option<(String, Option<String>)>> {
    let path = home.join("connectors.toml");
    if !path.exists() {
        return Ok(None);
    }
    let v: toml::Value = toml::from_str(&std::fs::read_to_string(&path)?)?;
    let Some(c) = v.get("connectors").and_then(|c| c.get(kind)) else {
        return Ok(None);
    };
    let cmd = c
        .get("command")
        .and_then(|x| x.as_str())
        .context("connector command")?
        .to_string();
    let status = c.get("status").and_then(|x| x.as_str()).map(str::to_string);
    Ok(Some((cmd, status)))
}

fn connector_io(cmd: &str, input: &Value, key: &str) -> Result<(bool, String)> {
    let mut child = Command::new("bash")
        .arg("-c")
        .arg(cmd)
        .env("ORBD_IDEMPOTENCY_KEY", key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // The command need not read all of it. How it ends says how it went.
    let given = input.to_string();
    let _ = child
        .stdin
        .take()
        .map(|mut to| to.write_all(given.as_bytes()));
    let o = child.wait_with_output()?;
    Ok((
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
        .trim()
        .to_string(),
    ))
}

fn reconcile(home: &Path, kind: &str, p: &Value, input: &Value, key: &str) -> Result<Outcome> {
    if kind == "git_push" {
        return approved_push::look(&run_dir(home, input["run"].as_str().context("run")?), p);
    }
    let Some((_, Some(status))) = connector(home, kind)? else {
        return Ok(Outcome::Unknown(format!(
            "connector {kind} has no status command"
        )));
    };
    let (ok, out) = connector_io(&status, input, key)?;
    Ok(match (ok, out.lines().next().unwrap_or("")) {
        (true, "done") => Outcome::Done(out),
        (true, "absent") => Outcome::Failed(out),
        _ => Outcome::Unknown(format!("status said: {out}")),
    })
}

fn perform(
    home: &Path,
    run: &Run,
    kind: &str,
    p: &Value,
    input: &Value,
    key: &str,
) -> Result<Outcome> {
    if kind == "git_push" {
        return approved_push::send(&run_dir(home, &run.id), p);
    }
    let (cmd, _) = connector(home, kind)?.context("connector disappeared")?;
    let (ok, out) = connector_io(&cmd, input, key)?;
    Ok(if ok {
        Outcome::Done(out)
    } else {
        Outcome::Failed(out)
    })
}

pub(super) fn execute(tc: &ToolCtx, row: &ToolRow, kind: &str, p: &Value) -> Result<Step> {
    let run = tc.run;
    let key = format!("{}:{}", run.id, row.call_id);
    let input = json!({ "kind": kind, "params": p.get("params").cloned().unwrap_or(p.clone()), "idempotency_key": key, "run": run.id });
    let existing: Option<(String, Option<String>)> = tc
        .conn
        .query_row(
            "SELECT state, result FROM agent_effects WHERE idempotency_key = ?1",
            [&key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match existing {
        Some((s, res)) if s == "Done" => {
            return tc.complete(
                row,
                &json!({ "is_error": false, "output": res.unwrap_or_default() }),
                None,
            );
        }
        Some((s, res)) if s == "Failed" => {
            return tc.complete(
                row,
                &json!({ "is_error": true, "output": res.unwrap_or_default() }),
                None,
            );
        }
        // We ended before the run was told to wait.
        Some((s, why)) if s == "Ambiguous" => {
            return unknown(tc, row, kind, &key, &why.unwrap_or_default());
        }
        Some((_, Some(asked))) if asked == approved_push::ASKED_AGAIN => {}
        Some(_) => {
            // Executing: we may have crashed during or after the effect.
            match Outcome::of(reconcile(&tc.ctx.home, kind, p, &input, &key)) {
                Outcome::Done(msg) => {
                    return finish(
                        tc,
                        row,
                        &key,
                        true,
                        &format!("{msg} (reconciled after interruption; not re-executed)"),
                        false,
                    );
                }
                Outcome::Failed(_) => {}
                Outcome::Unknown(why) => return unknown(tc, row, kind, &key, &why),
            }
        }
        None => {
            tc.tx(|c| {
                    c.execute(
                        "INSERT INTO agent_effects (idempotency_key, run_id, call_id, kind, params, state, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, 'Executing', ?6)",
                        params![key, run.id, row.call_id, kind, p.to_string(), now_ms()],
                    )?;
                    tc.emit(c, "effect_started", json!({ "idempotency_key": key, "kind": kind }))
                })?;
        }
    }
    crash::point("effect.before_execute");
    tc.tx(|c| {
            c.execute(
                "UPDATE agent_effects SET executions = executions + 1, result = NULL WHERE idempotency_key = ?1",
                [&key],
            )?;
            Ok(())
        })?;
    let outcome = perform(&tc.ctx.home, run, kind, p, &input, &key)
        .unwrap_or_else(|e| Outcome::Failed(format!("{e:#}")));
    crash::point("effect.after_execute");
    match outcome {
        Outcome::Done(out) => finish(tc, row, &key, true, &out, true),
        Outcome::Failed(out) => finish(tc, row, &key, false, &out, true),
        Outcome::Unknown(why) => unknown(tc, row, kind, &key, &why),
    }
}

/// A person has to say what became of it.
fn unknown(tc: &ToolCtx, row: &ToolRow, kind: &str, key: &str, why: &str) -> Result<Step> {
    let noted =
        "UPDATE agent_effects SET state = 'Ambiguous', result = ?1 WHERE idempotency_key = ?2";
    tc.tx(|c| Ok(c.execute(noted, params![why, key])?))?;
    tc.ambiguous(
        row,
        &format!("external effect {kind} may have happened: {why}"),
    )
}

fn finish(
    tc: &ToolCtx,
    row: &ToolRow,
    key: &str,
    ok: bool,
    out: &str,
    executed_now: bool,
) -> Result<Step> {
    tc.tx(|c| {
            c.execute(
                "UPDATE agent_effects SET state = ?1, result = ?2, finished_at = ?3 WHERE idempotency_key = ?4",
                params![if ok { "Done" } else { "Failed" }, out, now_ms(), key],
            )?;
            tc.emit(c, "effect_executed", json!({ "idempotency_key": key, "ok": ok, "result": excerpt(out, 1000), "executed_now": executed_now }))
        })?;
    tc.complete(row, &json!({ "is_error": !ok, "output": out }), None)
}
