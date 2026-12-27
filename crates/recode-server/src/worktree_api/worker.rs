//! The `recode` process that works on a thread, and the one that reviews its diff.

use super::{MAX_OUTPUT_BYTES, TASK_TIMEOUT, WorkerExecConfig, bounded_tail};
use crate::run_access::Access;
use crate::stop_signal::StopSignal;
use recode_gate::programs::{self, RunError};
use recode_tape::preference::{ReviewFinding, truncate_utf8_bytes};
use recode_tape::redact::redact_string;
use std::path::Path;
use tokio::process::Command;

/// Permission arguments for a background thread's `recode -x` child.
///
/// Both are always passed explicitly, so a thread never depends on the CLI's default. A thread
/// has no terminal to ask in and `--gate ask` would refuse every edit, so the guarded tiers map
/// to `workspace`: edits stay inside the thread's own worktree. Only Full Access maps to `free`.
/// An unknown value is treated as guarded, never as free.
pub(crate) fn thread_permission_args(gate_mode: &str, booth: &str) -> [&'static str; 4] {
    let gate = if gate_mode == "free" {
        "free"
    } else {
        "workspace"
    };
    let booth = match booth {
        "off" => "off",
        "auto" => "auto",
        _ => "required",
    };
    ["--gate", gate, "--booth", booth]
}

pub(super) fn has_live_api_key() -> bool {
    recode_ext::secrets::ALLOWED_SECRET_KEYS
        .iter()
        .any(|k| *k != "LOCAL_API_KEY" && std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
}

pub(super) async fn execute_worker_command(
    cfg: WorkerExecConfig<'_>,
) -> Result<(bool, Option<i32>, String), String> {
    // A thread has several workers one after another, and some of them wait for others to end.
    if cfg.stop.is_stopped() {
        return Err("Stopped by user".to_string());
    }
    let mut cmd = Command::new(cfg.exe);
    cmd.current_dir(cfg.work_dir);
    cmd.args([
        "-x",
        cfg.prompt,
        "--no-save",
        "--max-requests",
        cfg.max_requests,
        "--verify-before-done",
    ]);
    cmd.args(cfg.access.args());
    if let Some(p) = cfg.provider.filter(|s| !s.trim().is_empty()) {
        cmd.args(["--provider", p]);
    }
    if let Some(m) = cfg.model.filter(|s| !s.trim().is_empty()) {
        cmd.args(["--model", m]);
    }
    match programs::output_unless(&mut cmd, cfg.stop.stopped(), TASK_TIMEOUT).await {
        Ok(Some(out)) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            Ok((
                out.status.success(),
                out.status.code(),
                bounded_tail(combined.trim(), MAX_OUTPUT_BYTES),
            ))
        }
        Ok(None) => Err("Stopped by user".to_string()),
        Err(RunError::Timeout { .. }) => Err(format!(
            "Worker timed out after {}s",
            TASK_TIMEOUT.as_secs()
        )),
        Err(RunError::Spawn { reason, .. }) => Err(format!("Failed to launch worker: {reason}")),
        Err(RunError::Io { reason, .. }) => Err(format!("Worker execution error: {reason}")),
    }
}

/// What a model finds in `diff`. An `Err` says why it was not reviewed.
pub(super) async fn run_adversarial_llm_review(
    exe: &Path,
    work_dir: &Path,
    diff: &str,
    provider: Option<&str>,
    model: Option<&str>,
    access: &Access,
    stop: &StopSignal,
) -> Result<Vec<ReviewFinding>, String> {
    let diff_excerpt = truncate_utf8_bytes(diff, 6 * 1024);
    if diff_excerpt.trim().is_empty() {
        return Ok(Vec::new());
    }
    let review_prompt = format!(
        "You are an adversarial code reviewer. Inspect ONLY this git diff for concrete bugs, regressions, edge-case crashes, or security issues.\n\
        If clean, reply `CLEAN`.\n\
        Otherwise emit one line per bug formatted strictly as: `FINDING|<severity>|<path>|<title>|<detail>`.\n\n\
        ```diff\n{diff_excerpt}\n```"
    );
    let (ok, _, text) = execute_worker_command(WorkerExecConfig {
        exe,
        work_dir,
        prompt: &review_prompt,
        access: access.and(&Access::new("ask", "off")),
        provider,
        model,
        max_requests: "2",
        stop,
    })
    .await?;
    if !ok {
        return Err(format!("The reviewer failed: {}", bounded_tail(&text, 512)));
    }
    let findings = findings_in(&text);
    let mut words = text.split(|character: char| !character.is_alphanumeric());
    if findings.is_empty() && !words.any(|word| word.eq_ignore_ascii_case("clean")) {
        return Err("The reviewer's answer has neither a finding nor `CLEAN`.".to_string());
    }
    Ok(findings)
}

fn findings_in(text: &str) -> Vec<ReviewFinding> {
    let mut findings = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("FINDING|") {
            let parts: Vec<&str> = rest.splitn(4, '|').collect();
            if parts.len() == 4 {
                let sev = match parts[0].trim().to_ascii_lowercase().as_str() {
                    "security" => "security",
                    "warning" => "warning",
                    _ => "bug",
                };
                findings.push(ReviewFinding {
                    severity: sev.to_string(),
                    path: parts[1].trim().to_string(),
                    line: None,
                    title: truncate_utf8_bytes(parts[2].trim(), 96),
                    detail: truncate_utf8_bytes(&redact_string(parts[3].trim()).0, 240),
                });
                if findings.len() >= 8 {
                    break;
                }
            }
        }
    }
    findings
}
