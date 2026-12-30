//! What a person decides about a thread: check it again, merge it or reject it.

use super::git::{
    Changes, cleanup_temp_worktree, path_strictly_inside_worktrees, read_worktree_diff_detail,
};
use super::verify::{rejected_beside, run_verify_step};
use super::{WorktreeThread, derive_title, now_ms, resolve_server_pref_dir, update_thread_record};
use crate::folder_copies;
use crate::worktree_commit::{
    OWN_NAME, Refused, commit_all, current_branch, git, has_open_merge, undo_merge,
};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::Coded;
use recode_tape::preference::{
    CandidateTrace, PREFERENCE_SCHEMA, PreferencePair, ReviewFinding, append_preference_pair,
    audit_diff_hygiene, count_critical_findings, make_pair_id, repo_fingerprint_for,
};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

    let project = if thr.project_root.as_os_str().is_empty() {
        state.current_project()
    } else {
        thr.project_root.clone()
    };
    let changes =
        match read_worktree_diff_detail(&project, &wt_dir, thr.base_commit.as_deref()).await {
            Ok(changes) => changes,
            Err(why) => {
                let error = format!("Nothing was checked: Git cannot tell what was changed: {why}");
                return json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": error }));
            }
        };
    let (changed_files, diff, files, added, removed) = changes;
    let findings = findings_now(&thr, audit_diff_hygiene(&diff, &changed_files));
    let explicit = req.verify_command.or(thr.verify_command.clone());
    let (v_status, _v_code, v_output, v_cmd) =
        run_verify_step(&wt_dir, explicit.as_deref(), &changed_files, None).await;
    let review_status = review_status_now(&thr, &findings);
    let next_status = if thr.status == "merged" || thr.status == "rejected" {
        thr.status.clone()
    } else if v_status == "failed" || review_status != "clean" {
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
        t.review_status = review_status.to_string();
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
    // One that Git cannot use is refused at the commit, with the reason.
    if !wt_dir.is_dir() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Worktree directory is unavailable." }),
        );
    }

    // The folder as it is now, so that nothing the person changed since is in the way.
    let start = match folder_copies::ready(&state, &project).await {
        Ok(start) => start,
        Err(why) => {
            let refused = Refused::coded(why.code(), format!("Nothing was merged: {why}."));
            return json_response(&state, StatusCode::CONFLICT, refused.view());
        }
    };
    let into = match branch_to_merge_into(&project).await {
        Ok(into) => into,
        Err(refused) => return json_response(&state, StatusCode::CONFLICT, refused.view()),
    };

    let (changed_files, diff, files, added, removed) =
        changes_or_last_seen(&project, &thr, &wt_dir).await;

    let message = format!("feat: {}", derive_title(&thr.title));
    if let Err(why) = commit_all(&project, &wt_dir, &thr.branch, OWN_NAME, &message).await {
        let what = "Nothing was merged, and the thread's worktree is kept";
        let refused = Refused::uncommitted(what, &why);
        return json_response(&state, StatusCode::BAD_REQUEST, refused.view());
    }

    if let Err(refused) = merge_into(&state, &project, &start, &thr.branch).await {
        return json_response(&state, StatusCode::CONFLICT, refused.view());
    }
    let into = folder_copies::name_of_place(&project, into);

    cleanup_temp_worktree(&project, &wt_dir, &thr.branch).await;
    folder_copies::tidy(&project);

    let candidate = thread_candidate(&thr, diff, changed_files, added, removed);
    let pairs_added = record_merge(&state, &project, &thr, candidate);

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
            "into": into,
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
    let (changed_files, diff, files, added, removed) =
        changes_or_last_seen(&project, &thr, &wt_dir).await;

    let candidate = thread_candidate(&thr, diff, changed_files, added, removed);
    let pairs_added = record_rejection(&state, &project, &thr, candidate, req.reason.as_deref());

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

/// What is found when the check runs again. The review does not, so what a model found stays, also when the files
/// have changed since.
pub(super) fn findings_now(
    thr: &WorktreeThread,
    by_rules: Vec<ReviewFinding>,
) -> Vec<ReviewFinding> {
    [by_rules, thr.model_findings.clone()].concat()
}

pub(super) fn review_status_now(thr: &WorktreeThread, findings: &[ReviewFinding]) -> &'static str {
    if count_critical_findings(findings) > 0 {
        "flagged"
    } else if thr.review_status == "not_reviewed" {
        "not_reviewed"
    } else {
        "clean"
    }
}

/// What the thread changed. When its folder is gone or Git cannot tell, only the numbers it had.
async fn changes_or_last_seen(project: &Path, thr: &WorktreeThread, folder: &Path) -> Changes {
    if folder.is_dir()
        && let Ok(changes) =
            read_worktree_diff_detail(project, folder, thr.base_commit.as_deref()).await
    {
        return changes;
    }
    let (files, added, removed) = (thr.diff_files, thr.diff_added, thr.diff_removed);
    (Vec::new(), String::new(), files, added, removed)
}

/// The branch that a merge would go to. The thread's own branch is deleted after it, so there must be one.
async fn branch_to_merge_into(project: &Path) -> Result<String, Refused> {
    let open_merge = match has_open_merge(project).await {
        Ok(false) => None,
        Ok(true) => Some("Your project has a merge that is not finished. Commit or abort it, then merge the thread.".to_owned()),
        Err(why) => Some(format!("Nothing was merged: Git cannot tell whether your project has an unfinished merge: {why}")),
    };
    if let Some(error) = open_merge {
        return Err(error.into());
    }
    let into = current_branch(project).await.map_err(|why| {
        format!("Nothing was merged: Git cannot tell which branch your project is on: {why}")
    })?;
    into.ok_or_else(|| {
        let error = "Nothing was merged: your project is on no branch (detached HEAD), so the merge would be lost at the next checkout. Check out a branch, or make one with `git switch -c <name>`, then merge the thread.";
        Refused::coded("detached_head", error.to_owned())
    })
}

/// Merges what was committed on `branch` into the folder that `start` is of, with an entry in its list of changes when it
/// has no repository.
async fn merge_into(
    state: &Shared,
    project: &Path,
    start: &folder_copies::Start,
    branch: &str,
) -> Result<(), Refused> {
    let nothing = |why| Refused::from(format!("Nothing was merged: {why}."));
    let before = folder_copies::before_merge(state, project, start, branch).await;
    let before = before.map_err(nothing)?;
    let merged = merge_branch(project, branch).await;
    folder_copies::entered(before).await;
    merged.map_err(Refused::from)
}

/// [`merge_into`] the folder `project` as it is now.
#[cfg(feature = "labs")]
pub(crate) async fn take_over(state: &Shared, project: &Path, branch: &str) -> Result<(), Refused> {
    let start = folder_copies::ready(state, project).await;
    let start = start.map_err(|why| Refused::from(format!("Nothing was merged: {why}.")))?;
    merge_into(state, project, &start, branch).await
}

async fn merge_branch(project: &Path, branch: &str) -> Result<(), String> {
    let merge = ["merge", "--no-ff", "--no-edit", branch];
    match git(project, &[OWN_NAME, &merge].concat()).await {
        Ok(_) => Ok(()),
        Err(details) => Err(format!("{} {details}", undo_merge(project, branch).await)),
    }
}

fn thread_candidate(
    thr: &WorktreeThread,
    diff: String,
    changed_files: Vec<String>,
    added: u64,
    removed: u64,
) -> CandidateTrace {
    CandidateTrace {
        label: thr.branch.clone(),
        provider: None,
        model: Some(thr.model.clone()),
        diff,
        changed_files,
        diff_added: added,
        diff_removed: removed,
        verify_ok: thr.verify_status == "passed",
        verify_skipped: thr.verify_status == "skipped",
        verify_exit_code: None,
        verify_output: thr.verify_output.clone(),
        elapsed_ms: now_ms().saturating_sub(thr.created_at_ms),
        output_excerpt: thr.output_tail.clone(),
        review_findings: thr.review_findings.clone(),
    }
}

fn record_merge(
    state: &Shared,
    project: &Path,
    thr: &WorktreeThread,
    chosen: CandidateTrace,
) -> usize {
    let mut pairs_added = 0usize;
    if let Some(pref_dir) = resolve_server_pref_dir(state)
        && (!chosen.diff.trim().is_empty() || !chosen.changed_files.is_empty())
    {
        let rejected = state
            .worktree_manager
            .candidate_traces
            .lock()
            .ok()
            .and_then(|g| rejected_beside(&chosen, g.get(&thr.id)?).cloned())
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
            repo_fingerprint: repo_fingerprint_for(project),
            verify_command: thr.verify_command.clone().unwrap_or_default(),
            chosen,
            rejected,
            human_verdict: Some("merged".to_string()),
        };
        if append_preference_pair(&pref_dir, &pair).is_ok() {
            pairs_added = 1;
        }
    }
    pairs_added
}

fn record_rejection(
    state: &Shared,
    project: &Path,
    thr: &WorktreeThread,
    candidate: CandidateTrace,
    reason: Option<&str>,
) -> usize {
    let mut pairs_added = 0usize;
    if let Some(pref_dir) = resolve_server_pref_dir(state) {
        let reject_reason = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Rejected in Verified PR Inbox");
        let rejected = CandidateTrace {
            verify_output: format!("{}\nRejection reason: {reject_reason}", thr.verify_output),
            ..candidate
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
            repo_fingerprint: repo_fingerprint_for(project),
            verify_command: thr.verify_command.clone().unwrap_or_default(),
            chosen,
            rejected,
            human_verdict: Some("rejected".to_string()),
        };
        if append_preference_pair(&pref_dir, &pair).is_ok() {
            pairs_added = 1;
        }
    }
    pairs_added
}
