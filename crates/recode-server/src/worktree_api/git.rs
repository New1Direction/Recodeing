//! The Git worktrees of threads: making a branch name, reading what changed, taking a result over, and cleaning up.

use crate::worktree_commit::{OWN_NAME, commit_all, git, git_in, look_in};
use crate::worktree_list;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub(super) fn slugify_branch(raw: &str, max_len: usize) -> String {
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

pub(super) async fn is_git_repo(project: &Path, dir: &Path) -> bool {
    let ask = ["rev-parse", "--is-inside-work-tree"];
    git_in(project, dir, &ask).await.is_ok()
}

pub(super) async fn read_git_head(dir: &Path) -> Option<String> {
    let head = git(dir, &["rev-parse", "--verify", "HEAD"]).await.ok()?;
    let head = head.trim();
    (!head.is_empty()).then(|| head.to_owned())
}

async fn read_git_head_in(project: &Path, dir: &Path) -> Option<String> {
    let head = git_in(project, dir, &["rev-parse", "--verify", "HEAD"])
        .await
        .ok()?;
    let head = head.trim();
    (!head.is_empty()).then(|| head.to_owned())
}

/// The commit to compare a worktree with: where its thread began, or else the last one. What an agent has committed
/// since is a change as well. `None` in a repository without a commit.
async fn base_of(project: &Path, dir: &Path, base_commit: Option<&str>) -> Option<String> {
    match base_commit {
        Some(base) => Some(base.to_owned()),
        None => read_git_head_in(project, dir).await,
    }
}

/// The files and lines that changed since `base_commit`, without files that Git does not know yet. An `Err` says why
/// Git cannot tell.
pub(super) async fn read_diff_shortstat(
    project: &Path,
    dir: &Path,
    base_commit: Option<&str>,
) -> Result<(u64, u64, u64), String> {
    let base = base_of(project, dir, base_commit).await;
    let text = match base.as_deref() {
        Some(base) => look_in(project, dir, &["diff", "--shortstat", base]).await?,
        None => look_in(project, dir, &["diff", "--shortstat"]).await?,
    };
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
    Ok((files, added, removed))
}

/// What the page shows of the changes since `base_commit`, with their number.
pub(super) async fn text_of_changes(
    project: &Path,
    dir: &Path,
    base_commit: Option<&str>,
) -> Result<((u64, u64, u64), String), String> {
    let count = read_diff_shortstat(project, dir, base_commit).await?;
    let status = look_in(project, dir, &["status", "--short"]).await?;
    // A repository without a commit has nothing to compare with.
    let diff = match base_of(project, dir, base_commit).await {
        Some(base) => look_in(project, dir, &["diff", &base]).await?,
        None => String::new(),
    };
    let text = match (diff.trim(), status.trim()) {
        ("", "") => "Working tree clean — no modified files in this worktree.".to_owned(),
        ("", status) => format!("Status:\n{status}"),
        (diff, _) => diff.to_owned(),
    };
    Ok((count, text))
}

/// The changed files, the diff, and the numbers of files, of added and of removed lines.
pub(crate) type Changes = (Vec<String>, String, u64, u64, u64);

/// What changed since `base_commit`. An `Err` says why Git cannot tell. A folder without Git has no changes.
pub(crate) async fn read_worktree_diff_detail(
    project: &Path,
    dir: &Path,
    base_commit: Option<&str>,
) -> Result<Changes, String> {
    // Where there is a base commit, there was a repository when the thread started.
    if !dir.is_dir() || (base_commit.is_none() && !is_git_repo(project, dir).await) {
        return Ok(Changes::default());
    }
    let status = look_in(project, dir, &["status", "--porcelain"]).await?;
    let mut changed = BTreeSet::new();
    for line in status.lines() {
        if let Some(rel) = line.get(3..) {
            let cleaned = rel.trim().trim_matches('"');
            if !cleaned.is_empty() {
                changed.insert(cleaned.to_string());
            }
        }
    }
    let Some(base) = base_of(project, dir, base_commit).await else {
        // The repository can be read and has no commit yet.
        let changed: Vec<String> = changed.into_iter().collect();
        let files = changed.len() as u64;
        return Ok((changed, String::new(), files, 0, 0));
    };
    let names = look_in(project, dir, &["diff", "--name-only", &base]).await?;
    for line in names.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            changed.insert(trimmed.to_string());
        }
    }
    let diff = look_in(project, dir, &["diff", &base]).await?;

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
    Ok((changed_vec, diff, files, added, removed))
}

/// Puts the worktree `target_wt` on the work in `source_wt`, whose branch is `source_branch`. An `Err` says why
/// the target does not have it.
pub(super) async fn apply_worktree_branch_snapshot(
    project: &Path,
    target_wt: &Path,
    source_wt: &Path,
    source_branch: &str,
    base_commit: &str,
) -> Result<(), String> {
    let message = "solver candidate snapshot";
    commit_all(project, source_wt, source_branch, OWN_NAME, message)
        .await
        .map_err(|why| why.to_string())?;
    // Asked first, because the reset drops what the target has.
    let starts_there = ["merge-base", "--is-ancestor", base_commit, source_branch];
    git_in(project, target_wt, &starts_there)
        .await
        .map_err(|why| {
            format!("`{source_branch}` does not start where the thread started: {why}")
        })?;
    git_in(project, target_wt, &["reset", "--hard", base_commit]).await?;
    git_in(project, target_wt, &["clean", "-fd"]).await?;
    git_in(project, target_wt, &["merge", "--ff-only", source_branch])
        .await
        .map(drop)
        .map_err(String::from)
}

pub(super) async fn cleanup_temp_worktree(project: &Path, wt_dir: &Path, branch: &str) {
    let _ = worktree_list::remove(project, wt_dir).await;
    if branch.starts_with("recode/") {
        let _ = git(project, &["branch", "-D", branch]).await;
    }
}

/// Whether the folder `candidate` is one of the worktrees of `project`'s threads. A link in its place is none: it leads to
/// what is somebody else's.
pub(super) fn path_strictly_inside_worktrees(project: &Path, candidate: &Path) -> bool {
    if recode_tools::check_in_place(candidate).is_err() {
        return false;
    }
    let base = project.join(".recode").join("worktrees");
    match (fs::canonicalize(&base), fs::canonicalize(candidate)) {
        (Ok(c_base), Ok(c_cand)) => c_cand != c_base && c_cand.starts_with(&c_base),
        _ => false,
    }
}
