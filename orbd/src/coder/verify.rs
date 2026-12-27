//! Completion: never the agent's word; independent verification decides.

use super::journal::append_msg;
use super::lease::check_lease;
use super::receipt::persist_receipt;
use super::state::set_state;
use super::tools::ToolCtx;
use super::{
    Ctx, LONG_POLL_MS, PROJECT_ROOT, emit, excerpt, hconn, history, load, parse_test_counts,
    run_dir,
};
use crate::host::Host;
use crate::util::{now_ms, sha256_file};
use crate::{crash, tasks};
use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

mod independent;
mod review;

pub(crate) use independent::independent_check;
use review::interrogate;

pub(super) fn h_finish(ctx: &Arc<Ctx>, b: &Value) -> Result<Value> {
    let run_id = b["run"].as_str().context("run")?.to_string();
    let until = now_ms() + LONG_POLL_MS;
    loop {
        let conn = hconn(&ctx.home)?;
        let run = load(&conn, &run_id)?;
        match run.state.as_str() {
            "Running" => {
                let h = history(&conn, &run_id)?;
                let last = h.last().cloned().unwrap_or(json!({}));
                if last["role"] != "assistant" || last["tool_calls"].is_array() {
                    return Ok(json!({ "status": "continue" }));
                }
                if run.verifications >= run.max_verifications {
                    set_state(
                        &conn,
                        ctx.epoch,
                        &run,
                        "Failed",
                        Some("verification attempts exhausted"),
                    )?;
                    return Ok(json!({ "stop": "Failed" }));
                }
                let tx = rusqlite::Transaction::new_unchecked(
                    &conn,
                    rusqlite::TransactionBehavior::Immediate,
                )?;
                check_lease(&tx, ctx.epoch)?;
                let pending: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_steering WHERE run_id = ?1 AND delivered_at IS NULL)", [&run_id], |r| r.get(0))?;
                if pending {
                    return Ok(json!({ "status": "continue" }));
                }
                tx.execute(
                    "UPDATE agent_runs SET state = 'Verifying', final_message = ?1, updated_at = ?2 WHERE id = ?3",
                    params![last["content"].as_str(), now_ms(), run_id],
                )?;
                emit(
                    &tx,
                    &run_id,
                    &run.root_goal_id,
                    "final_message",
                    json!({ "content": last["content"], "note": "not accepted as success until verified" }),
                )?;
                tx.commit()?;
                spawn_verification(ctx, &run_id);
            }
            "Verifying" => spawn_verification(ctx, &run_id),
            "Completed" => return Ok(json!({ "status": "completed" })),
            other => return Ok(json!({ "stop": other })),
        }
        if now_ms() > until {
            return Ok(json!({ "pending": true }));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

pub(super) fn spawn_verification(ctx: &Arc<Ctx>, run: &str) {
    if !ctx.verifying.lock().unwrap().insert(run.to_string()) {
        return;
    }
    let ctx2 = ctx.clone();
    let run = run.to_string();
    std::thread::spawn(move || {
        if let Err(e) = verify(&ctx2, &run) {
            eprintln!("agentd: verification of {run} failed to run: {e:#}");
            if let Ok(conn) = hconn(&ctx2.home)
                && let Ok(r) = load(&conn, &run)
            {
                let _ = emit(
                    &conn,
                    &run,
                    &r.root_goal_id,
                    "verification_error",
                    json!({ "error": format!("{e:#}") }),
                );
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        ctx2.verifying.lock().unwrap().remove(&run);
    });
}

/// Submit an orb task (idempotently) and wait for its result.
fn orb_task_wait(
    tc: &ToolCtx,
    key: &str,
    payload: Value,
    timeout_ms: i64,
) -> Result<(tasks::Task, Value)> {
    for attempt in 0..3 {
        let (h, rec, oc) = tc.orb()?;
        let k = if attempt == 0 {
            key.to_string()
        } else {
            format!("{key}:retry{attempt}")
        };
        let tid = tc.submit(&oc, &k, &payload, timeout_ms)?;
        loop {
            if let Some((t, r)) = tc.task_result_with(&h, &rec, &oc, tid)? {
                match r {
                    Ok(v) => return Ok((t, v)),
                    Err(e) if e.starts_with("PAUSED:") => break, // verification steps are safe to repeat
                    Err(e) => bail!("{key}: {e}"),
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    bail!("{key}: interrupted three times")
}

fn verify(ctx: &Arc<Ctx>, run_id: &str) -> Result<()> {
    let conn = hconn(&ctx.home)?;
    let run = load(&conn, run_id)?;
    if run.state != "Verifying" {
        return Ok(());
    }
    let seq = run.verifications + 1;
    let tc = ToolCtx {
        ctx,
        conn: &conn,
        run: &run,
    };
    tc.tx(|c| {
        tc.emit(
            c,
            "verification_started",
            json!({ "seq": seq, "command": run.verify_command }),
        )
    })?;
    // 1. The project's tests inside the orb.
    let (t1, v1) = orb_task_wait(
        &tc,
        &format!("agent:{run_id}:verify{seq}:tests"),
        json!({ "agent_tool": {
        "op": "tool", "name": "execute_command", "args": { "command": run.verify_command }, "root": PROJECT_ROOT, "timeout_secs": 900 } }),
        960_000,
    )?;
    let in_orb_exit = v1["data"]["exit_code"].as_i64();
    let in_orb_log = v1["output"].as_str().unwrap_or("").to_string();
    let (p, f) = parse_test_counts(&in_orb_log);
    tc.tx(|c| tc.emit(c, "test_result", json!({ "phase": "verification_in_orb", "command": run.verify_command, "exit_code": in_orb_exit, "passed": p, "failed": f, "orb_task_id": t1.id, "fence_token": t1.fence_token })))?;
    crash::point("agent.verify.running");
    // 2. The final diff and modified files.
    let (t2, v2) = orb_task_wait(
        &tc,
        &format!("agent:{run_id}:verify{seq}:diff"),
        json!({ "agent_tool": { "op": "export_diff", "root": PROJECT_ROOT, "base": run.base_commit } }),
        120_000,
    )?;
    if v2["is_error"].as_bool().unwrap_or(true) {
        bail!("diff export failed: {}", v2["output"]);
    }
    let h = Host::open(&ctx.home)?;
    let rec = h.must(&run.orb)?;
    let art = h.orb_paths(&rec).artifacts().join(t2.id.to_string());
    let diff_path = run_dir(&ctx.home, run_id).join(format!("final-{seq}.diff"));
    std::fs::copy(art.join("final.diff"), &diff_path)?;
    let diff_sha = sha256_file(&diff_path)?;
    let modified: Vec<Value> = serde_json::from_slice(&std::fs::read(art.join("modified.json"))?)?;
    let paths: Vec<String> = modified
        .iter()
        .filter_map(|m| m["path"].as_str().map(str::to_string))
        .collect();
    tc.tx(|c| tc.emit(c, "diff", json!({ "phase": "final", "seq": seq, "files": modified, "diff_sha256": diff_sha, "patch": excerpt(&std::fs::read_to_string(&diff_path).unwrap_or_default(), 8000) })))?;
    let integrity = crate::integrity::inspect(&std::fs::read_to_string(&diff_path)?);
    tc.tx(|c| {
        tc.emit(
            c,
            "test_integrity",
            json!({"phase":"final", "seq":seq, "diff_sha256":diff_sha, "report":integrity}),
        )
    })?;
    let (_, audit) = orb_task_wait(
        &tc,
        &format!("agent:{run_id}:verify{seq}:audit"),
        json!({ "agent_tool": {
        "op": "audit_tests", "root": PROJECT_ROOT, "timeout_secs": 60 } }),
        960_000,
    )?;
    tc.tx(|c| tc.emit(c, "test_vacuity_audit", audit.clone()))?;
    // 3. Independent re-run in a fresh sandbox: clean base + diff, protected paths restored.
    let (ind_exit, ind_log, image) = independent_check(&h, &rec, &run, seq, &diff_path)?;
    let (ip, ifl) = parse_test_counts(&ind_log);
    tc.tx(|c| tc.emit(c, "test_result", json!({ "phase": "verification_independent", "command": run.verify_command, "exit_code": ind_exit, "passed": ip, "failed": ifl, "image": image })))?;
    // 3b. Optional independent check on a runner (e.g. the real Mac).
    let mut runner_check: Option<(bool, String)> = None;
    if let Some(vr) = &run.verify_runner {
        let op = vr["operation"].as_str().unwrap_or("");
        let key = format!("agent:{run_id}:verify{seq}:runner");
        let limits = orbd_runner::proto::Limits::default();
        let source = crate::runners::export_orb_source(
            &h,
            &run.orb,
            &format!("{key}:source"),
            limits.max_source_bytes,
        )?;
        let mut req = json!({ "runner": vr.get("runner").and_then(|v| v.as_str()) });
        if op.starts_with("xcodebuild") {
            req["os"] = json!("macos");
        }
        let job = crate::runners::submit(
            &conn,
            &crate::runners::JobRequest {
                client_key: Some(key),
                root_goal_id: run.root_goal_id.clone(),
                run_id: Some(run.id.clone()),
                orb: Some(run.orb.clone()),
                operation: op.into(),
                args: vr.get("args").cloned().unwrap_or(json!({})),
                note: Some("independent verification".into()),
                requirements: req,
                source: source.clone(),
                timeout_secs: 1800,
                deadline_at: Some(run.deadline_at),
                max_attempts: 2,
                limits,
            },
        )?;
        tc.tx(|c| {
            tc.emit(
                c,
                "verification_runner_submitted",
                json!({ "seq": seq, "job_id": job, "operation": op, "source": source }),
            )
        })?;
        loop {
            let j = crate::runners::job_json(&conn, &job)?;
            match j["state"].as_str().unwrap_or("") {
                "Completed" => {
                    let r = &j["result"];
                    let ok = r["status"] == "succeeded";
                    tc.tx(|c| tc.emit(c, "test_result", json!({ "phase": "verification_runner", "job_id": job, "command": r["argv"], "exit_code": r["exit_code"],
                        "passed": r["tests"]["passed"], "failed": r["tests"]["failed"], "runner_id": j["runner_id"] })))?;
                    runner_check = Some((
                        ok,
                        format!(
                            "job {job} on {} {}",
                            j["runner_id"].as_str().unwrap_or(""),
                            r["status"]
                        ),
                    ));
                    break;
                }
                s @ ("TimedOut" | "Interrupted" | "Cancelled") => {
                    runner_check = Some((false, format!("job {job} ended {s}")));
                    break;
                }
                _ => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    }
    // 3c. Proof contract (explicit, or derived for a fix run): each criterion
    //     re-checked in fresh sandboxes, negative controls on the base.
    let contract = crate::proof::contract_for(&conn, &run)?;
    let checks = match &contract {
        Some(c) => crate::proof::evaluate(&h, &rec, &run, seq, &diff_path, c)?,
        None => vec![],
    };
    for c in &checks {
        tc.tx(|x| tc.emit(x, "proof_check", json!({ "seq": seq, "id": c.id, "phase": c.phase, "command": c.command, "expected": c.expected,
            "exit_code": c.exit_code, "ok": c.ok, "detail": c.detail })))?;
    }
    // 4. Completion criteria.
    let base_tracked = |p: &str| run.protect.iter().any(|pp| p.starts_with(pp.as_str()));
    let protected_modified: Vec<&Value> = modified
        .iter()
        .filter(|m| m["status"] != "A" && base_tracked(m["path"].as_str().unwrap_or("")))
        .collect();
    let mut report_json: Option<Value> = None;
    let mut criteria = if run.kind == "investigate" {
        // An investigation proves a finding, not a fix: the workspace is
        // untouched and every claim matches the host's own reproduction.
        let final_msg: Option<String> = conn.query_row(
            "SELECT final_message FROM agent_runs WHERE id = ?1",
            [run_id],
            |r| r.get(0),
        )?;
        let report = crate::proof::parse_report(final_msg.as_deref().unwrap_or(""));
        let mut v = vec![
            json!({ "name": "no source changes (investigations never edit)", "ok": paths.is_empty(), "detail": format!("{} changed files", paths.len()) }),
            json!({ "name": "the failure was reproduced independently in a fresh sandbox", "ok": true, "detail": format!("`{}` exit {ind_exit}", run.verify_command) }),
        ];
        v.extend(crate::proof::check_report(
            &conn, run_id, &report, ind_exit, &ind_log,
        )?);
        report_json = report.ok().map(serde_json::to_value).transpose()?;
        v
    } else {
        vec![
            json!({ "name": "tests pass inside the orb", "ok": in_orb_exit == Some(0), "detail": format!("exit {in_orb_exit:?}") }),
            json!({ "name": "tests pass in a fresh independent sandbox", "ok": ind_exit == 0, "detail": format!("exit {ind_exit}") }),
            json!({ "name": if run.kind == "check" { "check-only workspace is unchanged" } else { "the change is non-empty" },
                "ok": if run.kind == "check" { paths.is_empty() } else { !paths.is_empty() }, "detail": format!("{} files", paths.len()) }),
            json!({ "name": "protected files unchanged", "ok": protected_modified.is_empty(), "detail": protected_modified }),
        ]
    };
    for c in &checks {
        let what = if c.phase == "base" {
            "negative control: fails without the change"
        } else {
            "holds with the change"
        };
        criteria.push(
            json!({ "name": format!("proof {} ({what})", c.id), "ok": c.ok, "detail": c.detail }),
        );
    }
    if run.kind != "investigate" {
        criteria.push(json!({ "name": "no confirmed vacuous tests (unsupported cases listed)", "ok": audit["is_error"] == false && audit["data"]["ok"] == true, "detail": audit }));
    }
    let context = v2
        .pointer("/data/review_context")
        .cloned()
        .unwrap_or(json!({}));
    if let Some(review) = interrogate(
        &tc,
        seq,
        &std::fs::read_to_string(&diff_path)?,
        &context,
        &audit,
        &integrity,
    )? {
        criteria.push(review);
    }
    // A review may exhaust a budget or a human may stop the run mid-call.
    // Never turn those terminal states into completion/continuation below.
    if load(&conn, run_id)?.state != "Verifying" {
        return Ok(());
    }
    if let Some((ok, detail)) = &runner_check {
        criteria.push(json!({ "name": format!("runner check {} passes", run.verify_runner.as_ref().map(|v| v["operation"].to_string()).unwrap_or_default()), "ok": ok, "detail": detail }));
    }
    for r in &run.require {
        criteria.push(json!({ "name": format!("modifies {r}"), "ok": paths.iter().any(|p| p.starts_with(r.as_str())) }));
    }
    let passed = criteria.iter().all(|c| c["ok"] == true);
    let failed_names: Vec<String> = criteria
        .iter()
        .filter(|c| c["ok"] != true)
        .map(|c| c["name"].as_str().unwrap_or("").to_string())
        .collect();
    let (bundle, bundle_sha) = crate::proof::write_bundle(
        &ctx.home,
        &conn,
        &run,
        &crate::proof::BundleInput {
            seq,
            passed,
            criteria: &criteria,
            checks: &checks,
            contract: contract.as_ref(),
            diff: &diff_path,
            in_orb: (in_orb_exit, &in_orb_log),
            independent: (ind_exit, &ind_log, &image),
            report: report_json.as_ref(),
        },
    )?;
    tc.tx(|c| {
        tc.emit(
            c,
            "proof_bundle",
            json!({ "seq": seq, "path": bundle, "manifest_sha256": bundle_sha, "passed": passed }),
        )
    })?;
    tc.tx(|c| {
        if load(c, run_id)?.state != "Verifying" { return Ok(()); }
        c.execute(
            "INSERT OR REPLACE INTO agent_verifications (run_id, seq, passed, in_orb_exit, in_orb_log, independent_exit, independent_log,
               diff_sha256, modified_files, criteria, image, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
            params![run_id, seq, passed, in_orb_exit, excerpt(&in_orb_log, 16000), ind_exit, ind_log, diff_sha,
                    serde_json::to_string(&modified)?, serde_json::to_string(&criteria)?, image, now_ms()],
        )?;
        c.execute("UPDATE agent_runs SET verifications = ?1, diff_path = ?2, diff_sha256 = ?3, updated_at = ?4 WHERE id = ?5",
            params![seq, diff_path.to_string_lossy(), diff_sha, now_ms(), run_id])?;
        tc.emit(c, "verification", json!({ "seq": seq, "passed": passed, "criteria": criteria, "image": image }))?;
        if passed {
            c.execute("UPDATE agent_runs SET state = 'Completed', state_reason = 'independently verified', finished_at = ?1 WHERE id = ?2", params![now_ms(), run_id])?;
            // Publish the file before committing Completed and its pointer/hash.
            // A failed write or crash rolls back completion, never its evidence.
            persist_receipt(&ctx.home, c, run_id)?;
        } else {
            let msg = format!(
                "Independent verification #{seq} failed: {}.\n\nIn-orb `{}` exit {:?}:\n{}\n\nFresh-sandbox run exit {}:\n{}\n\nCriteria and review findings:\n{}",
                failed_names.join("; "), run.verify_command, in_orb_exit, excerpt(&in_orb_log, 3000), ind_exit, excerpt(&ind_log, 3000), serde_json::to_string_pretty(&criteria)?
            );
            append_msg(c, run_id, "user", Some(&msg), None, None)?;
            c.execute("UPDATE agent_runs SET state = 'Running', state_reason = 'verification failed; continuing' WHERE id = ?1", [run_id])?;
        }
        Ok(())
    })?;
    Ok(())
}
