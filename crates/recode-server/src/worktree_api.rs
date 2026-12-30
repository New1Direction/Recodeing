//! Async Verified PR Inbox & Parallel Worktree Command Center (`/api/threads`).
//!
//! Spawns isolated Git worktree coding agents supporting `single`, Speculative Verified
//! `cascade`, and parallel `best_of_n` execution strategies, runs a 3-stage verification +
//! adversarial diff hygiene gate, captures DPO/GRPO preference pairs, and offers one-click
//! `Merge`, `Reject`, `Re-Verify`, `Open PR`, and Batch Queue actions.

use crate::run_access::{Access, RunAccess};
use crate::stop_signal::StopSignal;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use recode_tape::preference::{CandidateTrace, ReviewFinding, resolve_preferences_dir};
use recode_tape::redact::redact_string;
use recode_tools::folder_copies::is_kept;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod candidates;
mod git;
mod pull_request;
pub(crate) mod push;
mod remove;
mod review;
mod run;
mod start;
pub(crate) mod store;
pub(crate) mod verify;
mod worker;

pub(crate) use git::read_worktree_diff_detail;
use git::{is_git_repo, read_diff_shortstat, text_of_changes};
#[cfg(feature = "labs")]
pub(crate) use review::take_over;
pub(crate) use start::{spawn_followup_thread, spawn_plugin_thread};
pub(crate) use worker::thread_permission_args;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_THREADS: usize = 24;
const MAX_BATCH_TASKS: usize = 8;
const MAX_OUTPUT_BYTES: usize = 16 * 1024;
const TASK_TIMEOUT: Duration = Duration::from_secs(180);

/// Summary of one solver candidate attempt inside a Verified Inbox thread.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct AttemptSummary {
    pub(crate) label: String,
    pub(crate) model: String,
    pub(crate) verify_ok: bool,
    #[serde(default)]
    pub(crate) verify_skipped: bool,
    pub(crate) verify_exit_code: Option<i32>,
    pub(crate) diff_files: u64,
    pub(crate) diff_added: u64,
    pub(crate) diff_removed: u64,
    pub(crate) elapsed_ms: u64,
    pub(crate) winner: bool,
    pub(crate) critical_findings: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct WorktreeThread {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) prompt: String,
    pub(crate) branch: String,
    pub(crate) worktree_path: String,
    /// Project root that owns this thread's worktree.
    #[serde(skip)]
    pub(crate) project_root: PathBuf,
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
    /// Those of them that a model found.
    #[serde(skip, default)]
    model_findings: Vec<ReviewFinding>,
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
    /// Said when the workers may do less than the level allowed when the thread was asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) access_note: Option<String>,
    /// What is not in its copy of the project, or that it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) copy_note: Option<String>,
}

impl WorktreeThread {
    /// The project it is of. One from before that was kept is of `open`, the project that is open.
    fn owner<'a>(&'a self, open: &'a Path) -> &'a Path {
        match self.project_root.as_os_str().is_empty() {
            true => open,
            false => &self.project_root,
        }
    }
}

/// A thread as the page gets it.
#[derive(Serialize)]
struct Listed {
    #[serde(flatten)]
    thread: WorktreeThread,
    /// Its changes come into the folder itself: that has no repository to open a pull request from.
    in_folder: bool,
}

#[derive(Default)]
pub(crate) struct WorktreeManager {
    threads: Mutex<Vec<WorktreeThread>>,
    controls: Mutex<HashMap<String, Arc<StopSignal>>>,
    /// Retained full candidate traces per thread for human Merge/Reject preference capture.
    candidate_traces: Mutex<HashMap<String, Vec<CandidateTrace>>>,
    hydrated_project: Mutex<Option<PathBuf>>,
    data_dir: Mutex<Option<PathBuf>>,
}

impl WorktreeManager {
    pub(crate) fn ensure_hydrated(&self, state: &Shared) {
        let project = state.current_project();
        {
            let mut slot = self
                .hydrated_project
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if slot.as_ref() == Some(&project) {
                return;
            }
            *slot = Some(project.clone());
        }
        let Some(dirs) = state.resolve_dirs() else {
            return;
        };
        if let Ok(mut slot) = self.data_dir.lock() {
            *slot = Some(dirs.data.clone());
        }
        let project_key = project.to_string_lossy().into_owned();
        if let Ok(db) = store::WorktreeStore::open(&dirs.data)
            && let Ok(loaded) = db.load_threads_for_project(Some(&project_key), MAX_THREADS)
        {
            let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
            threads.retain(|t| {
                // Keep threads belonging to the current project or still running.
                t.status == "running" || Path::new(&t.worktree_path).starts_with(&project)
            });
            for item in loaded {
                if !threads.iter().any(|existing| existing.id == item.id) {
                    threads.push(item);
                }
            }
        }
    }

    pub(crate) fn persist_thread(&self, thread: &WorktreeThread) {
        let dir = self.data_dir.lock().ok().and_then(|g| g.clone());
        let project_key = self
            .hydrated_project
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if let Some(data_dir) = dir
            && let Ok(db) = store::WorktreeStore::open(&data_dir)
        {
            let _ = db.save_thread_for_project(&project_key, thread);
        }
        crate::coordinator_api::notify_board_change("worktree_updated", &thread.id);
    }

    pub(crate) fn delete_persisted(&self, id: &str) {
        let dir = self.data_dir.lock().ok().and_then(|g| g.clone());
        if let Some(data_dir) = dir
            && let Ok(db) = store::WorktreeStore::open(&data_dir)
        {
            let _ = db.delete_thread(id);
        }
        crate::coordinator_api::notify_board_change("worktree_deleted", id);
    }

    pub(crate) fn cancel_all(&self) {
        if let Ok(mut ctrls) = self.controls.lock() {
            for (_, stop) in ctrls.drain() {
                stop.stop();
            }
        }
    }

    /// Puts `thread` first on the list. The oldest threads that have ended make room for it, never one that still
    /// runs or waits: only from the list can it be stopped.
    ///
    /// Refuses a second thread in a folder itself that has no repository: nothing would tell what the one changed from what
    /// the other did, and neither could be taken back alone.
    fn list(&self, thread: WorktreeThread, stop: Arc<StopSignal>) -> Result<(), String> {
        // Asked before the list is held: a disk can be slow.
        let must_be_alone = !thread.isolated_worktree
            && !recode_tape::checkout::is_in_repository(&thread.project_root);
        let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        let is_there = |other: &WorktreeThread| {
            other.status == "running"
                && !other.isolated_worktree
                && other.project_root == thread.project_root
        };
        if must_be_alone && threads.iter().any(is_there) {
            return Err("Not started: Another agent is at work in this folder itself. Wait until it has ended, or switch Own copy on for this one.".to_owned());
        }
        while threads.len() >= MAX_THREADS {
            let oldest = threads
                .iter()
                .rposition(|listed| listed.status != "running");
            let ended = threads.remove(oldest.ok_or_else(no_room)?).id;
            if let Ok(mut stops) = self.controls.lock() {
                stops.remove(&ended);
            }
            if let Ok(mut traces) = self.candidate_traces.lock() {
                traces.remove(&ended);
            }
        }
        // Before the thread is seen, so that whoever sees it can stop it.
        if let Ok(mut stops) = self.controls.lock() {
            stops.insert(thread.id.clone(), stop);
        }
        let saved = thread.clone();
        threads.insert(0, thread);
        drop(threads);
        self.persist_thread(&saved);
        Ok(())
    }

    /// Refuses a thread that [`Self::list`] would refuse, before anything is made for it.
    fn check_room(&self) -> Result<(), String> {
        let threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        let at_work = threads.iter().filter(|thread| thread.status == "running");
        if at_work.count() >= MAX_THREADS {
            return Err(no_room());
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Vec<WorktreeThread> {
        self.threads.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

fn no_room() -> String {
    format!(
        "Not started: {MAX_THREADS} threads are already running or waiting. Stop one, or wait until one has ended."
    )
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

fn resolve_server_pref_dir(state: &Shared) -> Option<PathBuf> {
    if state.dirs_override.is_some() {
        return state.resolve_dirs().map(|d| d.data.join("preferences"));
    }
    state
        .resolve_dirs()
        .map(|d| resolve_preferences_dir(&d.data))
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

fn update_thread_record(
    manager: &WorktreeManager,
    id: &str,
    mutate: impl FnOnce(&mut WorktreeThread),
) {
    let updated = if let Ok(mut list) = manager.threads.lock()
        && let Some(item) = list.iter_mut().find(|t| t.id == id)
    {
        mutate(item);
        item.updated_at_ms = now_ms();
        Some(item.clone())
    } else {
        None
    };
    if let Some(thread) = updated {
        manager.persist_thread(&thread);
    }
}

struct WorkerExecConfig<'a> {
    exe: &'a Path,
    work_dir: &'a Path,
    prompt: &'a str,
    access: Access,
    provider: Option<&'a str>,
    model: Option<&'a str>,
    max_requests: &'a str,
    stop: &'a StopSignal,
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
    access: Arc<RunAccess>,
    provider: Option<String>,
    model: Option<String>,
    strategy: String,
    verify_command: Option<String>,
    fast_model: Option<String>,
    strong_model: Option<String>,
    candidates: u8,
    adversarial_review: bool,
    pref_dir: Option<PathBuf>,
    stop: Arc<StopSignal>,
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

impl ArmTempWorktree {
    /// Whether it came to an end with changes that its check accepted.
    fn has_checked_work(&self) -> bool {
        self.worker_ok && self.trace.verify_ok && !self.trace.changed_files.is_empty()
    }
}

struct CandidateArmConfig {
    project: PathBuf,
    exe: PathBuf,
    prompt: String,
    label: String,
    access: Arc<RunAccess>,
    provider: Option<String>,
    model: Option<String>,
    verify_cmd: Option<String>,
    base_commit: String,
    stop: Arc<StopSignal>,
}

pub(crate) async fn list_threads(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    state.worktree_manager.ensure_hydrated(&state);
    let project = state.current_project();
    let git_available = is_git_repo(&project, &project).await;
    let mut threads = state.worktree_manager.snapshot();
    for t in &mut threads {
        let dir = PathBuf::from(&t.worktree_path);
        let owner = t.owner(&project).to_path_buf();
        let owner = owner.as_path();
        if dir.is_dir() && is_git_repo(owner, &dir).await {
            // Where Git cannot tell, what was seen last stays.
            if let Ok((files, added, removed)) =
                read_diff_shortstat(owner, &dir, t.base_commit.as_deref()).await
                && (files > 0 || t.status == "running")
            {
                t.diff_files = files;
                t.diff_added = added;
                t.diff_removed = removed;
            }
        }
    }
    let listed = threads.into_iter().map(|thread| Listed {
        in_folder: is_kept(thread.owner(&project)),
        thread,
    });
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "git_available": git_available,
            "threads": listed.collect::<Vec<_>>(),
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
        ctrl.stop();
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
    let project = if thr.project_root.as_os_str().is_empty() {
        state.current_project()
    } else {
        thr.project_root.clone()
    };
    if !wt_dir.is_dir() || (!thr.isolated_worktree && !is_git_repo(&project, &wt_dir).await) {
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
                "diff": "This thread works in the folder itself, so what it changed is in the list of changes.",
            }),
        );
    }

    let ((files, added, removed), combined) =
        text_of_changes(&project, &wt_dir, thr.base_commit.as_deref())
            .await
            .unwrap_or_else(|why| {
                let last_seen = (thr.diff_files, thr.diff_added, thr.diff_removed);
                (last_seen, format!("Git cannot show the changes: {why}"))
            });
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

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/threads", get(list_threads).post(start::create_thread))
        .route("/api/threads/batch", post(start::create_batch_threads))
        .route("/api/threads/{id}/verify", post(review::verify_thread))
        .route("/api/threads/{id}/merge", post(review::merge_thread))
        .route("/api/threads/{id}/reject", post(review::reject_thread))
        .route("/api/threads/{id}/cancel", post(cancel_thread))
        .route("/api/threads/{id}/diff", get(get_thread_diff))
        .route("/api/threads/{id}/pr", post(pull_request::create_thread_pr))
        .route("/api/threads/{id}", delete(remove::delete_thread))
}

#[cfg(all(test, unix))]
mod access_tests;
#[cfg(all(test, unix))]
mod loss_tests;
#[cfg(all(test, unix))]
mod review_tests;
#[cfg(all(test, unix))]
mod stop_tests;
#[cfg(all(test, unix))]
mod swapped_tests;
#[cfg(test)]
mod tests;
