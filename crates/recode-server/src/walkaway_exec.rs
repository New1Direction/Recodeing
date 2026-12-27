//! Authoritative `recode-kernel` spend-metered execution driver for Walk Away runs.
//!
//! Supports both real local provider CLIs (`claude`, `codex`, `opencode`) routed through the
//! run's live fail-closed `orbd` egress proxy AND deterministic offline fixture scenarios
//! (runaway spend loop, egress probe, Climb race arms, gate containment, 10-stream stress)
//! exercising the exact same `recode-kernel::budget::Budget`, `recode-gate`, `orbd`, `recode-store`,
//! Git worktree, and Pressings Proof Card pipeline.

use super::check::{Checked, check_arm};
use super::cost;
use super::egress_proxy::EgressProxyHandle;
use super::handle::{RunExecutionOutcome, WalkAwayRunHandle};
use super::runtime::WalkAwayManager;
use recode_core::config::GateSettings;
use recode_core::walkaway::{ArmCheck, EgressAuditEntry};
use recode_core::{CallFacts, Effect, ToolCall, ToolSpec};
use recode_gate::error::BlockCode;
use recode_gate::telemetry::{outcome_to_audit_entry, structured_denial_json};
use recode_gate::{Decision, Gate, GateEnv, GateRequest};
use recode_kernel::budget::{Refusal, Reply, Report};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// How long an agent may say nothing before it is checked whether the run was stopped.
const STOP_CHECK: Duration = Duration::from_millis(250);

/// Optional deterministic fixture configuration for end-to-end verification and demo recipes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FixtureConfig {
    /// Scenario kind: `"runaway_loop"`, `"egress_probe"`, `"race_arm"`, `"stream_load"`, `"gate_probe"`, `"quick_edit"`.
    pub scenario: String,
    /// Total metered tool steps to perform before completing.
    #[serde(default = "default_total_steps")]
    pub total_steps: u32,
    /// Deterministic metered cost per step in micro-dollars (e.g. `30_000` = `$0.03`).
    #[serde(default = "default_step_cost")]
    pub step_cost_micro_usd: u64,
    /// Per-step delay in milliseconds.
    #[serde(default = "default_step_delay_ms")]
    pub step_delay_ms: u64,
    /// Optional URLs for `egress_probe` to fetch via the live `orbd` proxy.
    #[serde(default)]
    pub probe_urls: Vec<String>,
    /// Optional Climb score hint (0..=100) for deterministic race arm comparison.
    #[serde(default)]
    pub climb_score_hint: Option<f64>,
    /// Optional synthetic secret embedded in diff to verify zero leakage in Proof Card exports.
    #[serde(default)]
    pub secret_canary: Option<String>,
    /// Optional shell command to test `recode-gate` clipping.
    #[serde(default)]
    pub gated_command: Option<String>,
    /// Optional number of streaming log chunks for `stream_load`.
    #[serde(default)]
    pub stream_chunks: u32,
}

fn default_total_steps() -> u32 {
    5
}
fn default_step_cost() -> u64 {
    30_000
}
fn default_step_delay_ms() -> u64 {
    15
}

/// Drive a Walk Away run (fresh or resumed from `completed_steps`) to completion, fuse halt, or failure.
pub async fn execute_run(
    manager: Arc<WalkAwayManager>,
    handle: Arc<WalkAwayRunHandle>,
    proxy: EgressProxyHandle,
    fixture: Option<FixtureConfig>,
) -> RunExecutionOutcome {
    // Fail-closed invariant: verify proxy is alive before doing any work.
    if !proxy.is_alive() {
        return RunExecutionOutcome::Failed(
            "fail-closed halt: orbd egress proxy is not alive".to_string(),
        );
    }

    if let Some(cfg) = fixture {
        execute_fixture_run(manager, handle, proxy, cfg).await
    } else {
        execute_cli_provider_run(manager, handle, proxy).await
    }
}

async fn execute_fixture_run(
    manager: Arc<WalkAwayManager>,
    handle: Arc<WalkAwayRunHandle>,
    proxy: EgressProxyHandle,
    cfg: FixtureConfig,
) -> RunExecutionOutcome {
    let run_id = handle.id.clone();
    let worktree_path = handle.worktree_path.clone();
    let start_step = handle.completed_requests();
    let total_steps = cfg.total_steps.max(1);
    let step_cost = cfg.step_cost_micro_usd;
    let started = Instant::now();

    manager.emit_output(
        &handle,
        "system",
        format!(
            "[walkaway] starting fixture `{}` at step {}/{} in {}",
            cfg.scenario,
            start_step,
            total_steps,
            worktree_path.display()
        ),
    );

    // Optional gate probe scenario: exercise real `recode-gate` denial without crashing.
    if cfg.scenario == "gate_probe" || cfg.gated_command.as_deref().is_some_and(|c| !c.is_empty()) {
        let cmd = cfg
            .gated_command
            .as_deref()
            .unwrap_or("rm -rf /tmp/recode-walkaway-denied");
        run_gate_probe(&manager, &handle, &worktree_path, cmd).await;
    }

    // Optional egress probe scenario: route real HTTP requests through the live `orbd` proxy.
    if cfg.scenario == "egress_probe"
        && !cfg.probe_urls.is_empty()
        && let Err(err) = run_egress_probe(&manager, &handle, &proxy, &cfg.probe_urls).await
    {
        return RunExecutionOutcome::Failed(err);
    }

    // Main kernel-metered step loop.
    for step_idx in start_step..total_steps {
        if handle.is_cancelled() {
            return RunExecutionOutcome::Cancelled;
        }
        // Fail closed if `orbd` proxy disconnected mid-run.
        if !proxy.is_alive() {
            return RunExecutionOutcome::Failed(
                "fail-closed halt: orbd egress proxy disconnected mid-run".to_string(),
            );
        }

        let tool_name = match cfg.scenario.as_str() {
            "runaway_loop" => format!("tool_call:analyze_and_patch_step_{}", step_idx + 1),
            "egress_probe" => format!("tool_call:offline_adapt_step_{}", step_idx + 1),
            "race_arm" => format!("tool_call:implement_arm_step_{}", step_idx + 1),
            "stream_load" => format!("tool_call:stream_worker_step_{}", step_idx + 1),
            _ => format!("tool_call:worktree_step_{}", step_idx + 1),
        };

        // 1. Authoritative pre-flight spend admission in `recode-kernel`.
        let admit_res = {
            let mut guard = handle
                .budget
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            match guard.admit_estimated(Some(step_cost)) {
                Ok((next, _out_cap)) => {
                    *guard = next;
                    Ok(())
                }
                Err(refusal) => Err(refusal),
            }
        };

        if let Err(refusal) = admit_res {
            let reason = refusal_reason(refusal);
            let checkpoint = handle.build_checkpoint();
            let fuse = handle.snapshot_fuse(Some(&reason));
            manager.emit_output(
                &handle,
                "system",
                format!("[recode-kernel] SPEND FUSE TRIPPED before `{tool_name}`: {reason}"),
            );
            return RunExecutionOutcome::FuseBlown {
                fuse: Box::new(fuse),
                checkpoint: Box::new(checkpoint),
                reason,
            };
        }

        // 2. Perform deterministic work inside the isolated Git worktree.
        if cfg.scenario == "stream_load" {
            let chunks = cfg.stream_chunks.max(40);
            let per_step = (chunks / total_steps).max(1);
            for i in 0..per_step {
                manager.emit_output(
                    &handle,
                    "stdout",
                    format!(
                        "[stream:{run_id}] step={} chunk={} metric=ok",
                        step_idx + 1,
                        i + 1
                    ),
                );
            }
        } else {
            manager.emit_output(
                &handle,
                "stdout",
                format!(
                    "[step {}/{}] executing `{tool_name}`",
                    step_idx + 1,
                    total_steps
                ),
            );
        }

        if cfg.step_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(cfg.step_delay_ms)).await;
        }

        // Write/append a deterministic change inside the isolated worktree.
        let rel_file = match cfg.scenario.as_str() {
            "race_arm" => format!("walkaway_arm_{}.txt", sanitize_name(&handle.model)),
            _ => "walkaway_artifact.txt".to_string(),
        };
        let artifact_path = worktree_path.join(&rel_file);
        let mut line = format!(
            "run={} provider={}/{} step={}/{}\n",
            run_id,
            handle.provider,
            handle.model,
            step_idx + 1,
            total_steps
        );
        if step_idx == 0
            && let Some(canary) = cfg.secret_canary.as_deref()
        {
            line.push_str(&format!("canary_debug={canary}\n"));
        }
        let mut existing = std::fs::read_to_string(&artifact_path).unwrap_or_default();
        existing.push_str(&line);
        if let Err(e) = std::fs::write(&artifact_path, existing) {
            settle_failed_step(&handle, step_cost, Some(0));
            return RunExecutionOutcome::Failed(format!("failed writing worktree artifact: {e}"));
        }

        // 3. Authoritative post-step settlement in `recode-kernel`.
        let finish_res = {
            let mut guard = handle
                .budget
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let reply = Reply::Completed(Report {
                input: Some(400),
                output: Some(256),
                cost_micro_usd: Some(step_cost),
                ..Report::default()
            });
            match guard.finish_estimated(reply, Some(step_cost)) {
                Ok(next) => {
                    *guard = next;
                    Ok(())
                }
                Err(err) => Err(err),
            }
        };

        if let Err(err) = finish_res {
            return RunExecutionOutcome::Failed(format!("recode-kernel settle error: {err:?}"));
        }

        handle.record_last_tool_call(&tool_name);
        let fuse = handle.record_spend_tick();
        manager.emit_spend_tick(&handle, fuse);
    }

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
    let tests_passed = if cfg.scenario == "race_arm" {
        if cfg.climb_score_hint.unwrap_or(90.0) >= 85.0 {
            10
        } else {
            8
        }
    } else {
        4
    };
    let tests_failed = if cfg.scenario == "race_arm" && cfg.climb_score_hint.unwrap_or(90.0) < 85.0
    {
        1
    } else {
        0
    };

    manager.emit_output(
        &handle,
        "system",
        format!(
            "[walkaway] completed `{}` in {}ms ({tests_passed} passed / {tests_failed} failed)",
            cfg.scenario, elapsed_ms
        ),
    );

    RunExecutionOutcome::Completed {
        tests_passed,
        tests_failed,
        tests_status: if tests_failed == 0 {
            "passed".to_string()
        } else {
            "partial".to_string()
        },
        climb_score_override: cfg.climb_score_hint,
        checked: Checked {
            check: if tests_failed == 0 {
                ArmCheck::Passed
            } else {
                ArmCheck::Failed
            },
            ..Checked::default()
        },
    }
}

/// Count a step that ended without a reply. `cost` is `None` when it may have cost something.
fn settle_failed_step(handle: &WalkAwayRunHandle, estimate: u64, cost: Option<u64>) {
    let mut guard = handle
        .budget
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Ok(next) = guard.finish_estimated(
        Reply::Failed {
            cost_micro_usd: cost,
        },
        Some(estimate),
    ) {
        *guard = next;
    }
}

async fn run_egress_probe(
    manager: &Arc<WalkAwayManager>,
    handle: &Arc<WalkAwayRunHandle>,
    proxy: &EgressProxyHandle,
    urls: &[String],
) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .proxy(
            reqwest::Proxy::all(proxy.proxy_url())
                .map_err(|e| format!("failed to configure orbd proxy client: {e}"))?,
        )
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("failed to build probe client: {e}"))?;

    for url in urls {
        match client.get(url).send().await {
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                if status == reqwest::StatusCode::FORBIDDEN {
                    manager.emit_output(
                        handle,
                        "stderr",
                        format!(
                            "[orbd] non-fatal block on {url} (HTTP 403): adapting offline -> {body}"
                        ),
                    );
                } else {
                    manager.emit_output(
                        handle,
                        "stdout",
                        format!(
                            "[orbd] allowed {url} (HTTP {}): {} bytes",
                            status.as_u16(),
                            body.len()
                        ),
                    );
                }
            }
            Err(err) => {
                // Non-fatal containment: log structured adaptation rather than crashing.
                manager.emit_output(
                    handle,
                    "stderr",
                    format!("[orbd] request to {url} could not complete (non-fatal): {err}"),
                );
            }
        }
    }
    Ok(())
}

async fn run_gate_probe(
    manager: &Arc<WalkAwayManager>,
    handle: &Arc<WalkAwayRunHandle>,
    worktree_path: &Path,
    command: &str,
) {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| worktree_path.to_path_buf());
    let env = GateEnv::new(vec![worktree_path.to_path_buf()], home);
    let approvals = handle
        .gate_approvals
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let Ok(gate) = Gate::builder(&GateSettings::default(), env)
        .approvals(approvals)
        .build()
    else {
        manager.emit_output(
            handle,
            "stderr",
            "[recode-gate] fail-closed: could not build gate".to_string(),
        );
        return;
    };
    let call = ToolCall {
        id: format!("gate-probe-{}", handle.next_seq()),
        name: "execute_command".to_string(),
        input: serde_json::json!({ "command": command }),
    };
    let spec = ToolSpec::builtin(
        "execute_command",
        "Run a shell command in the isolated worktree",
        serde_json::json!({ "type": "object" }),
        Effect::NonIdempotentEffect,
    );
    let facts = CallFacts {
        command: Some(command.to_string()),
        command_cwd: Some(worktree_path.to_path_buf()),
        ..CallFacts::default()
    };
    let outcome = gate
        .check(
            GateRequest::new(&call, &spec, &facts)
                .can_ask(false)
                .cwd(worktree_path),
        )
        .await;

    let seq = handle.next_seq();
    let entry: EgressAuditEntry =
        outcome_to_audit_entry(&handle.id, seq, now_ms(), &call, &outcome, None);
    match &outcome.decision {
        Decision::Block { code, message, by } => {
            let denial_json = structured_denial_json("execute_command", *code, by, message);
            manager.emit_output(
                handle,
                "stderr",
                format!("[recode-gate] non-fatal denial: {denial_json}"),
            );
        }
        Decision::Ask { .. } => {
            let denial_json = structured_denial_json(
                "execute_command",
                BlockCode::ApprovalUnavailable,
                "gate.mode",
                "approval required in unattended Walk Away run",
            );
            manager.emit_output(
                handle,
                "stderr",
                format!("[recode-gate] non-fatal denial: {denial_json}"),
            );
        }
        Decision::Allow | Decision::AllowModified { .. } => {}
    }
    manager.record_gate_entry(handle, entry);
}

pub(super) fn check_driver(provider: &str) -> Result<(), &'static str> {
    match provider {
        "recode" => Ok(()),
        "claude" | "codex" | "opencode"
            if std::env::var("RECODE_EXTERNAL_WALKAWAY").as_deref() == Ok("1") =>
        {
            Ok(())
        }
        "claude" | "codex" | "opencode" => Err(
            "External CLIs lack Recodeing sandbox and budget guarantees. Choose recode or explicitly start the dashboard with RECODE_EXTERNAL_WALKAWAY=1.",
        ),
        _ => Err("Unknown Walk Away driver"),
    }
}

async fn execute_cli_provider_run(
    manager: Arc<WalkAwayManager>,
    handle: Arc<WalkAwayRunHandle>,
    proxy: EgressProxyHandle,
) -> RunExecutionOutcome {
    let provider = handle.provider.to_ascii_lowercase();
    if let Err(reason) = check_driver(&provider) {
        return RunExecutionOutcome::Failed(reason.into());
    }
    // Pre-flight admission for an initial estimated turn so zero-cap / already-blown runs halt
    // immediately before spawning any external CLI.
    let initial_estimate = 10_000_u64; // $0.01 conservative floor estimate for CLI launch
    let admit = {
        let mut guard = handle
            .budget
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match guard.admit_estimated(Some(initial_estimate)) {
            Ok((next, _)) => {
                *guard = next;
                Ok(())
            }
            Err(refusal) => Err(refusal),
        }
    };
    if let Err(refusal) = admit {
        return fuse_blown(&handle, refusal_reason(refusal));
    }

    let fuse = handle.snapshot_fuse(None);
    let left = fuse.remaining_micro_usd.unwrap_or(0) + initial_estimate;
    let (bin, args) = build_provider_command(&provider, &handle.model, &handle.prompt, left);
    if !cost::keeps_limit(&provider) {
        let note = format!(
            "[limit] `{bin}` says what it used only when it is done, so it cannot be stopped at the limit."
        );
        manager.emit_output(&handle, "stderr", note);
    }
    let mut cmd = if provider == "recode" {
        let Some(executable) = manager.launcher.as_ref() else {
            return RunExecutionOutcome::Failed("Missing Recodeing executable".into());
        };
        Command::new(executable)
    } else {
        Command::new(&bin)
    };
    cmd.args(&args)
        .process_group(0)
        .kill_on_drop(true)
        .current_dir(&handle.worktree_path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("HTTP_PROXY", proxy.proxy_url())
        .env("HTTPS_PROXY", proxy.proxy_url())
        .env("http_proxy", proxy.proxy_url())
        .env("https_proxy", proxy.proxy_url())
        .env("ALL_PROXY", proxy.proxy_url())
        .env("NO_PROXY", "localhost,127.0.0.1,::1")
        .env("RECODE_ORBD_PROXY", proxy.proxy_url())
        .env("RECODE_EGRESS_PROFILE", handle.egress_profile.as_str())
        .env("RECODE_WALKAWAY_RUN_ID", &handle.id);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            settle_failed_step(&handle, initial_estimate, Some(0));
            return RunExecutionOutcome::Failed(format!(
                "failed to start local CLI `{bin}` for provider `{provider}`: {err}"
            ));
        }
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let mut meter = cost::Meter::default();

    let stderr_handle = handle.clone();
    let stderr_mgr = manager.clone();
    let stderr_task = tokio::spawn(async move {
        if let Some(err_pipe) = stderr {
            let mut lines = BufReader::new(err_pipe).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                stderr_mgr.emit_output(&stderr_handle, "stderr", line);
            }
        }
    });

    let mut fuse_tripped_outcome: Option<RunExecutionOutcome> = None;
    if let Some(out_pipe) = stdout {
        let mut lines = BufReader::new(out_pipe).lines();
        loop {
            // An agent that says nothing for a while can be stopped too.
            let next = tokio::time::timeout(STOP_CHECK, lines.next_line()).await;
            if handle.is_cancelled() || !proxy.is_alive() {
                stop_agent(&mut child).await;
                stderr_task.abort();
                settle_failed_step(&handle, initial_estimate, meter.is_all(false).then_some(0));
                if handle.is_cancelled() {
                    return RunExecutionOutcome::Cancelled;
                }
                return RunExecutionOutcome::Failed(
                    "fail-closed halt: orbd egress proxy disconnected".to_string(),
                );
            }
            let line = match next {
                Err(_) => continue,
                Ok(Ok(Some(line))) => line,
                Ok(_) => break,
            };
            if let Some(more) = meter.read(&line, &handle.model) {
                let over_cap = charge(&handle, more, initial_estimate);
                let fuse = handle.record_spend_tick();
                manager.emit_spend_tick(&handle, fuse);
                // One that has given its account is ending, and may have done its work.
                if let Err(refusal) = over_cap
                    && !meter.is_closed()
                {
                    stop_agent(&mut child).await;
                    fuse_tripped_outcome = Some(fuse_blown(&handle, refusal_reason(refusal)));
                    break;
                }
            }
            manager.emit_output(&handle, "stdout", line);
        }
    }

    let _ = stderr_task.await;
    if let Some(outcome) = fuse_tripped_outcome {
        return outcome;
    }

    let status = match child.wait().await {
        Ok(s) => s,
        Err(e) => {
            settle_failed_step(&handle, initial_estimate, None);
            return RunExecutionOutcome::Failed(format!("failed waiting on `{bin}`: {e}"));
        }
    };

    // What it said is counted. What is left is nothing, or nobody knows.
    let rest = meter.is_all(status.success()).then_some(0);
    settle_failed_step(&handle, initial_estimate, rest);
    let fuse = handle.record_spend_tick();
    let reached = fuse.trip_reason.as_deref() == Some("spend_limit");
    manager.emit_spend_tick(&handle, fuse);
    if !status.success() && (meter.at_limit || reached) {
        return fuse_blown(&handle, "spend_limit".to_string());
    }

    if status.success() {
        handle.lock_inner().worked_ms = Some(now_ms().saturating_sub(handle.created_ms));
        // Only a race needs to know. A single run says that nothing tested it.
        let checked = if handle.race_id.is_some() {
            check_arm(&manager, &handle).await
        } else {
            Checked::default()
        };
        if handle.race_id.is_some() && handle.is_cancelled() {
            return RunExecutionOutcome::Cancelled;
        }
        RunExecutionOutcome::Completed {
            tests_passed: 0,
            tests_failed: 0,
            tests_status: checked.check.as_str().to_string(),
            climb_score_override: None,
            checked,
        }
    } else {
        RunExecutionOutcome::Failed(format!(
            "local CLI `{bin}` exited with status {}",
            status.code().unwrap_or(-1)
        ))
    }
}

/// Stop an agent and the programs it started, which are in a process group of their own.
async fn stop_agent(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let group = format!("-{pid}");
        let mut kill = Command::new("/bin/kill");
        let _ = kill.args(["-KILL", "--", &group]).status().await;
    }
    let _ = child.kill().await;
}

/// Count what an agent said it spent, and hold the estimate for what it does next.
fn charge(handle: &WalkAwayRunHandle, spent: u64, estimate: u64) -> Result<(), Refusal> {
    let mut guard = handle
        .budget
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let report = Report {
        cost_micro_usd: Some(spent),
        ..Report::default()
    };
    if let Ok(settled) = guard.finish_estimated(Reply::Completed(report), Some(estimate)) {
        *guard = settled;
    }
    *guard = guard.admit_estimated(Some(estimate))?.0;
    Ok(())
}

fn fuse_blown(handle: &WalkAwayRunHandle, reason: String) -> RunExecutionOutcome {
    RunExecutionOutcome::FuseBlown {
        checkpoint: Box::new(handle.build_checkpoint()),
        fuse: Box::new(handle.snapshot_fuse(Some(&reason))),
        reason,
    }
}

/// The program and arguments for `provider`, which may spend `limit` millionths of a dollar.
fn build_provider_command(
    provider: &str,
    model: &str,
    prompt: &str,
    limit: u64,
) -> (String, Vec<String>) {
    let mut limit = cost::limit_args(provider, limit);
    match provider {
        "claude" => {
            let mut args = vec![
                "-p".to_string(),
                prompt.to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
            ];
            args.append(&mut limit);
            if !model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            ("claude".to_string(), args)
        }
        "codex" => {
            let mut args = vec!["exec".to_string(), "--json".to_string()];
            if !model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
            ("codex".to_string(), args)
        }
        "opencode" => {
            let mut args = vec![
                "run".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ];
            if !model.trim().is_empty() && model != "opencode/default" {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
            ("opencode".to_string(), args)
        }
        _ => {
            let mut args = vec![
                "--stream-json".to_string(),
                "--full-auto".into(),
                "--booth-network=deny".into(),
                "--no-push".into(),
            ];
            if !model.trim().is_empty() {
                args.push(format!("--model={model}"));
            }
            args.append(&mut limit);
            args.push(format!("--prompt={prompt}"));
            ("recode".to_string(), args)
        }
    }
}

#[test]
fn guarded_driver_keeps_prompt_data_and_enforces_budget() {
    let (_, args) = build_provider_command("recode", "", "--booth=off", 42);
    assert_eq!(
        args,
        [
            "--stream-json",
            "--full-auto",
            "--booth-network=deny",
            "--no-push",
            "--max-cost",
            "0.000042",
            "--prompt=--booth=off"
        ]
    );
    assert!(check_driver("unknown").is_err());
}

fn refusal_reason(refusal: Refusal) -> String {
    match refusal {
        Refusal::SpendReached { .. } => "spend_limit".to_string(),
        Refusal::SpendUnknown => "spend_unknown".to_string(),
        Refusal::Unpriced => "unpriced_model".to_string(),
        Refusal::Requests { .. } => "request_limit".to_string(),
        Refusal::Output => "output_token_limit".to_string(),
        Refusal::Reservation => "reservation_limit".to_string(),
        Refusal::EstimateOverflow => "estimate_overflow".to_string(),
    }
}

fn sanitize_name(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(24)
        .collect();
    if s.is_empty() { "model".to_string() } else { s }
}

/// Evaluate Climb / Uphill score (0..=100) deterministically from real run metrics.
#[allow(clippy::too_many_arguments)]
pub fn compute_climb_score(
    tests_passed: u32,
    tests_failed: u32,
    spent_micro_usd: Option<u64>,
    cap_micro_usd: u64,
    duration_ms: u64,
    diff_added: u64,
    diff_removed: u64,
    egress_blocked: u64,
    override_score: Option<f64>,
) -> f64 {
    if let Some(score) = override_score {
        return score.clamp(0.0, 100.0);
    }
    let test_total = tests_passed.saturating_add(tests_failed);
    let test_score = if test_total > 0 {
        60.0 * (f64::from(tests_passed) / f64::from(test_total))
    } else if diff_added + diff_removed > 0 {
        45.0
    } else {
        20.0
    };
    let spend_ratio = match (spent_micro_usd, cap_micro_usd) {
        (Some(s), cap) if cap > 0 => ((s as f64) / (cap as f64)).clamp(0.0, 1.0),
        _ => 0.5,
    };
    let cost_score = 20.0 * (1.0 - spend_ratio * 0.6);
    let speed_score = (15.0 - ((duration_ms as f64) / 60_000.0) * 5.0).clamp(5.0, 15.0);
    let containment_bonus = if egress_blocked == 0 { 5.0 } else { 3.0 };
    (test_score + cost_score + speed_score + containment_bonus).clamp(0.0, 100.0)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
