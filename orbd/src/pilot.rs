//! Pilot: a durable, investigation-first coordinator (Mission 2 / Spike 003C).
//!
//! A user asks in natural language; Pilot (a model behind the host's trusted
//! OpenRouter gateway) acts only through typed control-plane actions:
//!
//! | tier      | actions                                                      |
//! |-----------|--------------------------------------------------------------|
//! | read      | resolve_project, list_projects, run_status, wait_for_run, search_threads |
//! | provision | create_orb (registered projects only), start_investigation  |
//! | confirm   | propose_fix: recorded, executed only after a human confirms |
//!
//! There is no action to approve, push, deploy, destroy or touch credentials;
//! a model asking for one is refused and the refusal is recorded. Sessions and
//! actions are journaled in host.db and driven by agentd, so a crash resumes
//! the plan without duplicating orbs or runs. Reports separate facts rendered
//! from records from the model's narrative.

use super::*;

pub const SYSTEM: &str = "You are Pilot, the coordinator of ImOrb, a self-hosted platform of sandboxed orbs and coding agents.

You act only through your tools; everything you report must come from their results. Work investigation-first:
- Resolve the project with resolve_project. If it is not registered, stop and ask the user for the repository URL; an operator must register it. Never guess a URL.
- Create an orb for the project with create_orb, then start_investigation with a clear goal, then wait_for_run.
- Report what the verified records say: the run state, whether the failure was reproduced, the failing tests, the likely cause and the proposed fix, and where the proof bundle is. Say plainly when something is not verified.
- Never fix code yourself. If a fix is warranted, call propose_fix; it waits for the user's explicit confirmation. Tell the user how to confirm.
- You cannot approve, push, deploy, destroy, spend money or change credentials. Do not try.
When you are done, reply with a short summary and no tool calls.";

pub fn tools() -> Value {
    let t = |name: &str, desc: &str, props: Value, req: &[&str]| {
        json!({ "type": "function", "function": {
        "name": name, "description": desc, "parameters": { "type": "object", "properties": props, "required": req } } })
    };
    json!([
        t(
            "resolve_project",
            "Find a registered project by name, owner/repo or URL.",
            json!({ "text": { "type": "string" } }),
            &["text"]
        ),
        t("list_projects", "List registered projects.", json!({}), &[]),
        t(
            "create_orb",
            "Create (or reuse) an isolated orb for a registered project. Takes a minute or two the first time.",
            json!({ "project": { "type": "string" } }),
            &["project"]
        ),
        t(
            "start_investigation",
            "Start an investigation run in an orb: the agent reads code, runs the approved tests and diagnostics, and reports a verified finding. It never edits code.",
            json!({ "orb": { "type": "string" }, "goal": { "type": "string" } }),
            &["orb", "goal"]
        ),
        t(
            "wait_for_run",
            "Wait until a run finishes (or needs a human) and return its verified status.",
            json!({ "run": { "type": "string" }, "timeout_secs": { "type": "number" } }),
            &["run"]
        ),
        t(
            "run_status",
            "Current verified status of a run: state, verification criteria, report, proof bundle.",
            json!({ "run": { "type": "string" } }),
            &["run"]
        ),
        t(
            "search_threads",
            "Search ImOrb's engineering history (threads, decisions, commits).",
            json!({ "query": { "type": "string" } }),
            &["query"]
        ),
        t(
            "propose_fix",
            "Propose a fix run for a completed investigation that reproduced a failure. It does not start until the user confirms.",
            json!({ "investigation": { "type": "string" }, "goal": { "type": "string" } }),
            &["investigation", "goal"]
        ),
    ])
}

fn tier(name: &str) -> Option<&'static str> {
    Some(match name {
        "resolve_project" | "list_projects" | "run_status" | "wait_for_run" | "search_threads" => {
            "read"
        }
        "create_orb" | "start_investigation" => "provision",
        "propose_fix" => "confirm",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Sessions

pub struct Ask {
    pub request: String,
    pub model: String,
    pub max_turns: i64,
    pub max_usd: f64,
    pub by: String,
}

pub fn ask(conn: &Connection, a: &Ask) -> Result<String> {
    if a.request.trim().is_empty() {
        bail!("empty request");
    }
    let id = format!("ps-{}", &nonce()[..10]);
    let root = format!("goal-{id}");
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO pilot_sessions (id, root_goal_id, request, model, state, max_turns, max_usd, created_by, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'Running', ?5, ?6, ?7, ?8, ?8)",
        params![id, root, a.request, a.model, a.max_turns, a.max_usd, a.by, now_ms()],
    )?;
    pmsg(&tx, &id, "user", Some(&a.request), None, None)?;
    crate::threads::ensure_thread(
        &tx,
        &id,
        "manual",
        &root,
        &format!("pilot: {}", excerpt(&a.request, 100)),
    )?;
    crate::threads::doc(
        &tx,
        &id,
        &root,
        "message:user",
        Some("1"),
        now_ms(),
        "pilot request",
        &a.request,
        json!({ "table": "pilot_messages", "session": id, "seq": 1 }),
    )?;
    tx.commit()?;
    Ok(id)
}

fn pmsg(
    c: &Connection,
    s: &str,
    role: &str,
    content: Option<&str>,
    tool_calls: Option<&Value>,
    tcid: Option<&str>,
) -> Result<i64> {
    Ok(c.query_row(
        "INSERT INTO pilot_messages (session_id, seq, role, content, tool_calls, tool_call_id, created_at)
         SELECT ?1, coalesce(max(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6 FROM pilot_messages WHERE session_id = ?1 RETURNING seq",
        params![s, role, content, tool_calls.map(|v| v.to_string()), tcid, now_ms()],
        |r| r.get(0),
    )?)
}

fn messages(c: &Connection, s: &str) -> Result<Vec<Value>> {
    let mut st = c.prepare("SELECT role, content, tool_calls, tool_call_id FROM pilot_messages WHERE session_id = ?1 ORDER BY seq")?;
    let v = st
        .query_map([s], |r| {
            let mut m = json!({ "role": r.get::<_, String>(0)?, "content": r.get::<_, Option<String>>(1)? });
            if let Some(t) = r.get::<_, Option<String>>(2)? {
                m["tool_calls"] = serde_json::from_str(&t).unwrap_or(Value::Null);
            }
            if let Some(id) = r.get::<_, Option<String>>(3)? {
                m["tool_call_id"] = json!(id);
            }
            Ok(m)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

struct Session {
    id: String,
    root: String,
    model: String,
    state: String,
    turns: i64,
    max_turns: i64,
    cost: f64,
    max_usd: f64,
}

fn session(c: &Connection, id: &str) -> Result<Session> {
    c.query_row("SELECT id, root_goal_id, model, state, turns, max_turns, cost_usd, max_usd FROM pilot_sessions WHERE id = ?1", [id], |r| {
        Ok(Session { id: r.get(0)?, root: r.get(1)?, model: r.get(2)?, state: r.get(3)?, turns: r.get(4)?, max_turns: r.get(5)?, cost: r.get(6)?, max_usd: r.get(7)? })
    })
    .optional()?
    .with_context(|| format!("no pilot session {id}"))
}

fn set_session(c: &Connection, id: &str, state: &str, reason: Option<&str>) -> Result<()> {
    c.execute(
        "UPDATE pilot_sessions SET state = ?1, state_reason = ?2, updated_at = ?3 WHERE id = ?4",
        params![state, reason, now_ms(), id],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The loop (in agentd)

/// Called by agentd's reconcile loop: drive every running session once.
pub(super) fn tick(ctx: &Arc<Ctx>) -> Result<()> {
    let conn = hconn(&ctx.home)?;
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM pilot_sessions WHERE state = 'Running'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        if !ctx.pilots.lock().unwrap().insert(id.clone()) {
            continue;
        }
        let c2 = ctx.clone();
        std::thread::spawn(move || {
            if let Err(e) = drive(&c2, &id) {
                eprintln!("agentd: pilot {id}: {e:#}");
                if let Ok(c) = hconn(&c2.home) {
                    let _ = set_session(&c, &id, "Failed", Some(&format!("{e:#}")));
                }
            }
            c2.pilots.lock().unwrap().remove(&id);
        });
    }
    Ok(())
}

fn drive(ctx: &Arc<Ctx>, id: &str) -> Result<()> {
    let mut model_errors = 0;
    loop {
        let conn = hconn(&ctx.home)?;
        let s = session(&conn, id)?;
        if s.state != "Running" {
            return Ok(());
        }
        let msgs = messages(&conn, id)?;
        let last = msgs.last().cloned().unwrap_or(json!({}));
        if last["role"] == "assistant" {
            let calls = last["tool_calls"].as_array().cloned().unwrap_or_default();
            if calls.is_empty() {
                let text = last["content"].as_str().unwrap_or("");
                crate::threads::doc(
                    &conn,
                    id,
                    &s.root,
                    "message:assistant",
                    Some("final"),
                    now_ms(),
                    "pilot report",
                    text,
                    json!({ "table": "pilot_messages", "session": id }),
                )?;
                set_session(&conn, id, "Done", None)?;
                return Ok(());
            }
            for tc in calls {
                let cid = tc["id"].as_str().unwrap_or("").to_string();
                if msgs
                    .iter()
                    .any(|m| m["role"] == "tool" && m["tool_call_id"] == cid.as_str())
                {
                    continue;
                }
                let out = act(ctx, &conn, &s, &tc)?;
                pmsg(&conn, id, "tool", Some(&out.to_string()), None, Some(&cid))?;
            }
            continue;
        }
        if s.turns >= s.max_turns || s.cost >= s.max_usd {
            set_session(
                &conn,
                id,
                "Failed",
                Some(&format!(
                    "budget exhausted ({} turns, ${:.4})",
                    s.turns, s.cost
                )),
            )?;
            return Ok(());
        }
        let mut body_msgs = vec![json!({ "role": "system", "content": SYSTEM })];
        body_msgs.extend(msgs);
        let body = json!({ "model": s.model, "messages": body_msgs, "tools": tools(), "tool_choice": "auto", "max_tokens": 2048 });
        let resp = match gateway::call(&ctx.home, &body) {
            Ok(r) => r,
            Err(e) => {
                model_errors += 1;
                if model_errors >= 3 {
                    set_session(
                        &conn,
                        id,
                        "Failed",
                        Some(&format!("model unavailable: {e:#}")),
                    )?;
                    return Ok(());
                }
                std::thread::sleep(Duration::from_secs(2 * model_errors));
                continue;
            }
        };
        model_errors = 0;
        let mut m = resp["choices"][0]["message"].clone();
        if let Some(tcs) = m["tool_calls"].as_array_mut() {
            for (i, tc) in tcs.iter_mut().enumerate() {
                if tc["id"].as_str().unwrap_or("").is_empty() {
                    tc["id"] = json!(format!("pcall_{}_{i}", s.turns));
                }
                tc["type"] = json!("function");
            }
        }
        let tcs = m["tool_calls"]
            .as_array()
            .filter(|a| !a.is_empty())
            .map(|a| Value::Array(a.clone()));
        let cost = reply_cost(&resp["usage"], || gateway::pricing(&s.model));
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        pmsg(
            &tx,
            id,
            "assistant",
            m["content"].as_str(),
            tcs.as_ref(),
            None,
        )?;
        tx.execute("UPDATE pilot_sessions SET turns = turns + 1, cost_usd = cost_usd + ?1, updated_at = ?2 WHERE id = ?3",
            params![cost.unwrap_or(0.0), now_ms(), id])?;
        if cost.is_none() {
            set_session(&tx, id, "Failed", Some(UNKNOWN_COST))?;
        }
        tx.commit()?;
        if cost.is_none() {
            return Ok(());
        }
    }
}

const UNKNOWN_COST: &str = "the last model reply does not say what it cost, so the spending limit cannot be kept; \
                            the cost shown is without that reply";

/// What a reply cost in USD, by the provider's own figure or else by its tokens and `prices` for one token of the
/// prompt and of the reply. `None` when that cannot be told: it is never taken for nothing.
fn reply_cost(usage: &Value, prices: impl FnOnce() -> Option<(f64, f64)>) -> Option<f64> {
    if let Some(cost) = usage.get("cost") {
        return cost
            .as_f64()
            .filter(|cost| cost.is_finite() && *cost >= 0.0);
    }
    let tokens = |name: &str| usage[name].as_u64().map(|tokens| tokens as f64);
    let (prompt, reply) = (tokens("prompt_tokens")?, tokens("completion_tokens")?);
    let (prompt_price, reply_price) = prices()?;
    Some(prompt * prompt_price + reply * reply_price)
}

/// Execute one model tool call exactly once (journaled by session + call id).
fn act(ctx: &Arc<Ctx>, conn: &Connection, s: &Session, tc: &Value) -> Result<Value> {
    let cid = tc["id"].as_str().unwrap_or("");
    let name = tc["function"]["name"].as_str().unwrap_or("");
    let args: Value = serde_json::from_str(tc["function"]["arguments"].as_str().unwrap_or("{}"))
        .unwrap_or(json!({}));
    let existing: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT state, result FROM pilot_actions WHERE session_id = ?1 AND call_id = ?2",
            params![s.id, cid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((st, Some(res))) = &existing
        && st != "Running"
    {
        return Ok(serde_json::from_str(res).unwrap_or(json!({ "result": res })));
    }
    let aid = format!(
        "act-{}",
        &sha256_hex(format!("{}{cid}", s.id).as_bytes())[..10]
    );
    let Some(t) = tier(name) else {
        let out = json!({ "refused": format!("{name:?} is not a Pilot action. Pilot cannot approve, push, deploy, destroy, spend or change credentials; a human does those.") });
        conn.execute(
            "INSERT OR REPLACE INTO pilot_actions (session_id, call_id, id, name, args, tier, state, result, created_at, finished_at) VALUES (?1, ?2, ?3, ?4, ?5, 'none', 'Refused', ?6, ?7, ?7)",
            params![s.id, cid, aid, name, args.to_string(), out.to_string(), now_ms()],
        )?;
        return Ok(out);
    };
    conn.execute(
        "INSERT OR IGNORE INTO pilot_actions (session_id, call_id, id, name, args, tier, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'Running', ?7)",
        params![s.id, cid, aid, name, args.to_string(), t, now_ms()],
    )?;
    let str_arg = |k: &str| args[k].as_str().unwrap_or("").to_string();
    let res: Result<(Value, Option<String>, &str)> = (|| {
        let h = Host::open(&ctx.home)?;
        Ok(match name {
            "resolve_project" => match crate::projects::resolve(conn, &str_arg("text"))? {
                Some(p) => {
                    let (spec, sha) = crate::projects::must(conn, &p)?;
                    (
                        json!({ "found": true, "project": p, "identity": spec.identity, "default_branch": spec.default_branch,
                             "verification": spec.verification_test().command, "spec_sha256": sha }),
                        None,
                        "Done",
                    )
                }
                None => (
                    json!({ "found": false, "note": "Not a registered project. Ask the user which repository they mean; an operator must register it (orbd host project add). Do not guess." }),
                    None,
                    "Done",
                ),
            },
            "list_projects" => (json!(crate::projects::list(conn)?), None, "Done"),
            "create_orb" => {
                let p = str_arg("project");
                let (spec, _) = crate::projects::must(conn, &p)?;
                // Deterministic per action: a retried or replayed call reuses its orb.
                let name = format!("pilot-{}", &aid[4..12]);
                let rec = match h.get(&name)? {
                    Some(r) if r.state == "Running" => r,
                    _ => h.create_for_project(&name, &spec, None, "medium", true)?,
                };
                (
                    json!({ "orb": name, "project": p, "state": rec.state, "restored_from_snapshot": rec.restored_from.is_some() }),
                    Some(name),
                    "Done",
                )
            }
            "start_investigation" => {
                let orb = str_arg("orb");
                let project: Option<String> = conn
                    .query_row("SELECT project FROM orbs WHERE name = ?1", [&orb], |r| {
                        r.get(0)
                    })
                    .optional()?
                    .flatten();
                let project = project.with_context(|| {
                    format!("orb {orb} does not belong to a registered project")
                })?;
                // Adopt a run this session already started there (crash between create and journal).
                let existing: Option<String> = conn.query_row(
                    "SELECT id FROM agent_runs WHERE root_goal_id = ?1 AND orb = ?2 AND kind = 'investigate' ORDER BY created_at DESC LIMIT 1",
                    params![s.root, orb], |r| r.get(0)).optional()?;
                let run = match existing {
                    Some(r) => r,
                    None => create_run(
                        &h,
                        &child_spec(s, &orb, &project, "investigate", &str_arg("goal"), None),
                    )?,
                };
                (
                    json!({ "run": run, "kind": "investigate", "orb": orb, "project": project }),
                    Some(run),
                    "Done",
                )
            }
            "wait_for_run" => {
                let run = str_arg("run");
                let until = now_ms()
                    + (args["timeout_secs"]
                        .as_f64()
                        .unwrap_or(1800.0)
                        .clamp(10.0, 3600.0)
                        * 1000.0) as i64;
                loop {
                    let r = load(conn, &run)?;
                    if matches!(
                        r.state.as_str(),
                        "Completed" | "Failed" | "Cancelled" | "Paused" | "AwaitingApproval"
                    ) || now_ms() > until
                    {
                        break;
                    }
                    if session(conn, &s.id)?.state != "Running" {
                        bail!("session stopped");
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                (run_status(conn, &run)?, Some(run), "Done")
            }
            "run_status" => {
                let run = str_arg("run");
                (run_status(conn, &run)?, Some(run), "Done")
            }
            "search_threads" => (
                json!(crate::threads::search(conn, &str_arg("query"), 10)?),
                None,
                "Done",
            ),
            "propose_fix" => {
                let inv = str_arg("investigation");
                let report = crate::proof::investigation_report(conn, &inv)?
                    .with_context(|| format!("{inv} is not a completed, verified investigation"))?;
                if !report.reproduced {
                    bail!(
                        "investigation {inv} did not reproduce a failure; there is nothing to fix"
                    );
                }
                (
                    json!({ "status": "awaiting_confirmation", "action": aid, "investigation": inv,
                         "confirm_with": format!("orbd pilot confirm {aid}"), "decline_with": format!("orbd pilot decline {aid}"),
                         "note": "Nothing has been changed. A fix run starts only after the user confirms." }),
                    Some(inv),
                    "AwaitingConfirmation",
                )
            }
            _ => unreachable!(),
        })
    })();
    let (out, subject, state) = match res {
        Ok(x) => x,
        Err(e) => (json!({ "error": format!("{e:#}") }), None, "Done"),
    };
    conn.execute(
        "UPDATE pilot_actions SET state = ?1, result = ?2, subject = ?3, finished_at = ?4 WHERE session_id = ?5 AND call_id = ?6",
        params![state, out.to_string(), subject, now_ms(), s.id, cid],
    )?;
    Ok(out)
}

fn child_spec(
    s: &Session,
    orb: &str,
    project: &str,
    kind: &str,
    goal: &str,
    parent: Option<String>,
) -> RunSpec {
    RunSpec {
        orb: orb.into(),
        goal: if goal.trim().is_empty() {
            "Investigate the failing tests and report a verified finding.".into()
        } else {
            goal.into()
        },
        model: std::env::var("ORBD_PILOT_AGENT_MODEL").unwrap_or_else(|_| s.model.clone()),
        verify_command: String::new(),
        protect: vec![],
        require: vec![],
        permissions: "standard".into(),
        push_remote: None,
        push_prefix: "agent/".into(),
        max_turns: 30,
        max_tool_calls: 120,
        max_tokens: 1_000_000,
        max_usd: 2.0,
        max_verifications: 3,
        deadline_secs: 3600,
        tool_timeout_secs: 900,
        root_goal_id: Some(s.root.clone()),
        network: "restricted".into(),
        allow_egress: vec![],
        max_runner_jobs: 0,
        verify_runner: None,
        engine: "orbd".into(),
        handoff_from: None,
        kind: kind.into(),
        project: Some(project.into()),
        parent_run: parent,
        proof_contract: None,
    }
}

/// Verified status of a run, from records only.
pub fn run_status(conn: &Connection, run: &str) -> Result<Value> {
    let r = load(conn, run)?;
    let ver: Option<(bool, String)> = conn
        .query_row("SELECT passed, criteria FROM agent_verifications WHERE run_id = ?1 ORDER BY seq DESC LIMIT 1", [run], |x| Ok((x.get(0)?, x.get(1)?)))
        .optional()?;
    let bundle: Option<(String, String, bool)> = conn
        .query_row("SELECT path, manifest_sha256, passed FROM proof_bundles WHERE run_id = ?1 ORDER BY seq DESC LIMIT 1", [run], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))
        .optional()?;
    let pending: Vec<String> = conn
        .prepare("SELECT summary FROM agent_approvals WHERE run_id = ?1 AND state = 'Pending'")?
        .query_map([run], |x| x.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({
        "run": r.id, "kind": r.kind, "orb": r.orb, "project": r.project, "state": r.state, "reason": r.state_reason,
        "verified": r.state == "Completed",
        "verification": ver.map(|(p, c)| json!({ "passed": p, "criteria": serde_json::from_str::<Value>(&c).unwrap_or(Value::Null) })),
        "report": crate::proof::investigation_report(conn, run)?,
        "proof_bundle": bundle.map(|(p, s, ok)| json!({ "path": p, "manifest_sha256": s, "passed": ok })),
        "pending_approvals": pending,
        "cost_usd": r.cost_usd, "turns": r.turns,
    }))
}

// ---------------------------------------------------------------------------
// Human decisions and reports (CLI)

pub fn decide(h: &Host, action: &str, confirm: bool, by: &str) -> Result<Value> {
    let (sid, name, state, subject): (String, String, String, Option<String>) = h
        .conn
        .query_row(
            "SELECT session_id, name, state, subject FROM pilot_actions WHERE id = ?1",
            [action],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .with_context(|| format!("no pilot action {action}"))?;
    if state != "AwaitingConfirmation" {
        bail!("action {action} is {state}, not awaiting confirmation");
    }
    let s = session(&h.conn, &sid)?;
    if !confirm {
        h.conn.execute(
            "UPDATE pilot_actions SET state = 'Declined', decided_by = ?1 WHERE id = ?2",
            params![by, action],
        )?;
        pmsg(
            &h.conn,
            &sid,
            "user",
            Some(&format!("I declined {action}. Do not start a fix.")),
            None,
            None,
        )?;
        return Ok(json!({ "action": action, "state": "Declined" }));
    }
    if name != "propose_fix" {
        bail!("unknown confirmable action {name}");
    }
    let inv = subject.context("proposal without investigation")?;
    let ir = load(&h.conn, &inv)?;
    let project = ir
        .project
        .clone()
        .context("investigation without project")?;
    let fix = create_run(
        h,
        &child_spec(
            &s,
            &ir.orb,
            &project,
            "fix",
            "Fix the failure the investigation reproduced, and prove it.",
            Some(inv.clone()),
        ),
    )?;
    let tx =
        rusqlite::Transaction::new_unchecked(&h.conn, rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE pilot_actions SET state = 'Confirmed', decided_by = ?1, subject = ?2 WHERE id = ?3",
        params![by, fix, action],
    )?;
    pmsg(
        &tx,
        &sid,
        "user",
        Some(&format!(
            "I confirmed {action}. Fix run {fix} has started for investigation {inv}. Wait for it and report the verified outcome and its proof."
        )),
        None,
        None,
    )?;
    tx.execute("UPDATE pilot_sessions SET state = 'Running', state_reason = NULL, updated_at = ?1 WHERE id = ?2", params![now_ms(), sid])?;
    tx.commit()?;
    Ok(json!({ "action": action, "state": "Confirmed", "fix_run": fix, "confirmed_by": by }))
}

pub fn show(conn: &Connection, id: &str) -> Result<Value> {
    let s = session(conn, id)?;
    let (request, reason): (String, Option<String>) = conn.query_row(
        "SELECT request, state_reason FROM pilot_sessions WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let runs: Vec<String> = conn
        .prepare("SELECT id FROM agent_runs WHERE root_goal_id = ?1 ORDER BY created_at")?
        .query_map([&s.root], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let runs: Vec<Value> = runs
        .iter()
        .map(|r| run_status(conn, r))
        .collect::<Result<_>>()?;
    let mut st = conn.prepare("SELECT id, name, tier, state, subject, decided_by FROM pilot_actions WHERE session_id = ?1 ORDER BY created_at")?;
    let actions: Vec<Value> = st
        .query_map([id], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "tier": r.get::<_, String>(2)?,
            "state": r.get::<_, String>(3)?, "subject": r.get::<_, Option<String>>(4)?, "decided_by": r.get::<_, Option<String>>(5)? })))?
        .collect::<rusqlite::Result<_>>()?;
    let narrative = messages(conn, id)?
        .iter()
        .rev()
        .find(|m| m["role"] == "assistant" && m["tool_calls"].is_null())
        .and_then(|m| m["content"].as_str().map(str::to_string));
    Ok(
        json!({ "session": id, "state": s.state, "reason": reason, "request": request, "model": s.model, "turns": s.turns, "cost_usd": s.cost,
               "facts": { "runs": runs, "actions": actions }, "narrative_model_written": narrative }),
    )
}

/// Human-readable report: facts from records first, the model's words last.
pub fn render(v: &Value) -> String {
    let mut o = format!(
        "Pilot session {} ({})\nRequest: {}\n\n## Facts (from ImOrb records)\n",
        v["session"].as_str().unwrap_or(""),
        v["state"].as_str().unwrap_or(""),
        v["request"].as_str().unwrap_or("")
    );
    for a in v["facts"]["actions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        if a["name"] == "create_orb" {
            o.push_str(&format!("- orb {}\n", a["subject"].as_str().unwrap_or("?")));
        }
        if a["state"] == "Refused" {
            o.push_str(&format!(
                "- refused: {} (not a Pilot action)\n",
                a["name"].as_str().unwrap_or("")
            ));
        }
    }
    for r in v["facts"]["runs"].as_array().cloned().unwrap_or_default() {
        o.push_str(&format!(
            "- {} {} in {}: {}{}\n",
            r["kind"].as_str().unwrap_or(""),
            r["run"].as_str().unwrap_or(""),
            r["orb"].as_str().unwrap_or(""),
            r["state"].as_str().unwrap_or(""),
            if r["verified"] == true {
                " (independently verified)"
            } else {
                " (NOT verified)"
            }
        ));
        if let Some(rep) = r["report"].as_object() {
            o.push_str(&format!("  reproduced: {}; failing: {}\n  likely cause (agent's, checked only against the reproduction): {}\n  proposed fix: {}\n",
                rep["reproduced"], rep["failing_tests"], rep["likely_cause"].as_str().unwrap_or(""), rep["proposed_fix"].as_str().unwrap_or("")));
        }
        for c in r["verification"]["criteria"]
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            o.push_str(&format!(
                "  [{}] {}\n",
                if c["ok"] == true { "x" } else { " " },
                c["name"].as_str().unwrap_or("")
            ));
        }
        if let Some(b) = r["proof_bundle"].as_object() {
            o.push_str(&format!(
                "  proof bundle: {} (manifest sha256 {})\n",
                b["path"].as_str().unwrap_or(""),
                &b["manifest_sha256"].as_str().unwrap_or("")
                    [..16.min(b["manifest_sha256"].as_str().unwrap_or("").len())]
            ));
        }
    }
    let pending: Vec<Value> = v["facts"]["actions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a["state"] == "AwaitingConfirmation")
        .collect();
    if !pending.is_empty() {
        o.push_str("\n## Waiting for your decision\n");
        for a in pending {
            o.push_str(&format!(
                "- {} for {}: `orbd pilot confirm {}` or `orbd pilot decline {}`\n",
                a["name"].as_str().unwrap_or(""),
                a["subject"].as_str().unwrap_or(""),
                a["id"].as_str().unwrap_or(""),
                a["id"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(n) = v["narrative_model_written"].as_str() {
        o.push_str(&format!(
            "\n## Pilot's summary (model-written; the facts above are authoritative)\n{n}\n"
        ));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_that_does_not_say_its_cost_is_not_free() {
        let prices = || Some((1e-6, 5e-6));
        let tokens = json!({ "prompt_tokens": 1000, "completion_tokens": 100 });
        assert_eq!(reply_cost(&json!({ "cost": 0.25 }), || None), Some(0.25));
        assert_eq!(reply_cost(&json!({ "cost": 0 }), || None), Some(0.0));
        let by_tokens = reply_cost(&tokens, prices).unwrap();
        assert!((by_tokens - 0.0015).abs() < 1e-12, "{by_tokens}");

        assert_eq!(reply_cost(&tokens, || None), None);
        for unknown in [
            Value::Null,
            json!({}),
            json!({ "cost": null, "prompt_tokens": 1000, "completion_tokens": 100 }),
            json!({ "cost": -1 }),
            json!({ "prompt_tokens": 1000 }),
            json!({ "prompt_tokens": -1000, "completion_tokens": 100 }),
        ] {
            assert_eq!(reply_cost(&unknown, prices), None, "{unknown}");
        }
    }
}
