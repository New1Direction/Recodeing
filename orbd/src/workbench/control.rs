//! Operator commands reuse the contractor's authority, never a second agent loop.
use crate::{
    coder,
    host::Host,
    procs,
    util::{now_ms, sha256_hex},
};
use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    PrepareHost {
        setup_confirmed: bool,
    },
    CreateWorkspace {
        name: String,
        source: String,
        setup_confirmed: bool,
    },
    RetryWorkspace {
        job: String,
        setup_confirmed: bool,
    },
    Start {
        orb: String,
        goal: String,
        model: String,
        verify: String,
        max_usd: f64,
        spend_confirmed: bool,
        #[serde(default)]
        protect: Vec<String>,
        #[serde(default)]
        require: Vec<String>,
    },
    Message {
        run: String,
        message: String,
    },
    Continue {
        run: String,
        message: String,
        spend_confirmed: bool,
    },
    Pause {
        run: String,
    },
    Resume {
        run: String,
    },
    Cancel {
        run: String,
    },
    GoalStart {
        goal: String,
        spend_confirmed: bool,
    },
    GoalPause {
        goal: String,
    },
    GoalCancel {
        goal: String,
    },
    Approval {
        run: String,
        id: String,
        approve: bool,
        reason: String,
        payload_sha256: String,
    },
}

pub fn submit(home: &Path, id: &str, bytes: &[u8]) -> Result<(u16, Value)> {
    if !(1..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Ok((400, json!({"error":"A valid Idempotency-Key is required"})));
    }
    let command: Command = match serde_json::from_slice(bytes) {
        Ok(c) => c,
        Err(_) => return Ok((400, json!({"error":"Invalid command fields"}))),
    };
    let Some(_lock) = procs::try_flock(&home.join("workbench-control.lock"))? else {
        return Ok((
            409,
            json!({"error":"Another command is in progress; check delivery with the same request ID", "retry_same_id":true}),
        ));
    };
    let h = Host::open(home)?;
    let sha = sha256_hex(bytes);
    let previous: Option<(String, Option<u16>, Option<String>)> = h
        .conn
        .query_row(
            "SELECT request_sha256, status, response FROM workbench_commands WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((previous_sha, status, response)) = previous {
        return Ok(if previous_sha != sha {
            (
                409,
                json!({"error":"Request ID already belongs to a different command"}),
            )
        } else if let (Some(status), Some(response)) = (status, response) {
            (status, serde_json::from_str(&response)?)
        } else {
            (
                409,
                json!({"error":"Command outcome is unknown. Inspect the host journal in the CLI before taking another action.", "outcome_unknown":true}),
            )
        });
    }
    // Commit intent before any side effect. A crash here never authorizes replay.
    h.conn.execute(
        "INSERT INTO workbench_commands (id,request_sha256,created_at) VALUES (?1,?2,?3)",
        params![id, sha, now_ms()],
    )?;
    let (status, response) = match execute(&h, command) {
        Ok(value) => (200, value),
        Err(error) => (409, json!({"error":error.to_string()})),
    };
    crate::crash::point("workbench.after_command");
    h.conn.execute(
        "UPDATE workbench_commands SET status=?1,response=?2 WHERE id=?3",
        params![status, response.to_string(), id],
    )?;
    Ok((status, response))
}

fn text(message: &str) -> Result<()> {
    if message.trim().is_empty() {
        bail!("Write an instruction first");
    }
    Ok(())
}

fn execute(h: &Host, command: Command) -> Result<Value> {
    let conn = &h.conn;
    let run = match command {
        Command::PrepareHost { setup_confirmed } => {
            return super::install::prepare(h, setup_confirmed);
        }
        Command::CreateWorkspace {
            name,
            source,
            setup_confirmed,
        } => return super::setup::create_workspace(h, &name, &source, setup_confirmed),
        Command::RetryWorkspace {
            job,
            setup_confirmed,
        } => return super::setup::retry_workspace(h, &job, setup_confirmed),
        Command::GoalStart {
            goal,
            spend_confirmed,
        } => {
            if !spend_confirmed {
                bail!("Confirm scheduling may spend the remaining goal budget");
            }
            super::setup::ensure_supervisor(h)?;
            crate::goals::control(conn, &goal, "start")?;
            return Ok(json!({"goal":goal,"accepted":true}));
        }
        Command::GoalPause { goal } => {
            crate::goals::control(conn, &goal, "pause")?;
            return Ok(json!({"goal":goal,"accepted":true}));
        }
        Command::GoalCancel { goal } => {
            crate::goals::control(conn, &goal, "cancel")?;
            return Ok(json!({"goal":goal,"accepted":true}));
        }
        Command::Start {
            orb,
            goal,
            model,
            verify,
            max_usd,
            spend_confirmed,
            protect,
            require,
        } => {
            text(&goal)?;
            text(&model)?;
            if !spend_confirmed || !max_usd.is_finite() || max_usd <= 0.0 {
                bail!("Confirm a positive USD budget before starting a paid run");
            }
            let project: Option<String> = conn
                .query_row("SELECT project FROM orbs WHERE name=?1", [&orb], |r| {
                    r.get(0)
                })
                .optional()?
                .context("Workspace not found; create it in Setup first")?;
            if let Some(selected) = super::setup::view(conn)?["provider"]["model"].as_str()
                && selected != model
            {
                bail!("Use the model selected in Setup so its saved prices apply to this task");
            }
            super::setup::ensure_supervisor(h)?;
            coder::create_run(
                h,
                &coder::RunSpec {
                    orb,
                    goal,
                    model,
                    verify_command: verify,
                    max_usd,
                    protect,
                    require,
                    permissions: "standard".into(),
                    push_remote: None,
                    push_prefix: "agent/".into(),
                    max_turns: 15,
                    max_tool_calls: 30,
                    max_tokens: 100_000,
                    max_verifications: 3,
                    deadline_secs: 900,
                    tool_timeout_secs: 120,
                    root_goal_id: None,
                    network: "restricted".into(),
                    allow_egress: vec![],
                    max_runner_jobs: 0,
                    verify_runner: None,
                    engine: "orbd".into(),
                    handoff_from: None,
                    kind: "change".into(),
                    project,
                    parent_run: None,
                    proof_contract: None,
                },
            )?
        }
        Command::Message { run, message } => {
            text(&message)?;
            coder::steer(conn, &run, &message)?;
            run
        }
        Command::Continue {
            run,
            message,
            spend_confirmed,
        } => {
            text(&message)?;
            if !spend_confirmed {
                bail!("Confirm continuation may use the remaining run budget");
            }
            super::setup::ensure_supervisor(h)?;
            coder::continue_run(conn, &run, &message, 900)?;
            run
        }
        Command::Pause { run } => {
            coder::request_flag(conn, &run, "pause")?;
            run
        }
        Command::Resume { run } => {
            super::setup::ensure_supervisor(h)?;
            coder::resume(conn, &run, None)?;
            run
        }
        Command::Cancel { run } => {
            coder::request_flag(conn, &run, "cancel")?;
            run
        }
        Command::Approval {
            run,
            id,
            approve,
            reason,
            payload_sha256,
        } => {
            text(&reason)?;
            let sha: String = conn.query_row("SELECT payload_sha256 FROM agent_approvals WHERE id=?1 AND run_id=?2 AND state='Pending'", params![id, run], |r| r.get(0)).context("Approval is no longer pending for this run")?;
            if sha != payload_sha256 {
                bail!("Approval changed; refresh and inspect it again");
            }
            coder::decide_approval(conn, &id, approve, Some(&reason))?;
            run
        }
    };
    Ok(json!({"run":run,"accepted":true}))
}
