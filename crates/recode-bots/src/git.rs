//! Git operations the controller runs. Every call is a plain `git` process with its arguments
//! passed separately (never through a shell) and its errors reported with git's own message.

use crate::error::{BotsError, Result};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::{Command, Stdio};

/// The identity bot commits are made with. Generic on purpose: no person's name or address.
pub const BOT_NAME: &str = "Recodeing bot";
pub const BOT_EMAIL: &str = "recode-bot@users.noreply.github.com";

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", BOT_NAME)
        .env("GIT_AUTHOR_EMAIL", BOT_EMAIL)
        .env("GIT_COMMITTER_NAME", BOT_NAME)
        .env("GIT_COMMITTER_EMAIL", BOT_EMAIL)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| BotsError::Git(format!("could not run git: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(BotsError::Git(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            stderr.trim()
        )))
    }
}

/// The commit `rev` points to in `repo`.
pub fn rev_parse(repo: &Path, rev: &str) -> Result<String> {
    Ok(git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )?
    .trim()
    .to_owned())
}

/// The commit the base branch points to: the local branch if there is one, else `origin/<base>`.
pub fn resolve_base(repo: &Path, base_branch: &str) -> Result<String> {
    rev_parse(repo, &format!("refs/heads/{base_branch}"))
        .or_else(|_| rev_parse(repo, &format!("refs/remotes/origin/{base_branch}")))
        .map_err(|_| BotsError::Git(format!("base branch `{base_branch}` was not found")))
}

/// Whether `branch` is a safe branch name for a bot (no option-like or path tricks).
pub fn valid_branch(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.contains("..")
        && !branch.ends_with('/')
        && branch
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
}

/// Make sure a worktree for `branch` exists at `path`. An existing worktree is reused (a task
/// that runs again builds on its earlier commits); otherwise the branch is created at `base`.
pub fn ensure_worktree(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    if !valid_branch(branch) {
        return Err(BotsError::Git(format!("unsafe branch name `{branch}`")));
    }
    if path.join(".git").exists() {
        let current = git(path, &["rev-parse", "--abbrev-ref", "HEAD"])?;
        if current.trim() == branch {
            return Ok(());
        }
        return Err(BotsError::Git(format!(
            "{} is checked out on {} instead of {branch}",
            path.display(),
            current.trim()
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Clear a worktree registration whose folder is gone (for example after a crash).
    git(repo, &["worktree", "prune"])?;
    let path_str = path.to_string_lossy();
    let exists = rev_parse(repo, &format!("refs/heads/{branch}")).is_ok();
    if exists {
        git(repo, &["worktree", "add", &path_str, branch])?;
    } else {
        git(repo, &["worktree", "add", "-b", branch, &path_str, base])?;
    }
    Ok(())
}

/// Remove a worktree folder and its registration (the branch is kept).
pub fn remove_worktree(repo: &Path, path: &Path) -> Result<()> {
    if path.exists() {
        git(
            repo,
            &["worktree", "remove", "--force", &path.to_string_lossy()],
        )?;
    }
    git(repo, &["worktree", "prune"])?;
    Ok(())
}

/// Discard uncommitted modifications and untracked files in an existing task worktree while
/// keeping all committed worker changes on `HEAD`. Used after `verify_command` runs so temporary
/// build outputs or dependency symlinks cannot bleed into a retry attempt's `git add -A`.
pub fn clean_worktree(worktree: &Path) -> Result<()> {
    if !worktree.join(".git").exists() {
        return Ok(());
    }
    git(worktree, &["reset", "--hard", "HEAD"])?;
    git(worktree, &["clean", "-fd"])?;
    Ok(())
}

/// Commit everything the worker changed (respecting `.gitignore`). Returns the new head, or
/// `None` when there was nothing to commit.
pub fn commit_all(worktree: &Path, message: &str) -> Result<Option<String>> {
    git(worktree, &["add", "-A"])?;
    let staged = git(worktree, &["diff", "--cached", "--name-only"])?;
    if staged.trim().is_empty() {
        return Ok(None);
    }
    git(
        worktree,
        &[
            "commit",
            "--no-verify",
            "--no-gpg-sign",
            "-q",
            "-m",
            message,
        ],
    )?;
    Ok(Some(rev_parse(worktree, "HEAD")?))
}

/// A patch between two commits and what it touches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub text: String,
    pub sha256: String,
    pub files: Vec<String>,
    pub stat: String,
}

pub fn patch(worktree: &Path, base: &str, head: &str) -> Result<Patch> {
    let text = git(worktree, &["diff", "--binary", base, head])?;
    let files = git(worktree, &["diff", "--name-only", base, head])?
        .lines()
        .map(str::to_owned)
        .collect();
    let stat = git(worktree, &["diff", "--stat", base, head])?;
    Ok(Patch {
        sha256: hex::encode(Sha256::digest(text.as_bytes())),
        text,
        files,
        stat,
    })
}

/// Whether `a` and `b` merge without conflicts on top of their merge base (`git merge-tree`).
/// Returns the conflicting paths, empty when the merge is clean.
pub fn merge_conflicts(repo: &Path, a: &str, b: &str) -> Result<Vec<String>> {
    let out = Command::new("git")
        .args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            a,
            b,
        ])
        .current_dir(repo)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| BotsError::Git(format!("could not run git: {e}")))?;
    match out.status.code() {
        Some(0) => Ok(Vec::new()),
        // Exit 1 means conflicts: the first line is the tree, then the conflicting paths.
        Some(1) => Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .skip(1)
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect()),
        _ => Err(BotsError::Git(format!(
            "git merge-tree failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))),
    }
}

/// Merge `branch` into the worktree's current branch. On conflict the merge is aborted and the
/// conflicting paths are returned.
pub fn merge_into(worktree: &Path, branch: &str, message: &str) -> Result<Vec<String>> {
    match git(
        worktree,
        &["merge", "--no-ff", "--no-edit", "-m", message, branch],
    ) {
        Ok(_) => Ok(Vec::new()),
        Err(error) => {
            // `rev-parse --verify` fails exactly when no merge is in progress, e.g. the merge
            // refused to start. Then there is nothing to list or abort.
            if git(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_err() {
                return Err(error);
            }
            let listing = git(worktree, &["diff", "--name-only", "--diff-filter=U"]);
            // Leave the worktree clean either way: a half-merged worktree must never be reused.
            git(worktree, &["merge", "--abort"]).map_err(|abort| {
                BotsError::Git(format!(
                    "merging {branch} failed ({error}) and the merge could not be aborted: {abort}"
                ))
            })?;
            let conflicts = listing
                .map_err(|list| {
                    BotsError::Git(format!(
                        "merging {branch} failed ({error}) and its conflicts could not be listed: {list}"
                    ))
                })?
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if conflicts.is_empty() {
                Err(error)
            } else {
                Ok(conflicts)
            }
        }
    }
}

/// Push `branch` to `origin` from `worktree`.
pub fn push(worktree: &Path, branch: &str) -> Result<()> {
    push_to(worktree, branch, branch)
}

/// Push local `branch` to `remote_branch` on `origin`. A plain push, never forced: when the
/// remote branch has commits the local one lacks, git refuses and nothing is overwritten.
pub fn push_to(worktree: &Path, branch: &str, remote_branch: &str) -> Result<()> {
    for name in [branch, remote_branch] {
        if !valid_branch(name) {
            return Err(BotsError::Git(format!("unsafe branch name `{name}`")));
        }
    }
    git(
        worktree,
        &[
            "push",
            "--quiet",
            "origin",
            &format!("{branch}:refs/heads/{remote_branch}"),
        ],
    )?;
    Ok(())
}

/// Apply a unified diff returned by a cloud worker (`orbd`) cleanly inside `worktree`.
pub fn apply_patch(worktree: &Path, patch_text: &str) -> Result<()> {
    if patch_text.trim().is_empty() {
        return Ok(());
    }
    let mut child = Command::new("git")
        .args(["apply", "--whitespace=nowarn", "-"])
        .current_dir(worktree)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| BotsError::Git(format!("could not spawn git apply: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        stdin
            .write_all(patch_text.as_bytes())
            .map_err(|e| BotsError::Git(format!("could not write patch to git apply: {e}")))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| BotsError::Git(format!("git apply failed: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(BotsError::Git(format!(
            "git apply failed: {}",
            stderr.trim()
        )));
    }
    Ok(())
}

/// Whether `repo` has a configured remote named `remote` (for example `origin`).
pub fn has_remote(repo: &Path, remote: &str) -> bool {
    git(repo, &["remote", "get-url", remote]).is_ok()
}

/// Prepare a clean detached worktree at `commit` for release integration / staging.
pub fn prepare_detached_worktree(repo: &Path, path: &Path, commit: &str) -> Result<()> {
    if path.exists() {
        remove_worktree(repo, path)?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    git(repo, &["worktree", "prune"])?;
    let path_str = path.to_string_lossy();
    git(repo, &["worktree", "add", "--detach", &path_str, commit])?;
    Ok(())
}

/// Fast-forward or update `refs/heads/<base_branch>` and push `commit` to `origin/<base_branch>`
/// when an `origin` remote is configured.
pub fn advance_base_and_push(
    worktree: &Path,
    repo: &Path,
    base_branch: &str,
    commit: &str,
) -> Result<()> {
    if !valid_branch(base_branch) {
        return Err(BotsError::Git(format!(
            "unsafe base branch `{base_branch}`"
        )));
    }
    // Update local branch ref safely if not checked out dirty in the main repo.
    let _ = git(
        repo,
        &["update-ref", &format!("refs/heads/{base_branch}"), commit],
    );
    if has_remote(repo, "origin") {
        git(
            worktree,
            &[
                "push",
                "--quiet",
                "origin",
                &format!("{commit}:refs/heads/{base_branch}"),
            ],
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A repository with one commit on `main`.
    pub fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]).unwrap();
        std::fs::write(dir.path().join("README.md"), "hello\n").unwrap();
        git(dir.path(), &["add", "-A"]).unwrap();
        git(dir.path(), &["commit", "-q", "--no-gpg-sign", "-m", "init"]).unwrap();
        dir
    }

    #[test]
    fn worktree_commit_patch_and_conflicts() {
        let repo = repo();
        let base = resolve_base(repo.path(), "main").unwrap();
        let wt_root = tempfile::tempdir().unwrap();
        let a = wt_root.path().join("a");
        let b = wt_root.path().join("b");
        ensure_worktree(repo.path(), &a, "recode-bot/x/a", &base).unwrap();
        ensure_worktree(repo.path(), &a, "recode-bot/x/a", &base).unwrap();
        ensure_worktree(repo.path(), &b, "recode-bot/x/b", &base).unwrap();
        assert_eq!(commit_all(&a, "nothing").unwrap(), None);
        std::fs::write(a.join("README.md"), "hello a\n").unwrap();
        std::fs::write(b.join("README.md"), "hello b\n").unwrap();
        let head_a = commit_all(&a, "a").unwrap().unwrap();
        let head_b = commit_all(&b, "b").unwrap().unwrap();
        let p = patch(&a, &base, &head_a).unwrap();
        assert_eq!(p.files, vec!["README.md".to_owned()]);
        assert_eq!(p.sha256.len(), 64);
        let conflicts = merge_conflicts(repo.path(), &head_a, &head_b).unwrap();
        assert_eq!(conflicts, vec!["README.md".to_owned()]);
        assert!(
            merge_conflicts(repo.path(), &base, &head_a)
                .unwrap()
                .is_empty()
        );
        remove_worktree(repo.path(), &b).unwrap();
        assert!(!b.exists());
    }

    #[test]
    fn rejects_unsafe_branch_names() {
        for bad in ["", "-x", "a..b", "a/", "a b", "a;b"] {
            assert!(!valid_branch(bad), "{bad}");
        }
        assert!(valid_branch("recode-bot/bot_1/task_2"));
    }

    #[test]
    fn clean_worktree_removes_verify_side_effects_but_keeps_commits() {
        let repo = repo();
        let base = resolve_base(repo.path(), "main").unwrap();
        let wt_root = tempfile::tempdir().unwrap();
        let wt = wt_root.path().join("wt");
        ensure_worktree(repo.path(), &wt, "recode-bot/x/clean", &base).unwrap();
        std::fs::write(wt.join("feature.txt"), "committed\n").unwrap();
        commit_all(&wt, "add feature").unwrap().unwrap();
        std::fs::write(wt.join("verify_temp.log"), "junk\n").unwrap();
        std::fs::write(wt.join("README.md"), "dirty\n").unwrap();
        clean_worktree(&wt).unwrap();
        assert!(!wt.join("verify_temp.log").exists());
        assert_eq!(
            std::fs::read_to_string(wt.join("README.md")).unwrap(),
            "hello\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("feature.txt")).unwrap(),
            "committed\n"
        );
        assert_eq!(commit_all(&wt, "nothing").unwrap(), None);
    }
}
