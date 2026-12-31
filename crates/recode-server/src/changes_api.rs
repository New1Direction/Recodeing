//! Interactive diff inspection, per-file revert, and non-destructive checkpoints and rewind. In a project with a
//! repository the files are compared with the last commit, in any other folder with how they were before agents
//! changed them ([`plain`]).

use crate::chat_visuals_assets::file_tour_api::counted;
use crate::chat_visuals_assets::ship_api::ship_run::open_pull_request;
use crate::worktree_api::push;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::Coded;
use recode_gate::programs;
use recode_tape::checkout::command_with_git;
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

pub(crate) mod branch;
#[cfg(test)]
mod checkpoint_tests;
mod checkpoints;
mod commit;
mod conflict;
mod findings;
mod git;
pub(crate) mod moment;
mod new_files;
mod part;
mod plain;
mod revert;
mod snapshot;
mod view;
pub(crate) mod winner;
pub(crate) use checkpoints::{
    FilesGate, create_checkpoint, parsed_up_to, rewind_checkpoint, tell_refused, to_the_end,
};
pub(crate) use commit::commit_changes;
use git::{current_branch, is_git_repo};
use plain::ChangesUnknown;
pub(crate) use plain::{between, has_repository, keep_changes};
pub(crate) use revert::{revert_file, revert_hunk, revert_line, stage_hunk};
#[cfg(test)]
pub(crate) use snapshot::{Moment, act};
pub(crate) use view::ChangedFileView;
use view::{Wanted, collect_changed_files, collect_changes_fast, diff_of, files_in};

const MAX_BODY_BYTES: usize = 16 * 1024;

fn safe_rel_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                if seg == ".git" {
                    return None;
                }
                clean.push(seg);
            }
            _ => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ChangesQuery {
    #[serde(default)]
    worktree_id: Option<String>,
    /// Only this file, with the whole text of its change.
    #[serde(default)]
    file: Option<String>,
}

pub(crate) async fn get_changes(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<ChangesQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let wanted = query.file.map_or(Wanted::List, Wanted::Only);
    let (status, view) = changes_view_for(&state, query.worktree_id.as_deref(), wanted).await;
    json_response(&state, status, view)
}

/// What the Changes panel shows: the changed files and the checkpoints (for the main workspace
/// or a named worktree thread when `worktree_id` is supplied).
async fn changes_view_for(
    state: &Shared,
    worktree_id: Option<&str>,
    wanted: Wanted,
) -> (StatusCode, serde_json::Value) {
    let project_root = state.current_project();
    let (target_dir, resolved_wt_id, wt_base_commit) = if let Some(wt_id) =
        worktree_id.filter(|s| !s.trim().is_empty())
    {
        state.worktree_manager.ensure_hydrated(state);
        let Some(thr) = state
            .worktree_manager
            .snapshot()
            .into_iter()
            .find(|t| t.id == wt_id)
        else {
            return (
                StatusCode::NOT_FOUND,
                json!({ "error": "worktree_not_found", "message": "Worktree thread not found." }),
            );
        };
        let wt_dir = PathBuf::from(&thr.worktree_path);
        let allowed_root = project_root.join(crate::worktree_list::IN_PROJECT);
        let contained = thr.isolated_worktree
            && wt_dir.starts_with(&allowed_root)
            && crate::worktree_list::check_place(&wt_dir).is_ok()
            && recode_tape::checkout::Checkout::open_worktree(&project_root, &wt_dir).is_ok();
        if !contained {
            return (
                StatusCode::FORBIDDEN,
                json!({
                    "error": "worktree_outside_project",
                    "message": "Worktree path is not a verified isolated worktree inside the active project.",
                }),
            );
        }
        (wt_dir, Some(thr.id), thr.base_commit)
    } else {
        (project_root.clone(), None, None)
    };
    let checkpoints = match (&resolved_wt_id, &wanted) {
        (None, Wanted::List) => checkpoints::listed(state, &target_dir).await,
        _ => serde_json::Value::Array(Vec::new()),
    };
    // A copy that an agent works in always has a repository.
    let with_git = resolved_wt_id.is_some() || plain::has_repository(state, &target_dir);
    let changes = match with_git {
        true => collect_changes_fast(&target_dir, &wanted).await,
        false => Ok(None),
    };
    let plain = match &changes {
        Ok(None) => plain::changes(state, &target_dir, wanted.clone())
            .await
            .map_err(|why| why.to_string()),
        _ => Ok(plain::Plain::default()),
    };
    let (changes, plain) = match changes.and_then(|changes| Ok((changes, plain?))) {
        Ok(found) => found,
        Err(msg) => {
            let message = redact_string(&msg).0;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "changes_failed", "message": message }),
            );
        }
    };
    let is_git_repo = changes.is_some();
    let (branch, mut files, more, outside) = match changes {
        Some(found) => (Some(found.branch), found.files, found.more, found.outside),
        None => (None, plain.files, plain.more, Default::default()),
    };
    // What the agent did in its copy is also what it committed there.
    if resolved_wt_id.is_some()
        && let Some(base) = &wt_base_commit
        && let Ok(Some(all)) = diff_of(&target_dir, &[base], &[]).await
    {
        let new = files.into_iter().filter(|file| file.untracked);
        let done = files_in(&all, &wanted).into_iter();
        files = done
            .filter(|file| !wanted.leaves_out(&file.path))
            .chain(new)
            .collect();
        files.sort_by(|one, other| one.path.cmp(&other.path));
    }
    if let (Wanted::Only(name), true) = (&wanted, files.is_empty()) {
        let message = format!("`{name}` is as it was. There is nothing to show.");
        return (
            StatusCode::NOT_FOUND,
            json!({ "error": "not_changed", "message": redact_string(&message).0 }),
        );
    }
    (
        StatusCode::OK,
        json!({
            "is_git_repo": is_git_repo,
            "branch": branch,
            "project": target_dir.to_string_lossy(),
            "worktree_id": resolved_wt_id,
            "files": files,
            "more": more,
            "more_omitted": more > 0,
            "outside": outside,
            "notes": plain.notes,
            "checkpoints": checkpoints,
        }),
    )
}

async fn changes_view(state: &Shared) -> (StatusCode, serde_json::Value) {
    changes_view_for(state, None, Wanted::List).await
}

pub(crate) async fn push_changes(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    if let Err((status, answer)) =
        plain::refuse_without_repository(&state, &project, "Nothing was pushed").await
    {
        return json_response(&state, status, answer);
    }
    push::push_plainly(&state, &project).await
}

/// The changed files of `project`, all with their text.
async fn changed_files(
    state: &Shared,
    project: &Path,
) -> Result<Vec<view::ChangedFileView>, String> {
    match plain::has_repository(state, project) {
        true => collect_changed_files(project, &Wanted::All).await,
        false => plain::changes(state, project, Wanted::All)
            .await
            .map(|found| found.files)
            .map_err(|why| why.to_string()),
    }
}

/// The changed files of `project` with their whole text: since the last commit, in the commits `range`, or by agents when
/// it has no repository.
pub(crate) async fn files_changed_in(
    state: &Shared,
    project: &Path,
    range: Option<&str>,
) -> Result<Vec<ChangedFileView>, ChangesUnknown> {
    let range = range.filter(|_| plain::has_repository(state, project));
    let Some(range) = range else {
        return changed_files(state, project).await.map_err(ChangesUnknown);
    };
    let diff = diff_of(project, &[range], &[])
        .await
        .map_err(ChangesUnknown)?;
    let unreadable = || ChangesUnknown(format!("Git cannot read {range} in this folder."));
    let diff = diff.ok_or_else(unreadable)?;
    Ok(files_in(&diff, &Wanted::All))
}

#[derive(Debug, Default, Deserialize)]
struct ReviewChangesRequest {
    #[serde(default)]
    path: Option<String>,
}

pub(crate) async fn review_changes(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req = if body.is_empty() {
        ReviewChangesRequest::default()
    } else {
        serde_json::from_slice::<ReviewChangesRequest>(&body).unwrap_or_default()
    };
    let target_filter = req
        .path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let project = state.current_project();
    let files = match changed_files(&state, &project).await {
        Ok(files) => files,
        Err(said) => {
            let message = format!("Nothing was reviewed: {}", redact_string(&said).0);
            let answer = json!({ "error": "changes_failed", "message": message });
            return json_response(&state, StatusCode::INTERNAL_SERVER_ERROR, answer);
        }
    };
    let count = files
        .iter()
        .filter(|f| target_filter.as_deref().is_none_or(|p| f.path == p))
        .count();
    let findings = findings::in_changes(&files, target_filter.as_deref());
    let looked = format!("Looked at {}", counted(count, "changed file"));
    let summary = match (count, findings.len()) {
        (0, _) => "Nothing has changed, so there is nothing to look at.".to_owned(),
        (_, 0) => format!("{looked}. None of the known problems is in the lines that were added."),
        (_, found) => format!("{looked} and found {}.", counted(found, "possible problem")),
    };

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "files_reviewed": count,
            "summary": summary,
            "findings": findings,
        }),
    )
}

#[derive(Debug, Deserialize)]
pub(crate) struct CreatePrRequest {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct CiLogsRequest {
    #[serde(default)]
    run_id: Option<String>,
}

pub(crate) async fn get_pr_status(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let is_git = plain::has_repository(&state, &project) && is_git_repo(&project).await;
    let gh_available = which::which("gh").is_ok();
    if !is_git || !gh_available {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": is_git,
                "gh_available": gh_available,
                "branch": "",
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    }
    let branch = current_branch(&project).await;
    let mut cmd = Command::from(command_with_git("gh"));
    cmd.args([
        "pr",
        "view",
        "--json",
        "number,title,url,state,headRefName,baseRefName,statusCheckRollup,reviewDecision",
    ])
    .current_dir(&project);

    let Ok(out) = programs::output_within(&mut cmd, Duration::from_secs(6)).await else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": true,
                "gh_available": true,
                "branch": branch,
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    };
    if !out.status.success() {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": true,
                "gh_available": true,
                "branch": branch,
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    }
    let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "is_git_repo": true,
                "gh_available": true,
                "branch": branch,
                "has_pr": false,
                "pr": serde_json::Value::Null,
            }),
        );
    };
    let checks: Vec<serde_json::Value> = raw
        .get("statusCheckRollup")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|c| {
                    let name = c
                        .get("name")
                        .or_else(|| c.get("context"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("check");
                    let state_str = c
                        .get("status")
                        .or_else(|| c.get("state"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let conclusion = c.get("conclusion").and_then(|v| v.as_str()).unwrap_or("");
                    let link = c
                        .get("detailsUrl")
                        .or_else(|| c.get("targetUrl"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    json!({
                        "name": name,
                        "state": state_str,
                        "conclusion": conclusion,
                        "link": link,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "is_git_repo": true,
            "gh_available": true,
            "branch": branch,
            "has_pr": true,
            "pr": {
                "number": raw.get("number").cloned().unwrap_or(json!(0)),
                "title": raw.get("title").cloned().unwrap_or(json!("")),
                "url": raw.get("url").cloned().unwrap_or(json!("")),
                "state": raw.get("state").cloned().unwrap_or(json!("OPEN")),
                "head": raw.get("headRefName").cloned().unwrap_or(json!("")),
                "base": raw.get("baseRefName").cloned().unwrap_or(json!("main")),
                "review": raw.get("reviewDecision"),
                "checks": checks,
            },
        }),
    )
}

pub(crate) async fn create_pr(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > 32 * 1024 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "PR body too large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<CreatePrRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON PR request" }),
        );
    };
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "PR title is required" }),
        );
    }
    let project = state.current_project();
    let branch = current_branch(&project).await;
    if matches!(branch.as_str(), "main" | "master") {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Create a feature branch before opening a PR from main/master" }),
        );
    }
    if which::which("gh").is_err() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "GitHub CLI (`gh`) is not installed" }),
        );
    }
    let body_text = req
        .body
        .unwrap_or_else(|| "Automated pull request from Recodeing.".to_string());
    if let Err(refused) = push::check_pull_request(&title, &body_text) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": refused.to_string(), "code": refused.code() }),
        );
    }
    match open_pull_request(&project, &project, &title, &body_text, req.draft).await {
        Ok(url) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "url": url, "message": "Pull request created." }),
        ),
        Err(why) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": why })),
    }
}

/// A GitHub Actions run id: digits only, at most the length of a `u64`.
fn is_run_id(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 20 && raw.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) async fn get_ci_logs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req = if body.is_empty() {
        CiLogsRequest::default()
    } else {
        serde_json::from_slice::<CiLogsRequest>(&body).unwrap_or_default()
    };
    let project = state.current_project();
    let is_git = plain::has_repository(&state, &project) && is_git_repo(&project).await;
    if !is_git || which::which("gh").is_err() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "There is no pull request to look at: that takes a project on GitHub and its program `gh`." }),
        );
    }
    let branch = current_branch(&project).await;
    let mut run_id = req
        .run_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    // The id becomes a `gh` argument, so anything but digits (a flag, for example) is refused.
    if run_id.as_deref().is_some_and(|id| !is_run_id(id)) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "run_id must be a numeric GitHub Actions run id." }),
        );
    }
    let mut run_name = String::from("CI run");

    if run_id.is_none() {
        let mut list_cmd = Command::from(command_with_git("gh"));
        list_cmd
            .args([
                "run",
                "list",
                "--branch",
                &branch,
                "--limit",
                "5",
                "--json",
                "databaseId,conclusion,name",
            ])
            .current_dir(&project);
        if let Ok(out) = programs::output_within(&mut list_cmd, Duration::from_secs(6)).await
            && out.status.success()
            && let Ok(arr) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout)
        {
            let target = arr
                .iter()
                .find(|r| r.get("conclusion").and_then(|v| v.as_str()) == Some("failure"))
                .or_else(|| arr.first());
            if let Some(item) = target {
                if let Some(id_num) = item.get("databaseId").and_then(|v| v.as_u64()) {
                    run_id = Some(id_num.to_string());
                }
                if let Some(n) = item.get("name").and_then(|v| v.as_str()) {
                    run_name = n.to_string();
                }
            }
        }
    }

    let Some(id_str) = run_id else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "run_id": serde_json::Value::Null, "name": "", "log": "No recent workflow runs found for this branch." }),
        );
    };

    let mut view_cmd = Command::from(command_with_git("gh"));
    view_cmd
        .args(["run", "view", &id_str, "--log-failed"])
        .current_dir(&project);
    let log = match programs::output_within(&mut view_cmd, Duration::from_secs(10)).await {
        Ok(out) => {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = text.lines().collect();
            let tail = if lines.len() > 150 {
                lines[lines.len() - 150..].join("\n")
            } else {
                lines.join("\n")
            };
            recode_tape::redact::redact_string(tail.trim()).0
        }
        _ => "Timed out fetching CI logs.".to_string(),
    };

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "run_id": id_str,
            "name": run_name,
            "log": log,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_ids_are_digits_only_so_they_cannot_be_read_as_gh_flags() {
        assert!(is_run_id("46513398808"));
        assert!(!is_run_id(""));
        assert!(!is_run_id("--web"));
        assert!(!is_run_id("-R owner/repo"));
        assert!(!is_run_id("123 --web"));
        assert!(!is_run_id("123456789012345678901"));
    }
}
