//! Taking a thread off the list. Its worktree and its branch go with it.

use super::git::{cleanup_temp_worktree, path_strictly_inside_worktrees};
use crate::worktree_commit::{Refused, lost_with_branch};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DeleteThreadQuery {
    /// The person knows that work which is nowhere else is lost.
    #[serde(default)]
    discard_work: bool,
}

pub(crate) async fn delete_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<DeleteThreadQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let not_found = || {
        json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Thread not found" }),
        )
    };
    let manager = &state.worktree_manager;
    let Some(thread) = manager.snapshot().into_iter().find(|t| t.id == id) else {
        return not_found();
    };
    let project = state.current_project();
    let folder = PathBuf::from(&thread.worktree_path);
    let goes_too = thread.isolated_worktree && path_strictly_inside_worktrees(&project, &folder);
    // Before anything is stopped or taken away.
    if goes_too
        && !query.discard_work
        && let Err(refused) = refuse_to_lose(&project, &folder, &thread.branch).await
    {
        return json_response(&state, StatusCode::CONFLICT, refused.view());
    }

    if let Ok(mut controls) = manager.controls.lock()
        && let Some(control) = controls.remove(&id)
    {
        control.stop();
    }
    let was_there = manager.threads.lock().is_ok_and(|mut threads| {
        let before = threads.len();
        threads.retain(|thread| thread.id != id);
        threads.len() < before
    });
    if !was_there {
        return not_found();
    }
    manager.delete_persisted(&id);
    if goes_too {
        cleanup_temp_worktree(&project, &folder, &thread.branch).await;
    }
    json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
}

async fn refuse_to_lose(project: &Path, folder: &Path, branch: &str) -> Result<(), Refused> {
    let what = match lost_with_branch(project, folder, branch).await {
        Ok(lost) if lost.is_empty() => return Ok(()),
        Ok(lost) => format!("the thread has {}", lost.join(" and ")),
        Err(why) => format!("Git cannot tell what the thread has: {why}"),
    };
    let error = format!(
        "Nothing was removed, because work would be lost: {what}. Merge it first, or confirm that it may be lost."
    );
    Err(Refused::coded("unsaved_work", error))
}
