//! Git operations the controller runs. Every call is a plain `git` process with its arguments
//! passed separately (never through a shell) and its errors reported with git's own message.

use crate::error::{BotsError, Result};
pub use base::advance_base_and_push;
use recode_tape::checkout::{self, Checkout, CommitError};
use recode_tape::outgoing::{self, Checked, OutgoingError};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::{Command, Stdio};

mod base;

/// The identity bot commits are made with. Generic on purpose: no person's name or address.
pub const BOT_NAME: &str = "Recodeing bot";
pub const BOT_EMAIL: &str = "recode-bot@users.noreply.github.com";

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = checkout::git_command();
    cmd.args(args).current_dir(cwd);
    run_cmd(cmd, args)
}

fn open_checkout(repo: &Path, worktree: &Path) -> Result<Checkout> {
    Checkout::open_in_project(repo, worktree).map_err(|e| BotsError::Git(e.to_string()))
}

pub(super) fn git_checkout(checkout: &Checkout, args: &[&str]) -> Result<String> {
    let mut cmd = checkout.git_command();
    cmd.args(args);
    run_cmd(cmd, args)
}

fn run_cmd(mut cmd: Command, args: &[&str]) -> Result<String> {
    let out = cmd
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
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(BotsError::Git(format!(
            "git {} failed: {said}",
            args.first().copied().unwrap_or("")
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

/// The commit `rev` points to in `worktree`, resolved from `repo` without reading `<worktree>/.git`.
pub fn rev_parse_in(repo: &Path, worktree: &Path, rev: &str) -> Result<String> {
    let wt = open_checkout(repo, worktree)?;
    rev_parse_checkout(&wt, rev)
}

pub(super) fn rev_parse_checkout(wt: &Checkout, rev: &str) -> Result<String> {
    Ok(git_checkout(
        wt,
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
    if path.symlink_metadata().is_ok() {
        let wt = Checkout::open_worktree(repo, path).map_err(|e| BotsError::Git(e.to_string()))?;
        let current = git_checkout(&wt, &["rev-parse", "--abbrev-ref", "HEAD"])?;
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
    if path.symlink_metadata().is_ok() {
        checkout::remove_worktree(repo, path).map_err(|e| BotsError::Git(e.to_string()))?;
    }
    git(repo, &["worktree", "prune"])?;
    Ok(())
}

/// Discard uncommitted modifications and untracked files in an existing task worktree while
/// keeping all committed worker changes on `HEAD`. Used after `verify_command` runs so temporary
/// build outputs or dependency symlinks cannot bleed into a retry attempt's `git add -A`. Repositories that the
/// command made go too: [`commit_all`] refused any that the worker had made.
pub fn clean_worktree(repo: &Path, worktree: &Path) -> Result<()> {
    if worktree.symlink_metadata().is_err() {
        return Ok(());
    }
    let wt = open_checkout(repo, worktree)?;
    git_checkout(&wt, &["reset", "--hard", "HEAD"])?;
    git_checkout(&wt, &["clean", "-ffd"])?;
    // A build writes into submodules too, and the next commit would be refused for it.
    wt.clean_submodules()
        .map_err(|e| BotsError::Git(e.to_string()))
}

/// Commit everything the worker changed (respecting `.gitignore`). Returns the new head, or
/// `None` when there was nothing to commit. An error when a commit would not have all of it, because a part is in a
/// repository of its own: the worktree is removed later, and Git would keep only a link.
pub fn commit_all(repo: &Path, worktree: &Path, message: &str) -> Result<Option<String>> {
    let wt = open_checkout(repo, worktree)?;
    wt.refuse_inner_work().map_err(|why| {
        BotsError::Git(match why {
            CommitError::Repository { names, .. } => {
                format!("a commit cannot have what is in the Git repository {names}")
            }
            CommitError::Submodule { names, .. } => format!(
                "a commit cannot have what is only in the submodule {names}, which can also be what a build left there"
            ),
            CommitError::Git(why) => why,
        })
    })?;
    git_checkout(&wt, &["add", "-A"])?;
    let staged = git_checkout(&wt, &["diff", "--cached", "--name-only"])?;
    if staged.trim().is_empty() {
        return Ok(None);
    }
    git_checkout(
        &wt,
        &[
            "commit",
            "--no-verify",
            "--no-gpg-sign",
            "-q",
            "-m",
            message,
        ],
    )?;
    Ok(Some(rev_parse_checkout(&wt, "HEAD")?))
}

/// A patch between two commits and what it touches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub text: String,
    pub sha256: String,
    pub files: Vec<String>,
    pub stat: String,
}

pub fn patch(repo: &Path, worktree: &Path, base: &str, head: &str) -> Result<Patch> {
    let wt = open_checkout(repo, worktree)?;
    let text = git_checkout(&wt, &["diff", "--binary", base, head])?;
    let files = git_checkout(&wt, &["diff", "--name-only", base, head])?
        .lines()
        .map(str::to_owned)
        .collect();
    let stat = git_checkout(&wt, &["diff", "--stat", base, head])?;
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
    let out = checkout::git_command()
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
pub fn merge_into(
    repo: &Path,
    worktree: &Path,
    branch: &str,
    message: &str,
) -> Result<Vec<String>> {
    let wt = open_checkout(repo, worktree)?;
    match git_checkout(
        &wt,
        &["merge", "--no-ff", "--no-edit", "-m", message, branch],
    ) {
        Ok(_) => Ok(Vec::new()),
        Err(error) => {
            // `rev-parse --verify` fails exactly when no merge is in progress, e.g. the merge
            // refused to start. Then there is nothing to list or abort.
            if git_checkout(&wt, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_err() {
                return Err(error);
            }
            let listing = git_checkout(&wt, &["diff", "--name-only", "--diff-filter=U"]);
            // Leave the worktree clean either way: a half-merged worktree must never be reused.
            git_checkout(&wt, &["merge", "--abort"]).map_err(|abort| {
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
pub fn push(repo: &Path, worktree: &Path, branch: &str) -> Result<()> {
    push_to(repo, worktree, branch, branch)
}

/// Push local `branch` to `remote_branch` on `origin`. A plain push, never forced: when the
/// remote branch has commits the local one lacks, git refuses and nothing is overwritten.
pub fn push_to(repo: &Path, worktree: &Path, branch: &str, remote_branch: &str) -> Result<()> {
    for name in [branch, remote_branch] {
        if !valid_branch(name) {
            return Err(BotsError::Git(format!("unsafe branch name `{name}`")));
        }
    }
    let wt = open_checkout(repo, worktree)?;
    let local = format!("refs/heads/{branch}");
    push_checked(&outgoing::check_as_checkout(
        &wt,
        &local,
        remote_branch,
        "origin",
    )?)
}

/// Push what was looked at, and nothing that came to be since. Nobody is asked anything, and it ends in time.
fn push_checked(checked: &Checked) -> Result<()> {
    checked.send().map_err(|error| match error {
        OutgoingError::Failed(_) => BotsError::Git(error.to_string()),
        other => other.into(),
    })
}

/// Make `worktree` what a program may upload that takes the whole folder: the files of `commit` and
/// nothing else, such as what a check has left there. An error says why it may not be uploaded.
pub fn ready_to_upload(repo: &Path, worktree: &Path, commit: &str) -> Result<()> {
    let wt = open_checkout(repo, worktree)?;
    git_checkout(&wt, &["reset", "--quiet", "--hard", commit])?;
    git_checkout(&wt, &["clean", "--quiet", "-ffdx"])?;
    // Vercel is told this too.
    let message = git_checkout(&wt, &["log", "-1", "--format=%B", commit])?;
    outgoing::check_texts(&[("the message of the commit", &message)])?;
    let origin = has_remote(repo, "origin").then_some("origin");
    outgoing::check_folder_checkout(&wt, origin)?;
    Ok(())
}

/// Apply a unified diff returned by a cloud worker (`orbd`) cleanly inside `worktree`.
pub fn apply_patch(repo: &Path, worktree: &Path, patch_text: &str) -> Result<()> {
    if patch_text.trim().is_empty() {
        return Ok(());
    }
    let wt = open_checkout(repo, worktree)?;
    let mut child = wt
        .git_command()
        .args(["apply", "--whitespace=nowarn", "-"])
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
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(BotsError::Git(format!("git apply failed: {said}")));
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use recode_core::Coded;

    /// A repository with one commit on `main`.
    pub fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]).unwrap();
        std::fs::write(dir.path().join("README.md"), "hello\n").unwrap();
        git(dir.path(), &["add", "-A"]).unwrap();
        git(dir.path(), &["commit", "-q", "--no-gpg-sign", "-m", "init"]).unwrap();
        dir
    }

    /// The data folder with the worktrees can be in a home folder that is a repository itself.
    /// Deleting or tampering `<worktree>/.git` neither touches the surrounding `home` repository
    /// nor lets an unregistered folder operate against `home`.
    #[test]
    fn a_worktree_that_lost_its_git_is_not_taken_for_a_repository_around_it() {
        let (home, project) = (repo(), repo());
        let (home, project) = (home.path(), project.path());
        let worktree = home.join("data/task/worktree");
        ensure_worktree(project, &worktree, "recode/bot/task", "main").unwrap();
        std::fs::write(worktree.join("work.txt"), "work\n").unwrap();
        std::fs::write(home.join("README.md"), "not committed\n").unwrap();
        let is_now = || {
            let status = git(home, &["status", "--porcelain"]).unwrap();
            (status, git(home, &["for-each-ref"]).unwrap())
        };
        let before = is_now();

        // Tamper `<worktree>/.git` to point directly at `home/.git`, then delete it: project-anchored
        // resolution ignores `<worktree>/.git` and operates strictly on `project`'s worktree admin dir.
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", home.join(".git").display()),
        )
        .unwrap();
        let change = "--- a/work.txt\n+++ b/work.txt\n@@ -1 +1 @@\n-work\n+more\n";
        apply_patch(project, &worktree, change).unwrap();
        std::fs::remove_file(worktree.join(".git")).unwrap();
        let head = commit_all(project, &worktree, "work").unwrap().unwrap();
        patch(project, &worktree, "main", &head).unwrap();
        merge_into(project, &worktree, "main", "together").unwrap();
        ready_to_upload(project, &worktree, &head).unwrap();
        clean_worktree(project, &worktree).unwrap();
        assert_eq!(is_now(), before);
        assert_eq!(
            std::fs::read_to_string(worktree.join("work.txt")).unwrap(),
            "more\n"
        );

        // An unregistered directory inside `home` is refused outright rather than walking up to `home`.
        let rogue = home.join("data/task/unregistered");
        std::fs::create_dir_all(&rogue).unwrap();
        std::fs::write(rogue.join("work.txt"), "work\n").unwrap();
        for (number, answer) in [
            commit_all(project, &rogue, "work").map(drop),
            merge_into(project, &rogue, "main", "together").map(drop),
            ready_to_upload(project, &rogue, "HEAD"),
            patch(project, &rogue, "main", "HEAD").map(drop),
            clean_worktree(project, &rogue),
            apply_patch(project, &rogue, change),
        ]
        .into_iter()
        .enumerate()
        {
            let why = answer.expect_err(&number.to_string()).to_string();
            assert!(why.contains("not a registered worktree"), "{number}: {why}");
        }
        assert_eq!(is_now(), before);
    }

    /// The commit of `rev` in a bare repository, which Git uses only when it is named.
    pub fn in_bare(repository: &Path, rev: &str) -> Option<String> {
        let asked = ["--git-dir", ".", "rev-parse", "--verify", "--quiet", rev];
        let said = git(repository, &asked).ok()?;
        Some(said.trim().to_owned())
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
        assert_eq!(commit_all(repo.path(), &a, "nothing").unwrap(), None);
        std::fs::write(a.join("README.md"), "hello a\n").unwrap();
        std::fs::write(b.join("README.md"), "hello b\n").unwrap();
        let head_a = commit_all(repo.path(), &a, "a").unwrap().unwrap();
        let head_b = commit_all(repo.path(), &b, "b").unwrap().unwrap();
        let p = patch(repo.path(), &a, &base, &head_a).unwrap();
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
    fn a_commit_with_a_key_reaches_origin_by_neither_push() {
        let repo = repo();
        let bare = tempfile::tempdir().unwrap();
        let there = |name: &str| in_bare(bare.path(), &format!("refs/heads/{name}"));
        git(bare.path(), &["init", "-q", "--bare"]).unwrap();
        let address = bare.path().to_str().unwrap();
        git(repo.path(), &["remote", "add", "origin", address]).unwrap();
        let base = resolve_base(repo.path(), "main").unwrap();
        let wt = tempfile::tempdir().unwrap();
        let wt = wt.path().join("wt");
        ensure_worktree(repo.path(), &wt, "recode-bot/x/a", &base).unwrap();
        std::fs::write(wt.join("a.txt"), "clean\n").unwrap();
        let clean = commit_all(repo.path(), &wt, "clean").unwrap().unwrap();
        push(repo.path(), &wt, "recode-bot/x/a").unwrap();
        advance_base_and_push(&wt, repo.path(), "main", &clean).unwrap();
        assert_eq!(there("recode-bot/x/a"), Some(clean.clone()));
        assert_eq!(there("main"), Some(clean.clone()));

        // Added by one commit and removed by the next: both are sent.
        let key = format!("sk-ant-api03-{}", "A".repeat(48));
        std::fs::write(wt.join("config.js"), format!("const k = '{key}';\n")).unwrap();
        commit_all(repo.path(), &wt, "add").unwrap().unwrap();
        std::fs::remove_file(wt.join("config.js")).unwrap();
        let head = commit_all(repo.path(), &wt, "remove").unwrap().unwrap();
        for refused in [
            push(repo.path(), &wt, "recode-bot/x/a"),
            push_to(repo.path(), &wt, "recode-bot/x/a", "fix"),
            advance_base_and_push(&wt, repo.path(), "main", &head),
        ] {
            let error = refused.unwrap_err();
            assert_eq!(error.code(), "outgoing_credential", "{error}");
            assert!(error.to_string().contains("config.js"), "{error}");
            assert!(!error.to_string().contains(&key), "{error}");
        }
        assert_eq!(there("recode-bot/x/a"), Some(clean.clone()));
        assert_eq!(there("fix"), None);
        assert_eq!(there("main"), Some(clean.clone()));
        assert_eq!(resolve_base(repo.path(), "main").unwrap(), clean);
    }

    #[test]
    fn a_release_does_not_take_a_commit_from_the_base_branch() {
        let repo = repo();
        let bare = tempfile::tempdir().unwrap();
        git(bare.path(), &["init", "-q", "--bare"]).unwrap();
        let address = bare.path().to_str().unwrap();
        git(repo.path(), &["remote", "add", "origin", address]).unwrap();
        let there = || in_bare(bare.path(), "refs/heads/main");
        let base = resolve_base(repo.path(), "main").unwrap();
        let wt = tempfile::tempdir().unwrap();
        let wt = wt.path().join("wt");
        ensure_worktree(repo.path(), &wt, "recode-bot/x/a", &base).unwrap();
        std::fs::write(wt.join("a.txt"), "released\n").unwrap();
        let release = commit_all(repo.path(), &wt, "release").unwrap().unwrap();

        // Someone works on it while the release waits.
        std::fs::write(repo.path().join("own.txt"), "own\n").unwrap();
        let own = commit_all(repo.path(), repo.path(), "own")
            .unwrap()
            .unwrap();
        let moved = || advance_base_and_push(&wt, repo.path(), "main", &release);
        let error = moved().unwrap_err().to_string();
        assert!(error.contains("`main` has commits"), "{error}");
        assert_eq!(resolve_base(repo.path(), "main").unwrap(), own);
        assert_eq!(there(), None);

        git(repo.path(), &["reset", "-q", "--hard", &base]).unwrap();
        moved().unwrap();
        assert_eq!(resolve_base(repo.path(), "main").unwrap(), release);
        assert_eq!(there(), Some(release.clone()));
        // Again, after a restart. A newer one that has it stays.
        moved().unwrap();
        let newer = git(
            repo.path(),
            &["commit-tree", "-p", &release, "-m", "n", "HEAD^{tree}"],
        );
        let newer = newer.unwrap().trim().to_owned();
        git(repo.path(), &["update-ref", "refs/heads/main", &newer]).unwrap();
        moved().unwrap();
        assert_eq!(resolve_base(repo.path(), "main").unwrap(), newer);

        // Without a branch of that name, and where Git refuses to make one.
        advance_base_and_push(&wt, repo.path(), "next", &release).unwrap();
        assert_eq!(resolve_base(repo.path(), "next").unwrap(), release);
        git(repo.path(), &["remote", "remove", "origin"]).unwrap();
        let error = advance_base_and_push(&wt, repo.path(), "next/one", &release);
        assert!(error.unwrap_err().to_string().contains("update-ref"));
    }

    #[test]
    fn a_branch_named_like_a_key_is_not_pushed() {
        let repo = repo();
        let bare = tempfile::tempdir().unwrap();
        git(bare.path(), &["init", "-q", "--bare"]).unwrap();
        let address = bare.path().to_str().unwrap();
        git(repo.path(), &["remote", "add", "origin", address]).unwrap();
        let base = resolve_base(repo.path(), "main").unwrap();
        let wt = tempfile::tempdir().unwrap();
        let wt = wt.path().join("wt");
        ensure_worktree(repo.path(), &wt, "recode-bot/x/a", &base).unwrap();
        let key = format!("sk-ant-api03-{}", "A".repeat(48));
        let error = push_to(repo.path(), &wt, "recode-bot/x/a", &key).unwrap_err();
        assert_eq!(error.code(), "outgoing_credential", "{error}");
        assert!(!error.to_string().contains(&key), "{error}");
        let refs = ["--git-dir", ".", "for-each-ref"];
        assert_eq!(git(bare.path(), &refs).unwrap(), "");
    }

    #[test]
    fn only_the_files_of_the_commit_are_uploaded_and_none_with_a_key() {
        let repo = repo();
        let base = resolve_base(repo.path(), "main").unwrap();
        let wt = tempfile::tempdir().unwrap();
        let wt = wt.path().join("wt");
        ensure_worktree(repo.path(), &wt, "recode-bot/x/a", &base).unwrap();
        let key = format!("sk-ant-api03-{}", "A".repeat(48));
        let line = format!("const k = '{key}';\n");
        std::fs::write(wt.join(".gitignore"), "/build\n").unwrap();
        let clean = commit_all(repo.path(), &wt, "clean").unwrap().unwrap();

        // What a check left there, whether Git ignores it or not.
        std::fs::create_dir(wt.join("build")).unwrap();
        for left in ["build/app.js", "report.txt", "README.md"] {
            std::fs::write(wt.join(left), &line).unwrap();
        }
        ready_to_upload(repo.path(), &wt, &clean).unwrap();
        assert!(!wt.join("build").exists());
        assert!(!wt.join("report.txt").exists());
        let text = std::fs::read_to_string(wt.join("README.md")).unwrap();
        assert_eq!(text, "hello\n");

        std::fs::write(wt.join("app.js"), &line).unwrap();
        let in_file = commit_all(repo.path(), &wt, "app").unwrap().unwrap();
        git(&wt, &["reset", "-q", "--hard", &clean]).unwrap();
        std::fs::write(wt.join("app.js"), "start()\n").unwrap();
        let in_message = commit_all(repo.path(), &wt, &format!("use {key}"))
            .unwrap()
            .unwrap();
        for (commit, place) in [(in_file, "app.js"), (in_message, "the message")] {
            let error = ready_to_upload(repo.path(), &wt, &commit).unwrap_err();
            assert_eq!(error.code(), "outgoing_credential", "{error}");
            assert!(error.to_string().contains(place), "{error}");
            assert!(!error.to_string().contains(&key), "{error}");
        }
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
        commit_all(repo.path(), &wt, "add feature")
            .unwrap()
            .unwrap();
        std::fs::write(wt.join("verify_temp.log"), "junk\n").unwrap();
        std::fs::create_dir(wt.join("fixture")).unwrap();
        git(&wt.join("fixture"), &["init", "-q"]).unwrap();
        std::fs::write(wt.join("README.md"), "dirty\n").unwrap();
        clean_worktree(repo.path(), &wt).unwrap();
        assert!(!wt.join("verify_temp.log").exists());
        assert!(!wt.join("fixture").exists());
        assert_eq!(
            std::fs::read_to_string(wt.join("README.md")).unwrap(),
            "hello\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("feature.txt")).unwrap(),
            "committed\n"
        );
        assert_eq!(commit_all(repo.path(), &wt, "nothing").unwrap(), None);
    }

    #[test]
    fn work_in_a_repository_of_its_own_is_not_taken_for_committed() {
        let repo = repo();
        let base = resolve_base(repo.path(), "main").unwrap();
        let wt_root = tempfile::tempdir().unwrap();
        let wt = wt_root.path().join("wt");
        ensure_worktree(repo.path(), &wt, "recode-bot/x/inner", &base).unwrap();
        let site = wt.join("site");
        std::fs::create_dir(&site).unwrap();
        git(&site, &["init", "-q"]).unwrap();
        // Without a commit in it Git would refuse it by itself. With one it takes a link to it for the work.
        std::fs::write(site.join("page.html"), "work\n").unwrap();
        git(&site, &["add", "-A"]).unwrap();
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        git(&site, &[&who[..], &["commit", "-q", "-m", "page"]].concat()).unwrap();
        let error = commit_all(repo.path(), &wt, "site").unwrap_err();
        assert!(error.to_string().contains("site"), "{error}");
        assert_eq!(rev_parse_in(repo.path(), &wt, "HEAD").unwrap(), base);
    }
}
