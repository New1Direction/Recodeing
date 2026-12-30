//! Members with a Git worktree of their own: making it, showing its diff and merging it.

use super::board::{append_board_post, bounded_str};
use super::disk::save_swarm_to_disk;
use super::{MAX_DIFF_BYTES, MERGE_CHECK_TIMEOUT, PostKind, SwarmManager, SwarmMember};
use crate::Shared;
use crate::folder_copies;
use crate::worktree_commit::{
    Refused, commit_all, git, has_open_merge, look_in, lost_with, undo_merge,
};
use crate::worktree_list::{self, OF_MEMBER, OF_SWARMS};
use recode_tape::checkout::git_command_in;
use recode_tape::redact::redact_string;
use recode_tools::HeldFolder;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

const MAX_SAME_NAME: usize = 100;

/// Where a member's worktree really is. It is in Recodeing's own folder, which the person can keep on another disk behind
/// a link. No command may make one there, so this one is followed, and none is after it.
pub(super) fn real_folder(worktree: impl AsRef<Path>) -> PathBuf {
    let folder = worktree.as_ref();
    let real = folder.canonicalize();
    real.unwrap_or_else(|_| folder.to_path_buf())
}

pub(super) async fn create_worker_worktree(
    project: &Path,
    data_dir: &Path,
    swarm_id: &str,
    member_name: &str,
) -> Result<(PathBuf, String), String> {
    let wt_parent = data_dir.join(OF_SWARMS).join(swarm_id);
    fs::create_dir_all(&wt_parent).map_err(|e| format!("create worktree dir: {e}"))?;
    let wt_parent = real_folder(wt_parent);
    let (wt_path, branch) = unused_place(project, &wt_parent, swarm_id, member_name).await?;
    worktree_list::add(project, &branch, &wt_path, "HEAD").await?;
    Ok((wt_path, branch))
}

/// Removes a worktree that nobody has worked in yet, with its branch.
pub(super) async fn discard_worktree(project: &Path, wt_path: &Path, branch: &str) {
    remove_worker_worktree(project, wt_path).await;
    let _ = git(project, &["branch", "-D", branch]).await;
}

/// A folder and a branch that nothing has yet. Those of a member that was ended, or of one with the same name, can
/// hold work that was never merged.
async fn unused_place(
    project: &Path,
    parent: &Path,
    swarm_id: &str,
    member_name: &str,
) -> Result<(PathBuf, String), String> {
    let taken = git(
        project,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
    )
    .await?;
    for number in 1..=MAX_SAME_NAME {
        let name = match number {
            1 => member_name.to_owned(),
            _ => format!("{member_name}-again{number}"),
        };
        let folder = parent.join(format!("{OF_MEMBER}{name}"));
        let branch = format!("recode/swarm-{swarm_id}-{name}");
        if !folder.exists() && !taken.lines().any(|line| line == branch) {
            return Ok((folder, branch));
        }
    }
    Err(format!(
        "{MAX_SAME_NAME} worktrees were already made for members named `{member_name}`"
    ))
}

/// Refuses to end `members` when work is lost with their worktrees. The person is asked then, and can say so.
pub(super) async fn refuse_to_lose(project: &Path, members: &[SwarmMember]) -> Result<(), Refused> {
    let mut losses = Vec::new();
    for member in members {
        let Some(folder) = member.worktree_path.as_deref().map(real_folder) else {
            continue;
        };
        if !folder.exists() {
            continue;
        }
        match lost_with(project, &folder).await {
            Ok(lost) if lost.is_empty() => {}
            Ok(lost) => losses.push(format!("@{} has {}", member.name, lost.join(" and "))),
            Err(why) => losses.push(format!(
                "Git cannot tell what @{} has in {}: {why}",
                member.name,
                folder.display()
            )),
        }
    }
    if losses.is_empty() {
        return Ok(());
    }
    let error = format!(
        "Nobody was ended, because work would be lost: {}. Merge it first, or confirm that it may be lost.",
        losses.join("; ")
    );
    Err(Refused::coded("unsaved_work", error))
}

pub(super) async fn remove_worker_worktree(project: &Path, wt_path: &Path) {
    let _ = worktree_list::remove(project, &real_folder(wt_path)).await;
}

/// The status of a member's worktree, and all that it has and the project has not, committed or not.
async fn changes_of_member(
    folder: &Path,
    project: &Path,
    branch: Option<&str>,
) -> Result<(String, String), String> {
    let status = look_in(project, folder, &["status", "--short"]).await?;
    let base = match branch {
        Some(branch) => git(project, &["merge-base", "HEAD", branch]).await?,
        None => "HEAD".to_owned(),
    };
    let diff = look_in(project, folder, &["diff", base.trim()]).await?;
    Ok((status.trim().to_owned(), diff))
}

impl SwarmManager {
    pub(crate) async fn member_diff(
        &self,
        state: &Shared,
        swarm_id: &str,
        member_name: &str,
    ) -> Result<Value, String> {
        let rec = self
            .get_swarm(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        let member = rec
            .members
            .iter()
            .find(|m| m.name == member_name)
            .ok_or_else(|| format!("Member `@{member_name}` not found."))?;
        let Some(wt_path_str) = member.worktree_path.as_deref() else {
            return Ok(json!({
                "ok": true,
                "isolated": false,
                "branch": Value::Null,
                "worktree_path": Value::Null,
                "stat": "",
                "diff": "Worker shares the main project workspace (no separate worktree diff)."
            }));
        };
        let wt_path = real_folder(wt_path_str);
        if !wt_path.exists() {
            return Err("Worker worktree path no longer exists.".to_string());
        }

        let project = state.current_project();
        let (stat, diff_text) = changes_of_member(&wt_path, &project, member.branch.as_deref())
            .await
            .map_err(|why| format!("Git cannot show the changes of `@{member_name}`: {why}"))?;
        let clean_diff = bounded_str(&redact_string(&diff_text).0, MAX_DIFF_BYTES);
        Ok(json!({
            "ok": true,
            "isolated": true,
            "branch": member.branch,
            "worktree_path": wt_path_str,
            "stat": stat,
            "diff": if clean_diff.trim().is_empty() { "No uncommitted or branch changes yet.".to_string() } else { clean_diff }
        }))
    }

    pub(crate) async fn merge_member(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        member_name: &str,
        check_cmd: Option<&str>,
    ) -> Result<Value, Refused> {
        let rec = self
            .get_swarm(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        let member = rec
            .members
            .iter()
            .find(|m| m.name == member_name)
            .ok_or_else(|| format!("Member `@{member_name}` not found."))?;
        let wt_path_str = member
            .worktree_path
            .as_deref()
            .ok_or_else(|| "Member has no isolated worktree to merge.".to_string())?;
        let branch = member
            .branch
            .as_deref()
            .ok_or_else(|| "Member has no worktree branch.".to_string())?;
        let wt_path = real_folder(wt_path_str);
        let project = state.current_project();

        let clean_check = check_cmd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(cmd_str) = clean_check.as_deref() {
            run_pre_merge_check(cmd_str, &wt_path, MERGE_CHECK_TIMEOUT).await?;
        }

        let start = folder_copies::ready(state, &project).await;
        let start =
            start.map_err(|why| format!("Nothing was merged from @{member_name}: {why}."))?;
        if start.kept.is_none() {
            refuse_unsettled_project(&project, branch).await?;
        }

        let message = format!("swarm({swarm_id}): apply @{member_name} changes");
        commit_all(&project, &wt_path, branch, &[], &message)
            .await
            .map_err(|why| {
                Refused::uncommitted(&format!("Nothing was merged from @{member_name}"), &why)
            })?;

        let before = folder_copies::before_merge(state, &project, &start, branch).await;
        let before =
            before.map_err(|why| format!("Nothing was merged from @{member_name}: {why}."))?;
        let merged = merge_branch(&project, branch).await;
        folder_copies::entered(before).await;
        let stdout = merged?;

        let check_note = clean_check
            .as_deref()
            .map(|cmd_str| format!(" (verified: `{}`)", redact_string(cmd_str).0))
            .unwrap_or_default();
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let seq = if let Ok(mut guard) = self.swarms.lock()
            && let Some(rec_mut) = guard.get_mut(swarm_id)
        {
            append_board_post(
                rec_mut,
                "coordinator",
                format!("Merged branch `{branch}` from @{member_name} into workspace{check_note}."),
                PostKind::System,
                Some(vec![member_name.to_string()]),
            );
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec_mut);
            }
            rec_mut.next_seq
        } else {
            0
        };
        if seq > 0 {
            self.emit(swarm_id, seq);
        }

        Ok(json!({
            "ok": true,
            "branch": branch,
            "check_passed": clean_check.is_some(),
            "output": if stdout.is_empty() {
                format!("Merged cleanly{check_note}.")
            } else if check_note.is_empty() {
                stdout
            } else {
                format!("{stdout}\nVerified: {}", clean_check.as_deref().unwrap_or_default())
            }
        }))
    }
}

pub(super) async fn run_pre_merge_check(
    cmd_str: &str,
    wt_path: &Path,
    limit: Duration,
) -> Result<(), String> {
    let (status, _, text, _) =
        crate::worktree_api::verify::sandbox_check(wt_path, cmd_str.to_owned(), limit, None).await;
    if status != "passed" {
        let detail = bounded_str(&redact_string(&text).0, 4096);
        return Err(format!("Pre-merge check failed: {detail}"));
    }
    Ok(())
}

async fn refuse_unsettled_project(project: &Path, branch: &str) -> Result<(), String> {
    let main_status = git(project, &["status", "--porcelain"])
        .await
        .map_err(|why| {
            format!("Nothing was merged: Git cannot tell whether your main workspace has uncommitted changes: {why}")
        })?;
    let main_dirty = !main_status.trim().is_empty();
    let merge_in_progress = has_open_merge(project)
        .await
        .map_err(|why| format!("Nothing was merged: Git cannot tell whether your main workspace has an unfinished merge: {why}"))?;
    if main_dirty || merge_in_progress {
        return Err(format!(
            "Your main workspace has uncommitted changes or an unfinished merge. Commit, stash, or checkpoint them before merging `{branch}`."
        ));
    }
    Ok(())
}

/// Merges `branch` into the project and returns what git printed. A merge that conflicts is undone.
async fn merge_branch(project: &Path, branch: &str) -> Result<String, String> {
    // Not `worktree_commit::git`: a merge prints what conflicts, so both of its outputs are told.
    let held = HeldFolder::open(project)?;
    let merge = Command::from(git_command_in(held.as_ref()))
        .args(["merge", "--no-edit", branch])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("git merge: {e}"))?;
    let stdout = String::from_utf8_lossy(&merge.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&merge.stderr).trim().to_string();
    if !merge.status.success() {
        let unmerged = git(project, &["diff", "--name-only", "--diff-filter=U"]).await;
        let conflicts: Vec<String> = unmerged
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(12)
            .map(|line| redact_string(line).0)
            .collect();
        let state = undo_merge(project, branch).await;
        let detail = if conflicts.is_empty() {
            bounded_str(&redact_string(&format!("{stdout}\n{stderr}")).0, 1024)
        } else {
            format!("Conflicting file(s): {}", conflicts.join(", "))
        };
        return Err(format!(
            "{state} The branch `{branch}` is still there to look at. {detail}"
        ));
    }
    Ok(stdout)
}
