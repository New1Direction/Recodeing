//! Parallel multi-thread Worktree Command Center API (`GET/POST /api/threads`).
//!
//! Spawns independent coding threads inside isolated Git worktrees under
//! `<project>/.recode/worktrees/<slug>-<id>` (falling back cleanly to project workspace
//! in Demo / non-Git directories).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::Notify;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_THREADS: usize = 24;
const MAX_OUTPUT_BYTES: usize = 16 * 1024;
const TASK_TIMEOUT: Duration = Duration::from_secs(180);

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

#[derive(Debug, Deserialize)]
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

async fn has_git_head(dir: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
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

/// Permission arguments for a background thread's `recode -x` child.
///
/// The CLI defaults to `--gate free --booth off`, so they are always passed explicitly. A thread
/// has no terminal to ask in and `--gate ask` would refuse every edit, so the guarded tiers map
/// to `workspace`: edits stay inside the thread's own worktree. Only Full Access maps to `free`.
/// An unknown value is treated as guarded, never as free.
fn thread_permission_args(gate_mode: &str, booth: &str) -> [&'static str; 4] {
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
    ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "OPENROUTER_API_KEY"]
        .iter()
        .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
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

struct ThreadRunContext {
    manager: Arc<WorktreeManager>,
    id: String,
    prompt: String,
    work_dir: PathBuf,
    live_mode: bool,
    gate_mode: String,
    booth: String,
    provider: Option<String>,
    model: Option<String>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

async fn run_thread_task(ctx: ThreadRunContext) {
    let ThreadRunContext {
        manager,
        id,
        prompt,
        work_dir,
        live_mode,
        gate_mode,
        booth,
        provider,
        model,
        cancelled,
        cancel_notify,
    } = ctx;
    if live_mode
        && has_live_api_key()
        && let Ok(exe) = std::env::current_exe()
    {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&work_dir);
        cmd.args(["-x", &prompt, "--no-save", "--max-requests", "12"]);
        cmd.args(thread_permission_args(&gate_mode, &booth));
        if let Some(p) = provider.as_deref().filter(|s| !s.trim().is_empty()) {
            cmd.args(["--provider", p]);
        }
        if let Some(m) = model.as_deref().filter(|s| !s.trim().is_empty()) {
            cmd.args(["--model", m]);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.kill_on_drop(true);
        match cmd.spawn() {
            Ok(child) => {
                let wait_res = tokio::select! {
                    res = tokio::time::timeout(TASK_TIMEOUT, child.wait_with_output()) => Some(res),
                    _ = cancel_notify.notified() => None,
                };
                if cancelled.load(Ordering::SeqCst) {
                    update_thread_record(&manager, &id, |t| {
                        t.status = "cancelled".to_string();
                        t.error = Some("Stopped by user".to_string());
                    });
                    return;
                }
                if let Some(Ok(Ok(out))) = wait_res {
                    let combined = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let tail = bounded_tail(combined.trim(), MAX_OUTPUT_BYTES);
                    let (files, added, removed) = read_diff_shortstat(&work_dir).await;
                    update_thread_record(&manager, &id, |t| {
                        t.diff_files = files;
                        t.diff_added = added;
                        t.diff_removed = removed;
                        t.output_tail = if tail.is_empty() {
                            "Thread finished cleanly.".to_string()
                        } else {
                            tail
                        };
                        if out.status.success() {
                            t.status = if files > 0 {
                                "needs_review".to_string()
                            } else {
                                "done".to_string()
                            };
                        } else {
                            t.status = "failed".to_string();
                            t.error = Some(format!(
                                "Exited with status {}",
                                out.status.code().unwrap_or(1)
                            ));
                        }
                    });
                    return;
                }
            }
            Err(err) => {
                update_thread_record(&manager, &id, |t| {
                    t.status = "failed".to_string();
                    t.error = Some(format!("Failed to launch worker: {err}"));
                });
                return;
            }
        }
    }

    // Demo / offline workspace scan inside isolated worktree directory
    update_thread_record(&manager, &id, |t| {
        t.output_tail = format!("Scanning workspace at {}…", work_dir.display());
    });
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(280)) => {},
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
    let (files, added, removed) = read_diff_shortstat(&work_dir).await;
    let summary = format!(
        "Analyzed worktree (`{}`)\nTop-level entries: {}\nTask prepared: {}\nStatus: Ready for review or follow-up prompt in main Chat.",
        work_dir.display(),
        if entry_names.is_empty() {
            "(empty workspace)".to_string()
        } else {
            entry_names.join(", ")
        },
        derive_title(&prompt)
    );
    update_thread_record(&manager, &id, |t| {
        t.diff_files = files;
        t.diff_added = added;
        t.diff_removed = removed;
        t.output_tail = bounded_tail(&summary, MAX_OUTPUT_BYTES);
        t.status = "done".to_string();
    });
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
            t.diff_files = files;
            t.diff_added = added;
            t.diff_removed = removed;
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
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Thread prompt cannot be empty" }),
        );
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

    if req.isolated_worktree && is_git_repo(&project).await && has_git_head(&project).await {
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
        .filter(|s| !s.trim().is_empty())
        .or(routing_model.clone())
        .unwrap_or_else(|| "default".to_string());
    let mode = req
        .mode
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "smart".to_string());
    let now = now_ms();
    let thread = WorktreeThread {
        id: id.clone(),
        title: req
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| derive_title(&prompt)),
        prompt: prompt.clone(),
        branch: if created_isolated {
            branch_name
        } else {
            "workspace".to_string()
        },
        worktree_path: work_dir.display().to_string(),
        isolated_worktree: created_isolated,
        status: "running".to_string(),
        model: model.clone(),
        mode,
        created_at_ms: now,
        updated_at_ms: now,
        diff_added: 0,
        diff_removed: 0,
        diff_files: 0,
        output_tail: "Starting background agent thread…".to_string(),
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
    // A poisoned lock falls back to the guarded tier, the stricter choice.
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
    tokio::spawn(async move {
        run_thread_task(ThreadRunContext {
            manager: mgr,
            id,
            prompt,
            work_dir,
            live_mode,
            gate_mode,
            booth,
            provider: routing_provider,
            model: model_opt,
            cancelled,
            cancel_notify,
        })
        .await;
    });

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "thread": thread,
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
            let _ = Command::new("git")
                .args(["worktree", "remove", "--force", &wt_path.to_string_lossy()])
                .current_dir(&project)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            if entry.branch.starts_with("recode/") {
                let _ = Command::new("git")
                    .args(["branch", "-D", &entry.branch])
                    .current_dir(&project)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            }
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
        "Automated PR from Recodeing worktree thread (`{}`).",
        thr.branch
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
        // Unknown values are treated as guarded and sandboxed, never as free or off.
        assert_eq!(
            thread_permission_args("", "nonsense"),
            ["--gate", "workspace", "--booth", "required"]
        );
    }
}
