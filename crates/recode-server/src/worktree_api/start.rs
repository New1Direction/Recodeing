//! Starting threads, one or a batch.

use super::git::{cleanup_temp_worktree, read_git_head, slugify_branch};
use super::run::run_thread_task;
use super::{
    MAX_BATCH_TASKS, MAX_BODY_BYTES, ThreadRunContext, WorktreeManager, WorktreeThread,
    derive_title, now_ms, random_short_id, resolve_server_pref_dir, update_thread_record,
};
use crate::folder_copies;
use crate::project_fs::create_project_dir;
use crate::run_access::RunAccess;
use crate::worktree_commit::has_commit;
use crate::worktree_list;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

fn default_true() -> bool {
    true
}

fn normalize_strategy(raw: Option<&str>) -> String {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("cascade") => "cascade".to_string(),
        Some("best_of_n" | "best-of-n" | "bestofn") => "best_of_n".to_string(),
        _ => "single".to_string(),
    }
}

/// The provider and the model a thread runs on: the model asked for, or the one the dashboard uses.
fn chosen_model(state: &Shared, req: &CreateThreadRequest) -> (Option<String>, String) {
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
    (routing_provider, model)
}

async fn add_thread_worktree_from(
    project: &Path,
    branch_name: &str,
    folder: &str,
    start_point: &str,
) -> Result<PathBuf, String> {
    let worktrees = create_project_dir(project, Path::new(worktree_list::IN_PROJECT))?;
    let wt_dir = worktrees.join(folder);
    worktree_list::add(project, branch_name, &wt_dir, start_point).await?;
    Ok(wt_dir)
}

#[cfg(test)]
pub(super) async fn add_thread_worktree(
    project: &Path,
    branch_name: &str,
    folder: &str,
) -> Result<PathBuf, String> {
    add_thread_worktree_from(project, branch_name, folder, "HEAD").await
}

pub(super) fn starting_thread(
    run: &ThreadRunContext,
    title: String,
    mode: String,
) -> WorktreeThread {
    let now = now_ms();
    WorktreeThread {
        id: run.id.clone(),
        title,
        prompt: run.prompt.clone(),
        branch: run.branch.clone(),
        worktree_path: run.work_dir.display().to_string(),
        project_root: run.project_root.clone(),
        isolated_worktree: run.isolated_worktree,
        status: "running".to_string(),
        model: run.model.clone().unwrap_or_else(|| "default".to_string()),
        mode,
        strategy: run.strategy.clone(),
        verify_command: run.verify_command.clone(),
        verify_status: "pending".to_string(),
        verify_output: String::new(),
        review_status: "pending".to_string(),
        review_findings: Vec::new(),
        model_findings: Vec::new(),
        attempts: Vec::new(),
        human_verdict: None,
        preference_pairs_recorded: 0,
        base_commit: run.base_commit.clone(),
        created_at_ms: now,
        updated_at_ms: now,
        diff_added: 0,
        diff_removed: 0,
        diff_files: 0,
        output_tail: format!("Starting `{}` verified thread…", run.strategy),
        error: None,
        access_note: None,
        copy_note: None,
    }
}

pub(super) fn thread_access(state: &Arc<Shared>, id: &str) -> RunAccess {
    RunAccess::from_now_on(state, note_on_card(&state.worktree_manager, id))
}

pub(super) fn note_on_card(
    manager: &Arc<WorktreeManager>,
    id: &str,
) -> impl Fn(String) + Send + Sync + use<> {
    let (manager, id) = (Arc::clone(manager), id.to_owned());
    move |note| update_thread_record(&manager, &id, |thread| thread.access_note = Some(note))
}

async fn spawn_one_thread(
    state: &Arc<Shared>,
    req: CreateThreadRequest,
) -> Result<WorktreeThread, String> {
    spawn_one_thread_from(state, req, "HEAD", false).await
}

async fn spawn_one_thread_from(
    state: &Arc<Shared>,
    req: CreateThreadRequest,
    start_point: &str,
    require_isolation: bool,
) -> Result<WorktreeThread, String> {
    state.worktree_manager.ensure_hydrated(state);
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("Thread prompt cannot be empty".to_string());
    }
    state.worktree_manager.check_room()?;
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
    let no_worktree = |why| {
        format!(
            "Not started: the thread would have changed your own files, because it could not get a worktree: {why}"
        )
    };
    let mut start = folder_copies::Start::default();
    if req.isolated_worktree {
        start = folder_copies::ready(state, &project).await.map_err(|why| {
            format!(
                "Not started: {why}. Without a copy of its own, one agent at a time can work in the folder itself."
            )
        })?;
    }
    // A commit made since is of another thread that begins now.
    let base_commit = match &start.kept {
        Some(kept) => Some(kept.clone()),
        None => read_git_head(&project).await,
    };

    if req.isolated_worktree {
        let committed = has_commit(&project).await.map_err(no_worktree)?;
        if committed {
            let safe_start = if start_point != "HEAD"
                && !start_point.is_empty()
                && !start_point.starts_with('-')
                && start_point
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.'))
                && crate::worktree_commit::git(&project, &["rev-parse", "--verify", start_point])
                    .await
                    .is_ok()
            {
                start_point
            } else {
                start.kept.as_deref().unwrap_or("HEAD")
            };
            work_dir = add_thread_worktree_from(
                &project,
                &branch_name,
                &format!("{slug}-{short}"),
                safe_start,
            )
            .await
            .map_err(no_worktree)?;
            created_isolated = true;
        } else if require_isolation {
            return Err(
                "Not started: the thread needs a copy of its own, and the repository of this project has no commit yet to make one from."
                    .to_owned(),
            );
        } else {
            start.note = Some("Works in your project folder itself: its repository has no commit yet to make a copy from.".to_owned());
        }
    }

    let (routing_provider, model) = chosen_model(state, &req);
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
    let title = req
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| derive_title(&prompt));
    let mgr = state.worktree_manager.clone();
    let live_mode = state.live_manager.is_some();
    let access = thread_access(state, &id);
    let model_opt = if model == "default" {
        None
    } else {
        Some(model)
    };
    let pref_dir = resolve_server_pref_dir(state);
    let run = ThreadRunContext {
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
        access: Arc::new(access),
        provider: routing_provider,
        model: model_opt,
        strategy,
        verify_command: verify_cmd_clean,
        fast_model: req.fast_model,
        strong_model: req.strong_model,
        candidates: req.candidates.unwrap_or(2),
        adversarial_review: req.adversarial_review.unwrap_or(true),
        pref_dir,
        stop: Arc::default(),
    };
    let mut thread = starting_thread(&run, title, mode);
    thread.copy_note = start.note;
    list_and_run(state, run, thread).await
}

/// Spawns one strictly isolated worktree thread on behalf of a plugin holding `sessions:spawn`.
/// Fail-closed: never falls back to the main workspace and never runs a plugin-supplied
/// `verify_command`.
pub(crate) async fn spawn_plugin_thread(
    state: &Arc<Shared>,
    prompt: String,
    title: Option<String>,
) -> Result<WorktreeThread, recode_press::plugin::PluginError> {
    let req = CreateThreadRequest {
        prompt,
        title,
        branch: None,
        isolated_worktree: true,
        model: None,
        mode: Some("smart".to_owned()),
        strategy: Some("single".to_owned()),
        verify_command: None,
        fast_model: None,
        strong_model: None,
        candidates: None,
        adversarial_review: Some(true),
    };
    spawn_one_thread_from(state, req, "HEAD", true)
        .await
        .map_err(recode_press::plugin::PluginError::Store)
}

/// Spawns an owner-initiated follow-up revision thread branched from `start_branch` (when present)
/// so inline diff review feedback builds on top of the original worktree's changes.
pub(crate) async fn spawn_followup_thread(
    state: &Arc<Shared>,
    prompt: String,
    title: Option<String>,
    isolated_worktree: bool,
    start_branch: &str,
    verify_command: Option<String>,
) -> Result<WorktreeThread, recode_press::plugin::PluginError> {
    let req = CreateThreadRequest {
        prompt,
        title,
        branch: None,
        isolated_worktree,
        model: None,
        mode: Some("smart".to_owned()),
        strategy: Some("single".to_owned()),
        verify_command,
        fast_model: None,
        strong_model: None,
        candidates: None,
        adversarial_review: Some(true),
    };
    spawn_one_thread_from(state, req, start_branch, false)
        .await
        .map_err(recode_press::plugin::PluginError::Store)
}

/// Lets a thread run when it is its turn, once it is on the list. An `Err` leaves nothing of it.
async fn list_and_run(
    state: &Arc<Shared>,
    run: ThreadRunContext,
    thread: WorktreeThread,
) -> Result<WorktreeThread, String> {
    let listed = state
        .worktree_manager
        .list(thread.clone(), Arc::clone(&run.stop));
    if let Err(full) = listed {
        // Others were asked for while this one got its worktree.
        if run.isolated_worktree {
            cleanup_temp_worktree(&run.project_root, &run.work_dir, &run.branch).await;
        }
        return Err(full);
    }

    let sem = state.agent_run_semaphore.clone();
    tokio::spawn(async move {
        let Ok(_permit) = sem.acquire_owned().await else {
            return;
        };
        if run.stop.is_stopped() {
            return;
        }
        run_thread_task(run).await;
    });

    Ok(thread)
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
    let mut not_started = Vec::new();
    for task in clean_tasks {
        let single_req = CreateThreadRequest {
            prompt: task.clone(),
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
        match spawn_one_thread(&state, single_req).await {
            Ok(thr) => created.push(thr),
            Err(error) => not_started.push(json!({ "task": task, "error": error })),
        }
    }
    if created.is_empty() {
        let answer = json!({ "error": not_started[0]["error"], "not_started": not_started });
        return json_response(&state, StatusCode::BAD_REQUEST, answer);
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "count": created.len(),
            "threads": created,
            "not_started": not_started,
        }),
    )
}
