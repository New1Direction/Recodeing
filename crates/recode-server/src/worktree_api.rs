//! Async Verified PR Inbox & Parallel Worktree Command Center (`/api/threads`).
//!
//! Spawns isolated Git worktree coding agents supporting `single`, Speculative Verified
//! `cascade`, and parallel `best_of_n` execution strategies, runs a 3-stage verification +
//! adversarial diff hygiene gate, captures DPO/GRPO preference pairs, and offers one-click
//! `Merge to Main`, `Reject`, `Re-Verify`, `Open PR`, and Batch Queue actions.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_tape::preference::{
    CandidateTrace, PREFERENCE_SCHEMA, PreferencePair, ReviewFinding, append_preference_pair,
    audit_diff_hygiene, count_critical_findings, detect_repo_verify_command, make_pair_id,
    rank_candidates, repo_fingerprint_for, resolve_preferences_dir, truncate_utf8_bytes,
};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::{Notify, Semaphore};

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_THREADS: usize = 24;
const MAX_BATCH_TASKS: usize = 8;
const MAX_OUTPUT_BYTES: usize = 16 * 1024;
const TASK_TIMEOUT: Duration = Duration::from_secs(180);
const VERIFY_TIMEOUT: Duration = Duration::from_secs(90);

/// Summary of one solver candidate attempt inside a Verified Inbox thread.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct AttemptSummary {
    pub(crate) label: String,
    pub(crate) model: String,
    pub(crate) verify_ok: bool,
    pub(crate) verify_exit_code: Option<i32>,
    pub(crate) diff_files: u64,
    pub(crate) diff_added: u64,
    pub(crate) diff_removed: u64,
    pub(crate) elapsed_ms: u64,
    pub(crate) winner: bool,
    pub(crate) critical_findings: usize,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WorktreeThread {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) prompt: String,
    pub(crate) branch: String,
    pub(crate) worktree_path: String,
    pub(crate) isolated_worktree: bool,
    pub(crate) status: String,
    pub(crate) model: String,
    pub(crate) mode: String,
    pub(crate) strategy: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) verify_command: Option<String>,
    pub(crate) verify_status: String,
    pub(crate) verify_output: String,
    pub(crate) review_status: String,
    pub(crate) review_findings: Vec<ReviewFinding>,
    pub(crate) attempts: Vec<AttemptSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) human_verdict: Option<String>,
    pub(crate) preference_pairs_recorded: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) base_commit: Option<String>,
    pub(crate) created_at_ms: u64,
    pub(crate) updated_at_ms: u64,
    pub(crate) diff_added: u64,
    pub(crate) diff_removed: u64,
    pub(crate) diff_files: u64,
    pub(crate) output_tail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

struct TaskControl {
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

#[derive(Default)]
pub(crate) struct WorktreeManager {
    threads: Mutex<Vec<WorktreeThread>>,
    controls: Mutex<HashMap<String, TaskControl>>,
    /// Retained full candidate traces per thread for human Merge/Reject preference capture.
    candidate_traces: Mutex<HashMap<String, Vec<CandidateTrace>>>,
}

impl WorktreeManager {
    pub(crate) fn cancel_all(&self) {
        if let Ok(mut ctrls) = self.controls.lock() {
            for (_, ctrl) in ctrls.drain() {
                ctrl.cancelled.store(true, Ordering::SeqCst);
                ctrl.cancel_notify.notify_waiters();
            }
        }
    }

    fn snapshot(&self) -> Vec<WorktreeThread> {
        self.threads.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct CreateThreadRequest {
    prompt: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default = "default_true")]
    isolated_worktree: bool,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    verify_command: Option<String>,
    #[serde(default)]
    fast_model: Option<String>,
    #[serde(default)]
    strong_model: Option<String>,
    #[serde(default)]
    candidates: Option<u8>,
    #[serde(default)]
    adversarial_review: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct BatchThreadsRequest {
    tasks: Vec<String>,
    #[serde(default = "default_true")]
    isolated_worktree: bool,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    verify_command: Option<String>,
    #[serde(default)]
    adversarial_review: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct RejectThreadRequest {
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    cleanup: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct VerifyThreadRequest {
    #[serde(default)]
    verify_command: Option<String>,
}

fn default_true() -> bool {
    true
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn random_short_id() -> String {
    let mut buf = [0_u8; 4];
    let _ = getrandom::fill(&mut buf);
    hex::encode(buf)
}

fn normalize_strategy(raw: Option<&str>) -> String {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("cascade") => "cascade".to_string(),
        Some("best_of_n" | "best-of-n" | "bestofn") => "best_of_n".to_string(),
        _ => "single".to_string(),
    }
}

fn resolve_server_pref_dir(state: &Shared) -> Option<PathBuf> {
    if state.dirs_override.is_some() {
        return state.resolve_dirs().map(|d| d.data.join("preferences"));
    }
    state
        .resolve_dirs()
        .map(|d| resolve_preferences_dir(&d.data))
}

fn slugify_branch(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "task".to_string()
    } else {
        trimmed
    }
}

fn derive_title(prompt: &str) -> String {
    let first_line = prompt.lines().next().unwrap_or("").trim();
    let mut chars = first_line.chars();
    let head: String = chars.by_ref().take(64).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else if head.is_empty() {
        "Untitled thread".to_string()
    } else {
        head
    }
}

fn bounded_tail(input: &str, max_bytes: usize) -> String {
    let clean = redact_string(input).0;
    if clean.len() <= max_bytes {
        return clean;
    }
    let mut start = clean.len() - max_bytes;
    while start < clean.len() && !clean.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &clean[start..])
}

async fn is_git_repo(dir: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn read_git_head(dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if out.status.success() {
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !sha.is_empty() {
            return Some(sha);
        }
    }
    None
}

async fn read_diff_shortstat(dir: &Path) -> (u64, u64, u64) {
    let Ok(out) = Command::new("git")
        .args(["diff", "--shortstat"])
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
    else {
        return (0, 0, 0);
    };
    if !out.status.success() {
        return (0, 0, 0);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut files = 0_u64;
    let mut added = 0_u64;
    let mut removed = 0_u64;
    for part in text.split(',') {
        let p = part.trim();
        let num = p
            .split_whitespace()
            .next()
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0);
        if p.contains("file") {
            files = num;
        } else if p.contains("insertion") {
            added = num;
        } else if p.contains("deletion") {
            removed = num;
        }
    }
    (files, added, removed)
}

async fn read_worktree_diff_detail(
    dir: &Path,
    base_commit: Option<&str>,
) -> (Vec<String>, String, u64, u64, u64) {
    if !dir.is_dir() || !is_git_repo(dir).await {
        return (Vec::new(), String::new(), 0, 0, 0);
    }
    let base_ref = base_commit.unwrap_or("HEAD");
    let status_out = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await;
    let mut changed = BTreeSet::new();
    if let Ok(o) = status_out
        && o.status.success()
    {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            if let Some(rel) = line.get(3..) {
                let cleaned = rel.trim().trim_matches('"');
                if !cleaned.is_empty() {
                    changed.insert(cleaned.to_string());
                }
            }
        }
    }
    let names_out = Command::new("git")
        .args(["diff", "--name-only", base_ref])
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await;
    if let Ok(o) = names_out
        && o.status.success()
    {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                changed.insert(trimmed.to_string());
            }
        }
    }
    let diff_out = Command::new("git")
        .args(["diff", base_ref])
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await;
    let diff = diff_out
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let mut added = 0u64;
    let mut removed = 0u64;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++ ") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            removed += 1;
        }
    }
    let changed_vec: Vec<String> = changed.into_iter().collect();
    let files = changed_vec.len() as u64;
    (changed_vec, diff, files, added, removed)
}

/// Permission arguments for a background thread's `recode -x` child.
///
/// Both are always passed explicitly, so a thread never depends on the CLI's default (`ask` and
/// `required` since v0.9.0, which a run with no terminal would turn into refused edits). A thread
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

fn has_live_api_key() -> bool {
    recode_ext::secrets::ALLOWED_SECRET_KEYS
        .iter()
        .any(|k| *k != "LOCAL_API_KEY" && std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
}

fn update_thread_record(
    manager: &WorktreeManager,
    id: &str,
    mutate: impl FnOnce(&mut WorktreeThread),
) {
    if let Ok(mut list) = manager.threads.lock()
        && let Some(item) = list.iter_mut().find(|t| t.id == id)
    {
        mutate(item);
        item.updated_at_ms = now_ms();
    }
}

async fn run_verify_step(
    dir: &Path,
    explicit_cmd: Option<&str>,
    changed_files: &[String],
    cancel_notify: Option<&Notify>,
) -> (String, Option<i32>, String, String) {
    let cmd_opt = explicit_cmd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| detect_repo_verify_command(dir, changed_files));
    let Some(cmd_text) = cmd_opt else {
        return (
            "skipped".to_string(),
            None,
            "No verify command specified or auto-detected.".to_string(),
            String::new(),
        );
    };

    let mut cmd = Command::new("sh");
    cmd.args(["-lc", &cmd_text])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(child) = cmd.spawn() else {
        return (
            "failed".to_string(),
            None,
            format!("Failed to launch verify command `{cmd_text}`."),
            cmd_text,
        );
    };

    let res = if let Some(notify) = cancel_notify {
        tokio::select! {
            r = tokio::time::timeout(VERIFY_TIMEOUT, child.wait_with_output()) => Some(r),
            _ = notify.notified() => None,
        }
    } else {
        Some(tokio::time::timeout(VERIFY_TIMEOUT, child.wait_with_output()).await)
    };

    match res {
        None => (
            "failed".to_string(),
            None,
            "Verification cancelled.".to_string(),
            cmd_text,
        ),
        Some(Ok(Ok(out))) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
                (false, false) => format!("{}\n{}", stdout.trim(), stderr.trim()),
                (false, true) => stdout.trim().to_string(),
                (true, false) => stderr.trim().to_string(),
                (true, true) => "Command exited with no output.".to_string(),
            };
            let clean = bounded_tail(&combined, 8 * 1024);
            let status = if out.status.success() {
                "passed"
            } else {
                "failed"
            };
            (status.to_string(), out.status.code(), clean, cmd_text)
        }
        Some(Ok(Err(err))) => (
            "failed".to_string(),
            None,
            format!("Verify process error: {err}"),
            cmd_text,
        ),
        Some(Err(_)) => (
            "failed".to_string(),
            None,
            format!("Verify timed out after {}s.", VERIFY_TIMEOUT.as_secs()),
            cmd_text,
        ),
    }
}

struct WorkerExecConfig<'a> {
    exe: &'a Path,
    work_dir: &'a Path,
    prompt: &'a str,
    gate_mode: &'a str,
    booth: &'a str,
    provider: Option<&'a str>,
    model: Option<&'a str>,
    max_requests: &'a str,
    cancel_notify: &'a Notify,
}

async fn execute_worker_command(
    cfg: WorkerExecConfig<'_>,
) -> Result<(bool, Option<i32>, String), String> {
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
    cmd.args(thread_permission_args(cfg.gate_mode, cfg.booth));
    if let Some(p) = cfg.provider.filter(|s| !s.trim().is_empty()) {
        cmd.args(["--provider", p]);
    }
    if let Some(m) = cfg.model.filter(|s| !s.trim().is_empty()) {
        cmd.args(["--model", m]);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|err| format!("Failed to launch worker: {err}"))?;
    let wait_res = tokio::select! {
        res = tokio::time::timeout(TASK_TIMEOUT, child.wait_with_output()) => Some(res),
        _ = cfg.cancel_notify.notified() => None,
    };
    let Some(wait_out) = wait_res else {
        return Err("Stopped by user".to_string());
    };
    match wait_out {
        Ok(Ok(out)) => {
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
        Ok(Err(err)) => Err(format!("Worker execution error: {err}")),
        Err(_) => Err(format!(
            "Worker timed out after {}s",
            TASK_TIMEOUT.as_secs()
        )),
    }
}

async fn run_adversarial_llm_review(
    exe: &Path,
    work_dir: &Path,
    diff: &str,
    provider: Option<&str>,
    model: Option<&str>,
    cancel_notify: &Notify,
) -> Vec<ReviewFinding> {
    let diff_excerpt = truncate_utf8_bytes(diff, 6 * 1024);
    if diff_excerpt.trim().is_empty() {
        return Vec::new();
    }
    let review_prompt = format!(
        "You are an adversarial code reviewer. Inspect ONLY this git diff for concrete bugs, regressions, edge-case crashes, or security issues.\n\
        If clean, reply `CLEAN`.\n\
        Otherwise emit one line per bug formatted strictly as: `FINDING|<severity>|<path>|<title>|<detail>`.\n\n\
        ```diff\n{diff_excerpt}\n```"
    );
    let Ok((ok, _, text)) = execute_worker_command(WorkerExecConfig {
        exe,
        work_dir,
        prompt: &review_prompt,
        gate_mode: "ask",
        booth: "off",
        provider,
        model,
        max_requests: "2",
        cancel_notify,
    })
    .await
    else {
        return Vec::new();
    };
    if !ok {
        return Vec::new();
    }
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

async fn apply_worktree_branch_snapshot(
    target_wt: &Path,
    source_wt: &Path,
    source_branch: &str,
    base_commit: &str,
) -> bool {
    let _ = Command::new("git")
        .args(["add", "-A"])
        .current_dir(source_wt)
        .status()
        .await;
    let _ = Command::new("git")
        .args([
            "-c",
            "user.name=Recodeing",
            "-c",
            "user.email=recode@local",
            "commit",
            "-m",
            "solver candidate snapshot",
        ])
        .current_dir(source_wt)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;

    let reset_ok = Command::new("git")
        .args(["reset", "--hard", base_commit])
        .current_dir(target_wt)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success());
    let _ = Command::new("git")
        .args(["clean", "-fd"])
        .current_dir(target_wt)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    if !reset_ok {
        return false;
    }
    Command::new("git")
        .args(["merge", "--ff-only", source_branch])
        .current_dir(target_wt)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn cleanup_temp_worktree(project: &Path, wt_dir: &Path, branch: &str) {
    let _ = Command::new("git")
        .args(["worktree", "remove", "--force", &wt_dir.to_string_lossy()])
        .current_dir(project)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    if branch.starts_with("recode/") {
        let _ = Command::new("git")
            .args(["branch", "-D", branch])
            .current_dir(project)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

struct ThreadRunContext {
    manager: Arc<WorktreeManager>,
    id: String,
    prompt: String,
    project_root: PathBuf,
    work_dir: PathBuf,
    branch: String,
    isolated_worktree: bool,
    base_commit: Option<String>,
    live_mode: bool,
    gate_mode: String,
    booth: String,
    provider: Option<String>,
    model: Option<String>,
    strategy: String,
    verify_command: Option<String>,
    fast_model: Option<String>,
    strong_model: Option<String>,
    candidates: u8,
    adversarial_review: bool,
    pref_dir: Option<PathBuf>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

struct ArmTempWorktree {
    label: String,
    model_name: String,
    trace: CandidateTrace,
    wt_dir: PathBuf,
    branch: String,
    verify_status: String,
    verify_cmd_used: String,
    worker_ok: bool,
}

struct CandidateArmConfig {
    project: PathBuf,
    exe: PathBuf,
    prompt: String,
    label: String,
    gate_mode: String,
    booth: String,
    provider: Option<String>,
    model: Option<String>,
    verify_cmd: Option<String>,
    base_commit: String,
    cancel_notify: Arc<Notify>,
}

async fn run_isolated_candidate_arm(cfg: CandidateArmConfig) -> Result<ArmTempWorktree, String> {
    let CandidateArmConfig {
        project: ctx_project,
        exe: ctx_exe,
        prompt,
        label,
        gate_mode,
        booth,
        provider,
        model,
        verify_cmd,
        base_commit,
        cancel_notify,
    } = cfg;
    let short = random_short_id();
    let arm_branch = format!("recode/cand-{short}");
    let arm_dir = ctx_project
        .join(".recode")
        .join("worktrees")
        .join(format!("cand-{short}"));
    let add_ok = Command::new("git")
        .args([
            "worktree",
            "add",
            "-b",
            &arm_branch,
            &arm_dir.to_string_lossy(),
            &base_commit,
        ])
        .current_dir(&ctx_project)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success());
    if !add_ok {
        return Err(format!(
            "Could not create candidate worktree `{arm_branch}`."
        ));
    }

    let started = Instant::now();
    let model_name = model.clone().unwrap_or_else(|| "default".to_string());
    let exec_res = execute_worker_command(WorkerExecConfig {
        exe: &ctx_exe,
        work_dir: &arm_dir,
        prompt: &prompt,
        gate_mode: &gate_mode,
        booth: &booth,
        provider: provider.as_deref(),
        model: model.as_deref(),
        max_requests: "12",
        cancel_notify: &cancel_notify,
    })
    .await;

    let (worker_ok, output_text) = match exec_res {
        Ok((ok, _, tail)) => (ok, tail),
        Err(err) => (false, err),
    };
    let (changed_files, diff, _files, diff_added, diff_removed) =
        read_worktree_diff_detail(&arm_dir, Some(&base_commit)).await;
    let findings = audit_diff_hygiene(&diff, &changed_files);
    let (v_status, v_code, v_out, v_cmd_used) = if worker_ok {
        run_verify_step(
            &arm_dir,
            verify_cmd.as_deref(),
            &changed_files,
            Some(&cancel_notify),
        )
        .await
    } else {
        (
            "failed".to_string(),
            None,
            output_text.clone(),
            verify_cmd.clone().unwrap_or_else(|| "worker".to_string()),
        )
    };
    let verify_ok = worker_ok && v_status != "failed";
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let trace = CandidateTrace {
        label: label.clone(),
        provider,
        model: Some(model_name.clone()),
        diff,
        changed_files,
        diff_added,
        diff_removed,
        verify_ok,
        verify_exit_code: v_code,
        verify_output: v_out,
        elapsed_ms,
        output_excerpt: output_text,
        review_findings: findings,
    };

    Ok(ArmTempWorktree {
        label,
        model_name,
        trace,
        wt_dir: arm_dir,
        branch: arm_branch,
        verify_status: v_status,
        verify_cmd_used: v_cmd_used,
        worker_ok,
    })
}

async fn run_thread_task(ctx: ThreadRunContext) {
    let ThreadRunContext {
        manager,
        id,
        prompt,
        project_root,
        work_dir,
        branch: _branch,
        isolated_worktree,
        base_commit,
        live_mode,
        gate_mode,
        booth,
        provider,
        model,
        strategy,
        verify_command,
        fast_model,
        strong_model,
        candidates,
        adversarial_review,
        pref_dir,
        cancelled,
        cancel_notify,
    } = ctx;

    if live_mode
        && has_live_api_key()
        && let Ok(exe) = std::env::current_exe()
    {
        if strategy == "best_of_n"
            && isolated_worktree
            && let Some(ref base_sha) = base_commit
        {
            let n = usize::from(candidates.clamp(2, 4));
            let sem = Arc::new(Semaphore::new(n.min(3)));
            let mut handles = Vec::with_capacity(n);
            for i in 0..n {
                let permit = Arc::clone(&sem);
                let p_root = project_root.clone();
                let exe_c = exe.clone();
                let prompt_c = prompt.clone();
                let label = format!("cand-{}", i + 1);
                let g_c = gate_mode.clone();
                let b_c = booth.clone();
                let prov_c = provider.clone();
                let m_c = if i == 0 && fast_model.is_some() {
                    fast_model.clone()
                } else if i > 0 && strong_model.is_some() {
                    strong_model.clone()
                } else {
                    model.clone()
                };
                let v_c = verify_command.clone();
                let base_c = base_sha.clone();
                let cn = Arc::clone(&cancel_notify);
                handles.push(tokio::spawn(async move {
                    let _p = permit
                        .acquire_owned()
                        .await
                        .map_err(|e| format!("Candidate semaphore error: {e}"))?;
                    run_isolated_candidate_arm(CandidateArmConfig {
                        project: p_root,
                        exe: exe_c,
                        prompt: prompt_c,
                        label,
                        gate_mode: g_c,
                        booth: b_c,
                        provider: prov_c,
                        model: m_c,
                        verify_cmd: v_c,
                        base_commit: base_c,
                        cancel_notify: cn,
                    })
                    .await
                }));
            }

            let mut arms = Vec::new();
            for h in handles {
                if let Ok(Ok(arm)) = h.await {
                    arms.push(arm);
                }
            }
            if cancelled.load(Ordering::SeqCst) {
                for arm in &arms {
                    cleanup_temp_worktree(&project_root, &arm.wt_dir, &arm.branch).await;
                }
                update_thread_record(&manager, &id, |t| {
                    t.status = "cancelled".to_string();
                    t.error = Some("Stopped by user".to_string());
                });
                return;
            }
            if !arms.is_empty() {
                let traces: Vec<CandidateTrace> = arms.iter().map(|a| a.trace.clone()).collect();
                let order = rank_candidates(&traces);
                let winner_idx = order[0];
                let _ = apply_worktree_branch_snapshot(
                    &work_dir,
                    &arms[winner_idx].wt_dir,
                    &arms[winner_idx].branch,
                    base_sha,
                )
                .await;
                let mut pairs_recorded = 0usize;
                if let Some(ref pdir) = pref_dir {
                    let fp = repo_fingerprint_for(&project_root);
                    let now = now_ms();
                    for (ord, &l_idx) in order.iter().skip(1).enumerate().take(2) {
                        let w = &arms[winner_idx].trace;
                        let l = &arms[l_idx].trace;
                        if w.verify_ok && !l.verify_ok {
                            let pair = PreferencePair {
                                schema: PREFERENCE_SCHEMA.to_string(),
                                id: make_pair_id(&format!("{id}:bon:{ord}"), now + ord as u64),
                                created_ms: now,
                                source: "best_of_n".to_string(),
                                prompt: prompt.clone(),
                                repo_fingerprint: fp.clone(),
                                verify_command: arms[winner_idx].verify_cmd_used.clone(),
                                chosen: w.clone(),
                                rejected: l.clone(),
                                human_verdict: None,
                            };
                            if append_preference_pair(pdir, &pair).is_ok() {
                                pairs_recorded += 1;
                            }
                        }
                    }
                }
                let winner_trace = &arms[winner_idx].trace;
                let mut all_findings = winner_trace.review_findings.clone();
                if adversarial_review
                    && arms[winner_idx].verify_status == "passed"
                    && !winner_trace.diff.trim().is_empty()
                {
                    let adv = run_adversarial_llm_review(
                        &exe,
                        &work_dir,
                        &winner_trace.diff,
                        provider.as_deref(),
                        strong_model.as_deref().or(model.as_deref()),
                        &cancel_notify,
                    )
                    .await;
                    all_findings.extend(adv);
                }
                let summaries: Vec<AttemptSummary> = arms
                    .iter()
                    .enumerate()
                    .map(|(i, a)| AttemptSummary {
                        label: a.label.clone(),
                        model: a.model_name.clone(),
                        verify_ok: a.trace.verify_ok,
                        verify_exit_code: a.trace.verify_exit_code,
                        diff_files: a.trace.changed_files.len() as u64,
                        diff_added: a.trace.diff_added,
                        diff_removed: a.trace.diff_removed,
                        elapsed_ms: a.trace.elapsed_ms,
                        winner: i == winner_idx,
                        critical_findings: count_critical_findings(&a.trace.review_findings),
                    })
                    .collect();
                let crit = count_critical_findings(&all_findings);
                let w_files = winner_trace.changed_files.len() as u64;
                let final_status = if !arms[winner_idx].worker_ok {
                    "failed"
                } else if arms[winner_idx].verify_status == "failed" || crit > 0 {
                    "needs_review"
                } else if w_files > 0 && arms[winner_idx].verify_status == "passed" {
                    "verified_ready"
                } else if w_files > 0 {
                    "needs_review"
                } else {
                    "done"
                };
                if let Ok(mut guard) = manager.candidate_traces.lock() {
                    guard.insert(id.clone(), traces);
                }
                update_thread_record(&manager, &id, |t| {
                    t.verify_status = arms[winner_idx].verify_status.clone();
                    t.verify_output = arms[winner_idx].trace.verify_output.clone();
                    if !arms[winner_idx].verify_cmd_used.is_empty() {
                        t.verify_command = Some(arms[winner_idx].verify_cmd_used.clone());
                    }
                    t.review_status = if crit > 0 { "flagged" } else { "clean" }.to_string();
                    t.review_findings = all_findings;
                    t.attempts = summaries;
                    t.preference_pairs_recorded = pairs_recorded;
                    t.diff_files = w_files;
                    t.diff_added = winner_trace.diff_added;
                    t.diff_removed = winner_trace.diff_removed;
                    t.output_tail = winner_trace.output_excerpt.clone();
                    t.status = final_status.to_string();
                });
                for arm in &arms {
                    cleanup_temp_worktree(&project_root, &arm.wt_dir, &arm.branch).await;
                }
                return;
            }
        }

        // Single OR Speculative Verified Cascade inside `work_dir`
        let primary_model = if strategy == "cascade" {
            fast_model.clone().or_else(|| model.clone())
        } else {
            model.clone()
        };
        let started_fast = Instant::now();
        let exec_res = execute_worker_command(WorkerExecConfig {
            exe: &exe,
            work_dir: &work_dir,
            prompt: &prompt,
            gate_mode: &gate_mode,
            booth: &booth,
            provider: provider.as_deref(),
            model: primary_model.as_deref(),
            max_requests: "12",
            cancel_notify: &cancel_notify,
        })
        .await;
        if cancelled.load(Ordering::SeqCst) {
            update_thread_record(&manager, &id, |t| {
                t.status = "cancelled".to_string();
                t.error = Some("Stopped by user".to_string());
            });
            return;
        }
        let (worker_ok, output_text) = match exec_res {
            Ok((ok, _, tail)) => (ok, tail),
            Err(err) => (false, err),
        };
        let (changed_files, diff, files, diff_added, diff_removed) =
            read_worktree_diff_detail(&work_dir, base_commit.as_deref()).await;
        let mut findings = audit_diff_hygiene(&diff, &changed_files);
        let (mut verify_status, verify_code, mut verify_output, verify_cmd_used) = if worker_ok {
            run_verify_step(
                &work_dir,
                verify_command.as_deref(),
                &changed_files,
                Some(&cancel_notify),
            )
            .await
        } else {
            (
                "failed".to_string(),
                None,
                output_text.clone(),
                verify_command
                    .clone()
                    .unwrap_or_else(|| "worker".to_string()),
            )
        };
        let mut traces = vec![CandidateTrace {
            label: if strategy == "cascade" {
                "fast".to_string()
            } else {
                "worker".to_string()
            },
            provider: provider.clone(),
            model: primary_model
                .clone()
                .or_else(|| Some("default".to_string())),
            diff: diff.clone(),
            changed_files: changed_files.clone(),
            diff_added,
            diff_removed,
            verify_ok: worker_ok && verify_status != "failed",
            verify_exit_code: verify_code,
            verify_output: verify_output.clone(),
            elapsed_ms: started_fast.elapsed().as_millis() as u64,
            output_excerpt: output_text.clone(),
            review_findings: findings.clone(),
        }];

        let mut pairs_recorded = 0usize;
        let mut final_worker_ok = worker_ok;
        let mut final_output_tail = output_text;
        let mut final_diff = diff;
        let mut final_files = files;
        let mut final_added = diff_added;
        let mut final_removed = diff_removed;
        let mut winner_idx = 0usize;

        if strategy == "cascade"
            && isolated_worktree
            && let Some(ref base_sha) = base_commit
            && (!worker_ok || verify_status == "failed" || count_critical_findings(&findings) > 0)
        {
            update_thread_record(&manager, &id, |t| {
                t.output_tail =
                    "Fast arm failed verification; escalating to strong model…".to_string();
            });
            let esc_prompt = format!(
                "{prompt}\n\n[Cascade Escalation — fast attempt failed verification ({verify_cmd_used})]\nFailure:\n```\n{}\n```",
                truncate_utf8_bytes(&verify_output, 3072)
            );
            if let Ok(strong_arm) = run_isolated_candidate_arm(CandidateArmConfig {
                project: project_root.clone(),
                exe: exe.clone(),
                prompt: esc_prompt,
                label: "strong".to_string(),
                gate_mode: gate_mode.clone(),
                booth: booth.clone(),
                provider: provider.clone(),
                model: strong_model.clone().or_else(|| model.clone()),
                verify_cmd: verify_command.clone(),
                base_commit: base_sha.clone(),
                cancel_notify: Arc::clone(&cancel_notify),
            })
            .await
            {
                traces.push(strong_arm.trace.clone());
                let order = rank_candidates(&traces);
                winner_idx = order[0];
                if winner_idx == 1 {
                    let _ = apply_worktree_branch_snapshot(
                        &work_dir,
                        &strong_arm.wt_dir,
                        &strong_arm.branch,
                        base_sha,
                    )
                    .await;
                    final_worker_ok = strong_arm.worker_ok;
                    verify_status = strong_arm.verify_status.clone();
                    verify_output = strong_arm.trace.verify_output.clone();
                    findings = strong_arm.trace.review_findings.clone();
                    final_diff = strong_arm.trace.diff.clone();
                    final_files = strong_arm.trace.changed_files.len() as u64;
                    final_added = strong_arm.trace.diff_added;
                    final_removed = strong_arm.trace.diff_removed;
                    final_output_tail = strong_arm.trace.output_excerpt.clone();
                }
                if let Some(ref pdir) = pref_dir
                    && traces[winner_idx].verify_ok
                    && !traces[1 - winner_idx].verify_ok
                {
                    let now = now_ms();
                    let pair = PreferencePair {
                        schema: PREFERENCE_SCHEMA.to_string(),
                        id: make_pair_id(&format!("{id}:cascade"), now),
                        created_ms: now,
                        source: "cascade_escalation".to_string(),
                        prompt: prompt.clone(),
                        repo_fingerprint: repo_fingerprint_for(&project_root),
                        verify_command: verify_cmd_used.clone(),
                        chosen: traces[winner_idx].clone(),
                        rejected: traces[1 - winner_idx].clone(),
                        human_verdict: None,
                    };
                    if append_preference_pair(pdir, &pair).is_ok() {
                        pairs_recorded += 1;
                    }
                }
                cleanup_temp_worktree(&project_root, &strong_arm.wt_dir, &strong_arm.branch).await;
            }
        }

        if adversarial_review && verify_status == "passed" && !final_diff.trim().is_empty() {
            let adv = run_adversarial_llm_review(
                &exe,
                &work_dir,
                &final_diff,
                provider.as_deref(),
                strong_model.as_deref().or(model.as_deref()),
                &cancel_notify,
            )
            .await;
            findings.extend(adv);
        }

        let summaries: Vec<AttemptSummary> = traces
            .iter()
            .enumerate()
            .map(|(i, tr)| AttemptSummary {
                label: tr.label.clone(),
                model: tr.model.clone().unwrap_or_else(|| "default".to_string()),
                verify_ok: tr.verify_ok,
                verify_exit_code: tr.verify_exit_code,
                diff_files: tr.changed_files.len() as u64,
                diff_added: tr.diff_added,
                diff_removed: tr.diff_removed,
                elapsed_ms: tr.elapsed_ms,
                winner: i == winner_idx,
                critical_findings: count_critical_findings(&tr.review_findings),
            })
            .collect();
        let crit = count_critical_findings(&findings);
        let final_status = if !final_worker_ok {
            "failed"
        } else if verify_status == "failed" || crit > 0 {
            "needs_review"
        } else if final_files > 0 && verify_status == "passed" {
            "verified_ready"
        } else if final_files > 0 {
            "needs_review"
        } else {
            "done"
        };
        if let Ok(mut guard) = manager.candidate_traces.lock() {
            guard.insert(id.clone(), traces);
        }
        update_thread_record(&manager, &id, |t| {
            t.verify_status = verify_status;
            t.verify_output = verify_output;
            if !verify_cmd_used.is_empty() {
                t.verify_command = Some(verify_cmd_used);
            }
            t.review_status = if crit > 0 { "flagged" } else { "clean" }.to_string();
            t.review_findings = findings;
            t.attempts = summaries;
            t.preference_pairs_recorded = pairs_recorded;
            t.diff_files = final_files;
            t.diff_added = final_added;
            t.diff_removed = final_removed;
            t.output_tail = if final_output_tail.is_empty() {
                "Thread finished cleanly.".to_string()
            } else {
                final_output_tail
            };
            t.status = final_status.to_string();
            if !final_worker_ok {
                t.error = Some("Worker reported failure".to_string());
            }
        });
        return;
    }

    // Demo / offline workspace scan + deterministic Stage 2 & Stage 3 checks inside isolated worktree
    update_thread_record(&manager, &id, |t| {
        t.output_tail = format!("Scanning workspace at {}…", work_dir.display());
    });
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(240)) => {},
        _ = cancel_notify.notified() => {
            update_thread_record(&manager, &id, |t| {
                t.status = "cancelled".to_string();
            });
            return;
        }
    }
    let mut entry_names = Vec::new();
    if let Ok(rd) = fs::read_dir(&work_dir) {
        for ent in rd.flatten().take(12) {
            let name = ent.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') {
                entry_names.push(name);
            }
        }
    }
    entry_names.sort();
    let (changed_files, diff, files, added, removed) =
        read_worktree_diff_detail(&work_dir, base_commit.as_deref()).await;
    let findings = audit_diff_hygiene(&diff, &changed_files);
    let (verify_status, _vcode, verify_output, verify_cmd_used) = if verify_command.is_some() {
        run_verify_step(
            &work_dir,
            verify_command.as_deref(),
            &changed_files,
            Some(&cancel_notify),
        )
        .await
    } else {
        (
            "skipped".to_string(),
            None,
            "Demo/offline thread ready for inspection.".to_string(),
            String::new(),
        )
    };
    let crit = count_critical_findings(&findings);
    let final_status = if verify_status == "failed" || crit > 0 {
        "needs_review"
    } else if files > 0 && verify_status == "passed" {
        "verified_ready"
    } else if files > 0 {
        "needs_review"
    } else {
        "done"
    };
    let summary = format!(
        "Analyzed worktree (`{}` · strategy: `{strategy}`)\nTop-level entries: {}\nTask prepared: {}\nVerification: `{verify_status}`",
        work_dir.display(),
        if entry_names.is_empty() {
            "(empty workspace)".to_string()
        } else {
            entry_names.join(", ")
        },
        derive_title(&prompt)
    );
    update_thread_record(&manager, &id, |t| {
        t.verify_status = verify_status;
        t.verify_output = verify_output;
        if !verify_cmd_used.is_empty() {
            t.verify_command = Some(verify_cmd_used);
        }
        t.review_status = if crit > 0 { "flagged" } else { "clean" }.to_string();
        t.review_findings = findings;
        t.diff_files = files;
        t.diff_added = added;
        t.diff_removed = removed;
        t.output_tail = bounded_tail(&summary, MAX_OUTPUT_BYTES);
        t.status = final_status.to_string();
    });
}

async fn spawn_one_thread(
    state: &Arc<Shared>,
    req: CreateThreadRequest,
) -> Result<WorktreeThread, String> {
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("Thread prompt cannot be empty".to_string());
    }
    let id = format!("thr-{}", random_short_id());
    let short = random_short_id();
    let slug = slugify_branch(
        req.branch
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&prompt),
        32,
    );
    let branch_name = format!("recode/{slug}-{short}");
    let project = state.current_project();
    let mut work_dir = project.clone();
    let mut created_isolated = false;
    let base_commit = if is_git_repo(&project).await {
        read_git_head(&project).await
    } else {
        None
    };

    if req.isolated_worktree && base_commit.is_some() {
        let wt_root = project.join(".recode").join("worktrees");
        if fs::create_dir_all(&wt_root).is_ok() {
            let wt_dir = wt_root.join(format!("{slug}-{short}"));
            let out = Command::new("git")
                .args([
                    "worktree",
                    "add",
                    "-b",
                    &branch_name,
                    &wt_dir.to_string_lossy(),
                    "HEAD",
                ])
                .current_dir(&project)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .await;
            if let Ok(o) = out
                && o.status.success()
            {
                work_dir = wt_dir;
                created_isolated = true;
            }
        }
    }

    let (routing_provider, routing_model) = state
        .routing_state
        .lock()
        .map(|g| (g.provider.clone(), g.model.clone()))
        .unwrap_or((None, None));
    let model = req
        .model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or(routing_model.clone())
        .unwrap_or_else(|| "default".to_string());
    let mode = req
        .mode
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "smart".to_string());
    let strategy = normalize_strategy(req.strategy.as_deref());
    let verify_cmd_clean = req
        .verify_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let now = now_ms();
    let thread = WorktreeThread {
        id: id.clone(),
        title: req
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| derive_title(&prompt)),
        prompt: prompt.clone(),
        branch: if created_isolated {
            branch_name.clone()
        } else {
            "workspace".to_string()
        },
        worktree_path: work_dir.display().to_string(),
        isolated_worktree: created_isolated,
        status: "running".to_string(),
        model: model.clone(),
        mode,
        strategy: strategy.clone(),
        verify_command: verify_cmd_clean.clone(),
        verify_status: "pending".to_string(),
        verify_output: String::new(),
        review_status: "pending".to_string(),
        review_findings: Vec::new(),
        attempts: Vec::new(),
        human_verdict: None,
        preference_pairs_recorded: 0,
        base_commit: base_commit.clone(),
        created_at_ms: now,
        updated_at_ms: now,
        diff_added: 0,
        diff_removed: 0,
        diff_files: 0,
        output_tail: format!("Starting `{strategy}` verified thread…"),
        error: None,
    };

    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());
    if let Ok(mut list) = state.worktree_manager.threads.lock() {
        list.insert(0, thread.clone());
        list.truncate(MAX_THREADS);
    }
    if let Ok(mut ctrls) = state.worktree_manager.controls.lock() {
        ctrls.insert(
            id.clone(),
            TaskControl {
                cancelled: cancelled.clone(),
                cancel_notify: cancel_notify.clone(),
            },
        );
    }

    let mgr = state.worktree_manager.clone();
    let live_mode = state.live_manager.is_some();
    let gate_mode = state
        .permission_state
        .lock()
        .map(|g| g.gate_mode.clone())
        .unwrap_or_else(|_| "ask".to_string());
    let booth = state.config.intro.booth.clone();
    let model_opt = if model == "default" {
        None
    } else {
        Some(model)
    };
    let pref_dir = resolve_server_pref_dir(state);
    let sem = state.agent_run_semaphore.clone();
    tokio::spawn(async move {
        let Ok(_permit) = sem.acquire_owned().await else {
            return;
        };
        run_thread_task(ThreadRunContext {
            manager: mgr,
            id,
            prompt,
            project_root: project,
            work_dir,
            branch: if created_isolated {
                branch_name
            } else {
                "workspace".to_string()
            },
            isolated_worktree: created_isolated,
            base_commit,
            live_mode,
            gate_mode,
            booth,
            provider: routing_provider,
            model: model_opt,
            strategy,
            verify_command: verify_cmd_clean,
            fast_model: req.fast_model,
            strong_model: req.strong_model,
            candidates: req.candidates.unwrap_or(2),
            adversarial_review: req.adversarial_review.unwrap_or(true),
            pref_dir,
            cancelled,
            cancel_notify,
        })
        .await;
    });

    Ok(thread)
}

pub(crate) async fn list_threads(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let git_available = is_git_repo(&project).await;
    let mut threads = state.worktree_manager.snapshot();
    for t in &mut threads {
        let dir = PathBuf::from(&t.worktree_path);
        if dir.is_dir() && is_git_repo(&dir).await {
            let (files, added, removed) = read_diff_shortstat(&dir).await;
            if files > 0 || t.status == "running" {
                t.diff_files = files;
                t.diff_added = added;
                t.diff_removed = removed;
            }
        }
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "git_available": git_available,
            "threads": threads,
        }),
    )
}

pub(crate) async fn create_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Request body too large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<CreateThreadRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON thread request" }),
        );
    };
    match spawn_one_thread(&state, req).await {
        Ok(thread) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "thread": thread,
            }),
        ),
        Err(msg) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg })),
    }
}

pub(crate) async fn create_batch_threads(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Request body too large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<BatchThreadsRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON batch thread request" }),
        );
    };
    let clean_tasks: Vec<String> = req
        .tasks
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .take(MAX_BATCH_TASKS)
        .collect();
    if clean_tasks.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Provide at least one non-empty task in `tasks`." }),
        );
    }
    let mut created = Vec::with_capacity(clean_tasks.len());
    for task in clean_tasks {
        let single_req = CreateThreadRequest {
            prompt: task,
            title: None,
            branch: None,
            isolated_worktree: req.isolated_worktree,
            model: None,
            mode: req.mode.clone(),
            strategy: req.strategy.clone(),
            verify_command: req.verify_command.clone(),
            fast_model: None,
            strong_model: None,
            candidates: None,
            adversarial_review: req.adversarial_review,
        };
        if let Ok(thr) = spawn_one_thread(&state, single_req).await {
            created.push(thr);
        }
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "count": created.len(),
            "threads": created,
        }),
    )
}

pub(crate) async fn verify_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req: VerifyThreadRequest = if body.is_empty() {
        VerifyThreadRequest::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    let Some(thr) = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id)
    else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        );
    };

    let wt_dir = PathBuf::from(&thr.worktree_path);
    if !wt_dir.is_dir() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Thread worktree directory no longer exists." }),
        );
    }

    let (changed_files, diff, files, added, removed) =
        read_worktree_diff_detail(&wt_dir, thr.base_commit.as_deref()).await;
    let findings = audit_diff_hygiene(&diff, &changed_files);
    let explicit = req.verify_command.or(thr.verify_command.clone());
    let (v_status, _v_code, v_output, v_cmd) =
        run_verify_step(&wt_dir, explicit.as_deref(), &changed_files, None).await;
    let crit = count_critical_findings(&findings);
    let next_status = if thr.status == "merged" || thr.status == "rejected" {
        thr.status.clone()
    } else if v_status == "failed" || crit > 0 {
        "needs_review".to_string()
    } else if files > 0 && v_status == "passed" {
        "verified_ready".to_string()
    } else if files > 0 {
        "needs_review".to_string()
    } else {
        "done".to_string()
    };

    update_thread_record(&state.worktree_manager, &id, |t| {
        t.verify_status = v_status.clone();
        t.verify_output = v_output.clone();
        if !v_cmd.is_empty() {
            t.verify_command = Some(v_cmd.clone());
        }
        t.review_status = if crit > 0 { "flagged" } else { "clean" }.to_string();
        t.review_findings = findings.clone();
        t.diff_files = files;
        t.diff_added = added;
        t.diff_removed = removed;
        t.status = next_status.clone();
    });

    let updated = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "thread": updated,
        }),
    )
}

pub(crate) async fn merge_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(thr) = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id)
    else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        );
    };
    if !thr.isolated_worktree || !thr.branch.starts_with("recode/") {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Merging requires an isolated worktree branch (`recode/...`)." }),
        );
    }

    let project = state.current_project();
    let wt_dir = PathBuf::from(&thr.worktree_path);
    if !wt_dir.is_dir() || !is_git_repo(&wt_dir).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Worktree directory is unavailable." }),
        );
    }

    let (changed_files, diff, files, added, removed) =
        read_worktree_diff_detail(&wt_dir, thr.base_commit.as_deref()).await;

    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&wt_dir)
        .output()
        .await
        .ok()
        .is_some_and(|o| !o.stdout.is_empty());
    if dirty {
        let _ = Command::new("git")
            .args(["add", "-A"])
            .current_dir(&wt_dir)
            .status()
            .await;
        let msg = format!("feat: {}", derive_title(&thr.title));
        let commit_ok = Command::new("git")
            .args([
                "-c",
                "user.name=Recodeing",
                "-c",
                "user.email=recode@local",
                "commit",
                "-m",
                &msg,
            ])
            .current_dir(&wt_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .await
            .is_ok_and(|o| o.status.success());
        if !commit_ok {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "Failed committing worktree edits before merge." }),
            );
        }
    }

    let merge_out = Command::new("git")
        .args([
            "-c",
            "user.name=Recodeing",
            "-c",
            "user.email=recode@local",
            "merge",
            "--no-ff",
            "--no-edit",
            &thr.branch,
        ])
        .current_dir(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await;

    match merge_out {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            let _ = Command::new("git")
                .args(["merge", "--abort"])
                .current_dir(&project)
                .status()
                .await;
            let err_text = String::from_utf8_lossy(&o.stderr).trim().to_string();
            let out_text = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let details = if err_text.is_empty() {
                out_text
            } else {
                err_text
            };
            return json_response(
                &state,
                StatusCode::CONFLICT,
                json!({
                    "error": format!("Merge conflict on branch `{}`; aborted cleanly: {details}", thr.branch),
                }),
            );
        }
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": format!("git merge failed: {e}") }),
            );
        }
    }

    cleanup_temp_worktree(&project, &wt_dir, &thr.branch).await;

    let mut pairs_added = 0usize;
    if let Some(pref_dir) = resolve_server_pref_dir(&state)
        && (!diff.trim().is_empty() || !changed_files.is_empty())
    {
        let chosen = CandidateTrace {
            label: thr.branch.clone(),
            provider: None,
            model: Some(thr.model.clone()),
            diff,
            changed_files,
            diff_added: added,
            diff_removed: removed,
            verify_ok: thr.verify_status == "passed",
            verify_exit_code: None,
            verify_output: thr.verify_output.clone(),
            elapsed_ms: now_ms().saturating_sub(thr.created_at_ms),
            output_excerpt: thr.output_tail.clone(),
            review_findings: thr.review_findings.clone(),
        };
        let rejected = state
            .worktree_manager
            .candidate_traces
            .lock()
            .ok()
            .and_then(|g| {
                g.get(&thr.id)
                    .and_then(|v| v.iter().find(|c| !c.verify_ok).cloned())
            })
            .unwrap_or_else(|| CandidateTrace {
                label: "baseline-unmodified".to_string(),
                verify_ok: false,
                verify_output: "Pre-change baseline".to_string(),
                ..CandidateTrace::default()
            });
        let now = now_ms();
        let pair = PreferencePair {
            schema: PREFERENCE_SCHEMA.to_string(),
            id: make_pair_id(&format!("{}:human-merge", thr.id), now),
            created_ms: now,
            source: "human_review".to_string(),
            prompt: thr.prompt.clone(),
            repo_fingerprint: repo_fingerprint_for(&project),
            verify_command: thr.verify_command.clone().unwrap_or_default(),
            chosen,
            rejected,
            human_verdict: Some("merged".to_string()),
        };
        if append_preference_pair(&pref_dir, &pair).is_ok() {
            pairs_added = 1;
        }
    }

    update_thread_record(&state.worktree_manager, &id, |t| {
        t.status = "merged".to_string();
        t.human_verdict = Some("merged".to_string());
        t.isolated_worktree = false;
        t.diff_files = files;
        t.diff_added = added;
        t.diff_removed = removed;
        t.preference_pairs_recorded = t.preference_pairs_recorded.saturating_add(pairs_added);
    });

    let updated = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "merged": true,
            "thread": updated,
        }),
    )
}

pub(crate) async fn reject_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req: RejectThreadRequest = if body.is_empty() {
        RejectThreadRequest::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    let Some(thr) = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id)
    else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        );
    };

    let project = state.current_project();
    let wt_dir = PathBuf::from(&thr.worktree_path);
    let (changed_files, diff, files, added, removed) = if wt_dir.is_dir() {
        read_worktree_diff_detail(&wt_dir, thr.base_commit.as_deref()).await
    } else {
        (
            Vec::new(),
            String::new(),
            thr.diff_files,
            thr.diff_added,
            thr.diff_removed,
        )
    };

    let mut pairs_added = 0usize;
    if let Some(pref_dir) = resolve_server_pref_dir(&state) {
        let reject_reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Rejected in Verified PR Inbox");
        let rejected = CandidateTrace {
            label: thr.branch.clone(),
            provider: None,
            model: Some(thr.model.clone()),
            diff,
            changed_files,
            diff_added: added,
            diff_removed: removed,
            verify_ok: thr.verify_status == "passed",
            verify_exit_code: None,
            verify_output: format!("{}\nRejection reason: {reject_reason}", thr.verify_output),
            elapsed_ms: now_ms().saturating_sub(thr.created_at_ms),
            output_excerpt: thr.output_tail.clone(),
            review_findings: thr.review_findings.clone(),
        };
        let chosen = CandidateTrace {
            label: "baseline-kept".to_string(),
            verify_ok: false,
            verify_output: format!("Human rejected candidate: {reject_reason}"),
            ..CandidateTrace::default()
        };
        let now = now_ms();
        let pair = PreferencePair {
            schema: PREFERENCE_SCHEMA.to_string(),
            id: make_pair_id(&format!("{}:human-reject", thr.id), now),
            created_ms: now,
            source: "human_review".to_string(),
            prompt: thr.prompt.clone(),
            repo_fingerprint: repo_fingerprint_for(&project),
            verify_command: thr.verify_command.clone().unwrap_or_default(),
            chosen,
            rejected,
            human_verdict: Some("rejected".to_string()),
        };
        if append_preference_pair(&pref_dir, &pair).is_ok() {
            pairs_added = 1;
        }
    }

    let cleaned_up = req.cleanup.unwrap_or(true) && thr.isolated_worktree;
    if cleaned_up && path_strictly_inside_worktrees(&project, &wt_dir) {
        cleanup_temp_worktree(&project, &wt_dir, &thr.branch).await;
    }

    update_thread_record(&state.worktree_manager, &id, |t| {
        t.status = "rejected".to_string();
        t.human_verdict = Some("rejected".to_string());
        if cleaned_up {
            t.isolated_worktree = false;
        }
        t.diff_files = files;
        t.diff_added = added;
        t.diff_removed = removed;
        t.preference_pairs_recorded = t.preference_pairs_recorded.saturating_add(pairs_added);
    });

    let updated = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "rejected": true,
            "thread": updated,
        }),
    )
}

pub(crate) async fn cancel_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Ok(ctrls) = state.worktree_manager.controls.lock()
        && let Some(ctrl) = ctrls.get(&id)
    {
        ctrl.cancelled.store(true, Ordering::SeqCst);
        ctrl.cancel_notify.notify_waiters();
    }
    let mut found = false;
    update_thread_record(&state.worktree_manager, &id, |t| {
        found = true;
        if t.status == "running" {
            t.status = "cancelled".to_string();
            t.error = Some("Stopped by user".to_string());
        }
    });
    if !found {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        );
    }
    json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
}

fn path_strictly_inside_worktrees(project: &Path, candidate: &Path) -> bool {
    let base = project.join(".recode").join("worktrees");
    match (fs::canonicalize(&base), fs::canonicalize(candidate)) {
        (Ok(c_base), Ok(c_cand)) => c_cand != c_base && c_cand.starts_with(&c_base),
        _ => false,
    }
}

pub(crate) async fn delete_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Ok(mut ctrls) = state.worktree_manager.controls.lock()
        && let Some(ctrl) = ctrls.remove(&id)
    {
        ctrl.cancelled.store(true, Ordering::SeqCst);
        ctrl.cancel_notify.notify_waiters();
    }

    let removed = state
        .worktree_manager
        .threads
        .lock()
        .ok()
        .and_then(|mut list| {
            list.iter()
                .position(|t| t.id == id)
                .map(|idx| list.remove(idx))
        });
    let Some(entry) = removed else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        );
    };

    if entry.isolated_worktree {
        let project = state.current_project();
        let wt_path = PathBuf::from(&entry.worktree_path);
        if path_strictly_inside_worktrees(&project, &wt_path) {
            cleanup_temp_worktree(&project, &wt_path, &entry.branch).await;
        }
    }

    json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
}

pub(crate) async fn get_thread_diff(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let entry = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id);
    let Some(thr) = entry else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        );
    };

    let wt_dir = PathBuf::from(&thr.worktree_path);
    if !wt_dir.is_dir() || !is_git_repo(&wt_dir).await {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "id": thr.id,
                "branch": thr.branch,
                "files_changed": 0,
                "added": 0,
                "removed": 0,
                "diff": "No Git repository diff in this workspace.",
            }),
        );
    }

    let (files, added, removed) = read_diff_shortstat(&wt_dir).await;
    let status_out = Command::new("git")
        .args(["status", "--short"])
        .current_dir(&wt_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await;
    let diff_out = Command::new("git")
        .args(["diff", "HEAD"])
        .current_dir(&wt_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await;
    let st_text = status_out
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let df_text = diff_out
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let combined = if df_text.trim().is_empty() && st_text.trim().is_empty() {
        "Working tree clean — no modified files in this worktree.".to_string()
    } else if df_text.trim().is_empty() {
        format!("Status:\n{}", st_text.trim())
    } else {
        df_text.trim().to_string()
    };
    let clean_diff = bounded_tail(&combined, 32 * 1024);

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "id": thr.id,
            "branch": thr.branch,
            "files_changed": files,
            "added": added,
            "removed": removed,
            "diff": clean_diff,
        }),
    )
}

pub(crate) async fn create_thread_pr(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let entry = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id);
    let Some(thr) = entry else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        );
    };
    if !thr.isolated_worktree || !thr.branch.starts_with("recode/") {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Opening a PR requires an isolated worktree branch (recode/...)." }),
        );
    }
    if which::which("gh").is_err() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "GitHub CLI (`gh`) is not installed." }),
        );
    }

    let wt_dir = PathBuf::from(&thr.worktree_path);
    if !wt_dir.is_dir() || !is_git_repo(&wt_dir).await {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Worktree directory is not a Git repository." }),
        );
    }

    // Stage & commit dirty changes inside isolated worktree if needed
    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&wt_dir)
        .output()
        .await
        .ok()
        .is_some_and(|o| !o.stdout.is_empty());
    if dirty {
        let _ = Command::new("git")
            .args(["add", "-A"])
            .current_dir(&wt_dir)
            .status()
            .await;
        let msg = format!("feat: {}", derive_title(&thr.title));
        let _ = Command::new("git")
            .args(["commit", "-m", &msg])
            .current_dir(&wt_dir)
            .status()
            .await;
    }

    let push_out = Command::new("git")
        .args(["push", "-u", "origin", &thr.branch])
        .current_dir(&wt_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await;
    if !push_out.as_ref().is_ok_and(|o| o.status.success()) {
        let err_msg = push_out
            .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
            .unwrap_or_else(|e| e.to_string());
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("Could not push branch: {err_msg}") }),
        );
    }

    let pr_body = format!(
        "Automated PR from Recodeing Verified PR Inbox (`{branch}`).\n\n\
        - **Strategy:** `{strategy}`\n\
        - **Verification:** `{v_status}` ({v_cmd})\n\
        - **Diff Review:** `{r_status}` ({findings} findings)",
        branch = thr.branch,
        strategy = thr.strategy,
        v_status = thr.verify_status,
        v_cmd = thr.verify_command.as_deref().unwrap_or("none"),
        r_status = thr.review_status,
        findings = thr.review_findings.len(),
    );
    let pr_out = Command::new("gh")
        .args(["pr", "create", "--title", &thr.title, "--body", &pr_body])
        .current_dir(&wt_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await;
    match pr_out {
        Ok(o) if o.status.success() => {
            let url = String::from_utf8_lossy(&o.stdout).trim().to_string();
            update_thread_record(&state.worktree_manager, &id, |t| {
                t.human_verdict = Some("pr_opened".to_string());
            });
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "url": url, "branch": thr.branch }),
            )
        }
        Ok(o) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": String::from_utf8_lossy(&o.stderr).trim().to_string() }),
        ),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": format!("gh pr create failed: {e}") }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::thread_permission_args;
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use recode_tape::preference::read_preference_pairs;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use std::process::Command as StdCommand;
    use std::sync::Arc;
    use std::time::Duration;

    fn init_git_repo(root: &Path) {
        fs::write(root.join("calc.py"), "def add(a, b):\n    return a + b\n").unwrap();
        let git = |args: &[&str]| {
            let out = StdCommand::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@local"]);
        git(&["config", "user.name", "Tester"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "initial"]);
    }

    #[test]
    fn background_threads_never_inherit_the_cli_free_default() {
        assert_eq!(
            thread_permission_args("ask", "required"),
            ["--gate", "workspace", "--booth", "required"]
        );
        assert_eq!(
            thread_permission_args("workspace", "auto"),
            ["--gate", "workspace", "--booth", "auto"]
        );
        assert_eq!(
            thread_permission_args("free", "off"),
            ["--gate", "free", "--booth", "off"]
        );
        assert_eq!(
            thread_permission_args("", "nonsense"),
            ["--gate", "workspace", "--booth", "required"]
        );
    }

    #[tokio::test]
    async fn verify_and_merge_thread_works_on_real_temp_git_repo_and_records_verdict() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = temp_dirs(temp.path());
        fs::create_dir_all(&dirs.data).unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);

        let mut shared =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        shared.dirs_override = Some(dirs.clone());
        shared.config.project = repo.clone();
        *shared.project_dir.write().unwrap() = repo.clone();
        let (base, token, server) = spawn_test_server(shared).await;
        let client = reqwest::Client::new();

        let create_res: Value = client
            .post(format!("{base}/api/threads"))
            .bearer_auth(&token)
            .header("origin", &base)
            .json(&json!({
                "prompt": "Update calc.py",
                "isolated_worktree": true,
                "strategy": "cascade",
                "verify_command": "python3 -B -c \"import calc; assert calc.add(2, 3) == 5\""
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let thr = &create_res["thread"];
        let id = thr["id"].as_str().unwrap().to_string();
        let wt_path = Path::new(thr["worktree_path"].as_str().unwrap()).to_path_buf();
        assert_eq!(thr["isolated_worktree"], true);

        tokio::time::sleep(Duration::from_millis(400)).await;
        fs::write(
            wt_path.join("calc.py"),
            "def add(a, b):\n    return a + b\n\ndef mul(a, b):\n    return a * b\n",
        )
        .unwrap();

        let ver_res: Value = client
            .post(format!("{base}/api/threads/{id}/verify"))
            .bearer_auth(&token)
            .header("origin", &base)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ver_res["thread"]["verify_status"], "passed");
        assert_eq!(ver_res["thread"]["status"], "verified_ready");

        let merge_res: Value = client
            .post(format!("{base}/api/threads/{id}/merge"))
            .bearer_auth(&token)
            .header("origin", &base)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(merge_res["merged"], true);
        assert_eq!(merge_res["thread"]["status"], "merged");
        assert_eq!(merge_res["thread"]["human_verdict"], "merged");
        assert!(
            fs::read_to_string(repo.join("calc.py"))
                .unwrap()
                .contains("def mul")
        );

        let pairs = read_preference_pairs(&dirs.data.join("preferences"), 10).unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].human_verdict.as_deref(), Some("merged"));

        server.abort();
    }

    #[tokio::test]
    async fn reject_thread_marks_rejected_and_records_preference_signal() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = temp_dirs(temp.path());
        fs::create_dir_all(&dirs.data).unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);

        let mut shared =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        shared.dirs_override = Some(dirs.clone());
        shared.config.project = repo.clone();
        *shared.project_dir.write().unwrap() = repo.clone();
        let (base, token, server) = spawn_test_server(shared).await;
        let client = reqwest::Client::new();

        let created: Value = client
            .post(format!("{base}/api/threads"))
            .bearer_auth(&token)
            .header("origin", &base)
            .json(&json!({
                "prompt": "Risky refactor",
                "isolated_worktree": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id = created["thread"]["id"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(350)).await;

        let rej: Value = client
            .post(format!("{base}/api/threads/{id}/reject"))
            .bearer_auth(&token)
            .header("origin", &base)
            .json(&json!({ "reason": "Scope too broad", "cleanup": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rej["rejected"], true);
        assert_eq!(rej["thread"]["status"], "rejected");
        assert_eq!(rej["thread"]["human_verdict"], "rejected");

        let pairs = read_preference_pairs(&dirs.data.join("preferences"), 10).unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].source, "human_review");
        assert_eq!(pairs[0].human_verdict.as_deref(), Some("rejected"));

        server.abort();
    }

    #[tokio::test]
    async fn batch_threads_enqueues_multiple_isolated_tasks_and_enforces_limit() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = temp_dirs(temp.path());
        fs::create_dir_all(&dirs.data).unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);

        let mut shared =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        shared.dirs_override = Some(dirs);
        shared.config.project = repo.clone();
        *shared.project_dir.write().unwrap() = repo.clone();
        let (base, token, server) = spawn_test_server(shared).await;
        let client = reqwest::Client::new();

        let tasks: Vec<String> = (1..=10).map(|i| format!("Task {i}")).collect();
        let res: Value = client
            .post(format!("{base}/api/threads/batch"))
            .bearer_auth(&token)
            .header("origin", &base)
            .json(&json!({
                "tasks": tasks,
                "strategy": "best_of_n",
                "isolated_worktree": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["count"], 8);
        assert_eq!(res["threads"].as_array().unwrap().len(), 8);
        assert_eq!(res["threads"][0]["strategy"], "best_of_n");

        server.abort();
    }
}
