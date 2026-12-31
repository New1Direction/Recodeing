//! Opening a pull request from a thread.

use super::{derive_title, push, update_thread_record};
use crate::chat_visuals_assets::ship_api::ship_run::open_pull_request;
use crate::worktree_commit::{Refused, commit_all};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::Coded;
use recode_tools::folder_copies::is_kept;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    let project = thr.owner(&state.current_project()).to_path_buf();
    if is_kept(&project) {
        let why = "This folder is not a GitHub project, so there is no pull request to open. \
                   Merge brings the changes into the folder.";
        let answer = json!({ "error": why, "code": "no_pull_request" });
        return json_response(&state, StatusCode::BAD_REQUEST, answer);
    }
    if which::which("gh").is_err() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "GitHub CLI (`gh`) is not installed." }),
        );
    }

    let wt_dir = PathBuf::from(&thr.worktree_path);
    // One that Git cannot use is refused at the commit, with the reason.
    if !wt_dir.is_dir() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Worktree directory is unavailable." }),
        );
    }

    let pr_body = push::text_of_pull_request(&thr);
    if let Err(refused) = push::check_pull_request(&thr.title, &pr_body) {
        let answer = json!({ "error": refused.to_string(), "code": refused.code() });
        return json_response(&state, StatusCode::BAD_REQUEST, answer);
    }

    let message = format!("feat: {}", derive_title(&thr.title));
    if let Err(refused) = commit_and_push(&project, &wt_dir, &thr.branch, &message).await {
        return json_response(&state, StatusCode::BAD_REQUEST, refused.view());
    }

    match open_pull_request(&project, &wt_dir, &thr.title, &pr_body, false).await {
        Ok(url) => {
            update_thread_record(&state.worktree_manager, &id, |t| {
                t.human_verdict = Some("pr_opened".to_string());
            });
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "url": url, "branch": thr.branch }),
            )
        }
        Err(why) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": why })),
    }
}

/// Pushes the thread's branch with everything that is in its worktree. An `Err` says why nothing was pushed.
pub(super) async fn commit_and_push(
    project: &Path,
    wt_dir: &Path,
    branch: &str,
    message: &str,
) -> Result<(), Refused> {
    commit_all(project, wt_dir, branch, &[], message)
        .await
        .map_err(|why| Refused::uncommitted("Nothing was pushed", &why))?;
    push::send_in(project, wt_dir, &format!("refs/heads/{branch}"))
        .await
        .map_err(|why| format!("Could not push branch: {why}").into())
}
