//! What Recodeing does with a Git checkout that can hold the only copy of some work: an agent's worktree, or the
//! person's own project.
//!
//! Everything that Git refuses or cannot tell is an error that says why, never "there is nothing". Whoever gets one
//! keeps the folder and its branch, and leaves the project as it is.
//!
//! # Limits
//!
//! - What Git ignores counts as no work: it is not committed, and a clean checkout can still have such files.
//! - Between a look and what follows from it, another program can change the checkout.

use crate::preference::truncate_utf8_bytes;
use crate::redact::redact_string;
use recode_core::Coded;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub mod everything;
mod inside;
pub(crate) mod pin;
pub mod private;
mod resolved;
mod start;
mod worktrees;

pub use inside::{clean_submodules, refuse_inner_work};
pub use resolved::{Checkout, CheckoutError, is_in_repository};
pub use start::{command_with_git, curl_command, git_command, is_git_there};
pub use worktrees::{add_worktree, change_worktrees, drop_unused_worktree, remove_worktree};

const MAX_REASON_BYTES: usize = 2048;

/// Settings for a commit that Recodeing makes under its own name.
pub const OWN_NAME: &[&str] = &["-c", "user.name=Recodeing", "-c", "user.email=recode@local"];

/// Why the work in a checkout is not on its branch.
#[derive(Debug, thiserror::Error)]
pub enum CommitError {
    /// Folders with a Git repository of their own.
    #[error(
        "{} has other Git repositories in it: {names}. Git would take only a link to each, and their files and commits would be lost with the folder. Delete the `.git` in them to take their files along, or move them somewhere else, then try again",
        folder.display()
    )]
    Repository { folder: PathBuf, names: String },
    /// Submodules that somebody worked in.
    #[error(
        "{} has work in its submodules that is nowhere else: {names}. Git would take only a link to it. Commit and push it in the submodules, or remove it there when it is only what a build left, then try again",
        folder.display()
    )]
    Submodule { folder: PathBuf, names: String },
    /// What Git cannot tell or refuses.
    #[error("{0}")]
    Git(String),
}

impl From<String> for CommitError {
    fn from(why: String) -> Self {
        Self::Git(why)
    }
}

impl CommitError {
    /// The same of a folder that the person knows as `known`.
    pub fn in_folder(self, known: &Path) -> Self {
        let folder = known.to_path_buf();
        match self {
            Self::Repository { names, .. } => Self::Repository { folder, names },
            Self::Submodule { names, .. } => Self::Submodule { folder, names },
            Self::Git(why) => Self::Git(why),
        }
    }
}

impl Coded for CommitError {
    fn code(&self) -> &'static str {
        match self {
            Self::Repository { .. } => "own_repository",
            Self::Submodule { .. } => "submodule_work",
            Self::Git(_) => "git_refused",
        }
    }
}

impl Checkout {
    /// Commits everything uncommitted in this checkout using its verified admin dir.
    pub fn commit_all(
        &self,
        branch: &str,
        settings: &[&str],
        message: &str,
    ) -> Result<(), CommitError> {
        inside::refuse_inner_work_in(self)?;
        let run = |args: &[&str], failed: &str| {
            self.git(args)
                .map_err(|why| CommitError::Git(format!("{failed}: {why}")))
        };
        let status = run(
            &["status", "--porcelain", "--untracked-files=normal"],
            "Git cannot tell what is uncommitted",
        )?;
        if !status.trim().is_empty() {
            run(&["add", "-A"], "the changes could not be staged")?;
            run(
                &[settings, &["commit", "-m", message]].concat(),
                "the changes could not be committed",
            )?;
        }
        let beside = run(
            &["rev-list", "--count", "HEAD", "--not", branch],
            &format!("Git cannot tell whether `{branch}` has the work"),
        )?;
        match beside.trim() {
            "0" => Ok(()),
            count => Err(CommitError::Git(format!(
                "the folder is not on `{branch}`, which lacks {count} commit(s) made there"
            ))),
        }
    }

    /// Commits on no branch and with no tag in this checkout.
    pub fn commits_on_no_branch(&self) -> Result<u64, CheckoutError> {
        let beside = ["rev-list", "--count", "HEAD", "--not"];
        let kept = ["--branches", "--remotes", "--tags"];
        let count = self.git(&[&beside[..], &kept].concat())?;
        count.trim().parse().map_err(|_| CheckoutError::Git(count))
    }

    /// Uncommitted work, detached commits, and inner repositories/submodules in this checkout.
    pub fn lost_with(&self) -> Result<Vec<String>, CheckoutError> {
        let status = self.git(&["status", "--porcelain", "--untracked-files=all"])?;
        let uncommitted = status.lines().count();
        let beside = self.commits_on_no_branch()?;
        let inner = match inside::refuse_inner_work_in(self) {
            Ok(()) => None,
            Err(CommitError::Repository { names, .. }) => {
                Some(format!("the Git repository in {names}"))
            }
            Err(CommitError::Submodule { names, .. }) => {
                Some(format!("what is only in the submodule {names}"))
            }
            Err(CommitError::Git(why)) => return Err(CheckoutError::Git(why)),
        };
        let uncommitted = (uncommitted > 0).then(|| format!("{uncommitted} uncommitted file(s)"));
        let beside = (beside > 0).then(|| format!("{beside} commit(s) that are on no branch"));
        Ok([uncommitted, beside, inner].into_iter().flatten().collect())
    }

    /// As [`Self::lost_with`], including commits reachable only from `branch`.
    pub fn lost_with_branch(&self, branch: &str) -> Result<Vec<String>, CheckoutError> {
        let mut lost = self.lost_with()?;
        let its_own = format!("refs/heads/{branch}");
        let but_it = format!("--exclude={branch}");
        let beside = ["rev-list", "--count", &its_own, "--not", &but_it];
        let kept = ["--branches", "--remotes", "--tags"];
        let count = self.git(&[&beside[..], &kept].concat())?;
        let count: u64 = count
            .trim()
            .parse()
            .map_err(|_| CheckoutError::Git(count))?;
        if count > 0 {
            lost.push(format!("{count} commit(s) that only `{branch}` has"));
        }
        Ok(lost)
    }

    /// Refuses uncommitted inner repositories or modified submodules in this checkout.
    pub fn refuse_inner_work(&self) -> Result<(), CommitError> {
        inside::refuse_inner_work_in(self)
    }

    /// Discards uncommitted work in registered submodules using project-side module git dirs.
    pub fn clean_submodules(&self) -> Result<(), CheckoutError> {
        inside::clean_submodules_in(self)
    }
}

/// Commits everything that is uncommitted in the checkout `folder`. After an `Ok`, `branch` has all the work that is
/// there. `settings` go before `commit`.
///
/// # Errors
///
/// Git cannot tell what there is, refuses the commit, or has the work on another branch. Or a commit would not have
/// all of it ([`refuse_inner_work`]), which is looked at before anything is committed.
pub fn commit_all(
    folder: &Path,
    branch: &str,
    settings: &[&str],
    message: &str,
) -> Result<(), CommitError> {
    refuse_inner_work(folder)?;
    let git = |args: &[&str], failed: &str| {
        git_at_top(folder, args).map_err(|why| CommitError::Git(format!("{failed}: {why}")))
    };
    // New files count also where the person's Git is set not to show them.
    let status = git(
        &["status", "--porcelain", "--untracked-files=normal"],
        "Git cannot tell what is uncommitted",
    )?;
    if !status.trim().is_empty() {
        git(&["add", "-A"], "the changes could not be staged")?;
        git(
            &[settings, &["commit", "-m", message]].concat(),
            "the changes could not be committed",
        )?;
    }
    // An agent can have switched to another branch, or to none.
    let beside = git(
        &["rev-list", "--count", "HEAD", "--not", branch],
        &format!("Git cannot tell whether `{branch}` has the work"),
    )?;
    match beside.trim() {
        "0" => Ok(()),
        count => Err(CommitError::Git(format!(
            "the folder is not on `{branch}`, which lacks {count} commit(s) made there"
        ))),
    }
}

/// Whether `project` is in a repository with a commit, which a worktree can be made of. `false` only when there is no
/// repository or no commit in it yet.
///
/// # Errors
///
/// There is a repository, and Git cannot read it.
pub fn has_commit(project: &Path) -> Result<bool, String> {
    if git(project, &["rev-parse", "--verify", "HEAD"]).is_ok() {
        return Ok(true);
    }
    // Git fails for a repository that it cannot read, and where there is none, in the same way.
    let is_there = project
        .ancestors()
        .any(|folder| folder.join(".git").exists());
    if is_there {
        git(project, &["status", "--porcelain", "--untracked-files=no"])?;
    }
    Ok(false)
}

/// The repository that `project` is a part of, when that begins in a folder further up and has files of `project`. A
/// repository made in `project` would take them out of it. A folder that it has nothing of is no part of it, such as a
/// new project in a home folder that is a repository.
///
/// # Errors
///
/// There is a repository further up, and Git cannot read it.
pub fn repository_above(project: &Path) -> Result<Option<PathBuf>, String> {
    let has_one = |folder: &Path| folder.join(".git").exists();
    if has_one(project) || !project.ancestors().any(has_one) {
        return Ok(None);
    }
    if git(project, &["ls-files"])?.is_empty() {
        return Ok(None);
    }
    let top = git(project, &["rev-parse", "--show-toplevel"])?;
    Ok(Some(PathBuf::from(top.trim_end_matches(['\r', '\n']))))
}

/// The branch that `project` is on. `None` when `HEAD` is detached: a commit or a merge made there is on no branch, and
/// nothing leads to it after the next checkout.
///
/// # Errors
///
/// Git cannot tell.
pub fn current_branch(project: &Path) -> Result<Option<String>, String> {
    let name = git(project, &["branch", "--show-current"])?;
    let name = name.trim();
    Ok((!name.is_empty()).then(|| name.to_owned()))
}

/// How many commits of the checkout `folder` are on no branch and with no tag, here or on a remote. Nothing leads to
/// them any more when the folder is gone.
///
/// # Errors
///
/// Git cannot tell.
pub fn commits_on_no_branch(folder: &Path) -> Result<u64, String> {
    let beside = ["rev-list", "--count", "HEAD", "--not"];
    let kept = ["--branches", "--remotes", "--tags"];
    let count = git_at_top(folder, &[&beside[..], &kept].concat())?;
    count.trim().parse().map_err(|_| count)
}

/// What would be gone with the checkout `folder`, in words. What its branch has stays, and is not named.
///
/// # Errors
///
/// Git cannot tell.
pub fn lost_with(folder: &Path) -> Result<Vec<String>, String> {
    let status = git_at_top(folder, &["status", "--porcelain", "--untracked-files=all"])?;
    let uncommitted = status.lines().count();
    let beside = commits_on_no_branch(folder)?;
    let inner = match refuse_inner_work(folder) {
        Ok(()) => None,
        Err(CommitError::Repository { names, .. }) => {
            Some(format!("the Git repository in {names}"))
        }
        Err(CommitError::Submodule { names, .. }) => {
            Some(format!("what is only in the submodule {names}"))
        }
        Err(CommitError::Git(why)) => return Err(why),
    };
    let uncommitted = (uncommitted > 0).then(|| format!("{uncommitted} uncommitted file(s)"));
    let beside = (beside > 0).then(|| format!("{beside} commit(s) that are on no branch"));
    Ok([uncommitted, beside, inner].into_iter().flatten().collect())
}

/// As [`lost_with`], when the branch `branch` goes together with `folder`.
///
/// # Errors
///
/// Git cannot tell, as when there is no such branch.
pub fn lost_with_branch(folder: &Path, branch: &str) -> Result<Vec<String>, String> {
    let mut lost = lost_with(folder)?;
    let its_own = format!("refs/heads/{branch}");
    // Without it, `--branches` names the branch itself, and nothing would be only there.
    let but_it = format!("--exclude={branch}");
    let beside = ["rev-list", "--count", &its_own, "--not", &but_it];
    let kept = ["--branches", "--remotes", "--tags"];
    let count = git_at_top(folder, &[&beside[..], &kept].concat())?;
    let count: u64 = count.trim().parse().map_err(|_| count)?;
    if count > 0 {
        lost.push(format!("{count} commit(s) that only `{branch}` has"));
    }
    Ok(lost)
}

/// Whether a merge in `project` waits for the person to finish it. `git merge` refuses then, and undoing "its"
/// merge would undo theirs, with the conflicts they have solved.
///
/// # Errors
///
/// Git cannot tell.
pub fn has_open_merge(project: &Path) -> Result<bool, String> {
    let marker = git(
        project,
        &["rev-parse", WHOLE_PATH, "--git-path", "MERGE_HEAD"],
    )?;
    let marker = project.join(path_in(&marker));
    marker.try_exists().map_err(|error| error.to_string())
}

/// Goes before `--git-path`, for a path that does not begin in the folder that Git runs in. A link can lead from there to
/// the repository, and the name of a folder that is held can be one that leads through none.
pub(crate) const WHOLE_PATH: &str = "--path-format=absolute";

/// The path that Git answers with. Before 2.31 it does not know [`WHOLE_PATH`]: it repeats that, and the path begins in
/// the folder.
pub(crate) fn path_in(answer: &str) -> &str {
    let answer = answer.strip_prefix(WHOLE_PATH).unwrap_or(answer);
    answer.trim_matches(['\r', '\n'])
}

/// [`git_command`] in `folder`, with its repository: the [private one](private) where it has no other and there is one.
/// Arguments that go before the name of a Git command can still be added.
pub fn git_command_in(folder: &Path) -> Command {
    let mut command = git_command();
    if let Some(dir) = private::of(folder) {
        command.args(private::arguments(&dir));
    }
    command.current_dir(folder);
    command
}

/// Runs Git in `folder`, without an input and without a time limit. What it printed, with the end of the last line.
///
/// In a folder without a repository that is the [private one](private), when there is one.
///
/// This is the one to use. Whoever starts Git in another way says beside it why, and begins with [`git_command`].
///
/// # Errors
///
/// Why it failed, in Git's words, without credentials. At most 2048 bytes of them. When the first of `args` is [`AT_TOP`]
/// and the `.git` is gone, that is why.
pub fn git<Argument: AsRef<OsStr>>(folder: &Path, args: &[Argument]) -> Result<String, String> {
    let is_at_top = args.first().is_some_and(|first| first.as_ref() == AT_TOP);
    let mut command = match is_at_top {
        true => git_command(),
        false => git_command_in(folder),
    };
    let output = command
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("git could not be started: {error}"))?;
    printed_by(&output).map_err(|why| match is_at_top {
        true => why_at_top(folder, why),
        false => why,
    })
}

/// Goes before a Git command in a checkout with a `.git` of its own, such as every worktree. Git takes the repository that
/// this one names and looks for no other. Where it is gone, the next one further up can be the person's own project.
pub const AT_TOP: &str = "--git-dir=.git";

/// As [`git`], [at the top](AT_TOP) of a checkout.
fn git_at_top<Argument: AsRef<OsStr>>(folder: &Path, args: &[Argument]) -> Result<String, String> {
    let args = args.iter().map(AsRef::as_ref);
    let args: Vec<&OsStr> = [OsStr::new(AT_TOP)].into_iter().chain(args).collect();
    git(folder, &args)
}

/// Why Git failed [at the top](AT_TOP) of the checkout `folder`. `why` is what it said.
pub fn why_at_top(folder: &Path, why: String) -> String {
    match folder.join(".git").symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            "the folder has no `.git` any more, which `git worktree repair` in the project can put back".to_owned()
        }
        _ => why,
    }
}

/// What a Git command that has ended printed.
///
/// # Errors
///
/// Why it failed, as [`git`] says it.
pub fn printed_by(output: &Output) -> Result<String, String> {
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let mut reason = said_by(output);
    if reason.is_empty() {
        reason = output.status.to_string();
    }
    Err(truncate_utf8_bytes(&reason, MAX_REASON_BYTES))
}

/// What a Git command that has failed said, without credentials: its messages, or what it printed when there are
/// none. Empty when it said nothing at all. For whoever puts it in a message of its own, so nothing is cut: Git can
/// name the reason after a warning for each file.
pub fn said_by(output: &Output) -> String {
    let texts = [&output.stderr, &output.stdout].map(|bytes| String::from_utf8_lossy(bytes));
    let mut said = texts.iter().map(|text| text.trim());
    let said = said.find(|text| !text.is_empty());
    redact_string(said.unwrap_or_default()).0
}

/// Undoes the merge that Git just refused to finish in `project`. `false` when Git had not begun with it and so
/// changed nothing.
///
/// Only for a project that had no open merge before ([`has_open_merge`]). It would undo the person's own.
///
/// # Errors
///
/// The project is still in the middle of the merge.
pub fn undo_merge(project: &Path) -> Result<bool, String> {
    let has_begun = has_open_merge(project)?;
    if has_begun {
        git(project, &["merge", "--abort"])?;
    }
    Ok(has_begun)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_found_in_the_answer_of_a_git_that_does_not_know_the_word_for_a_whole_one() {
        let known = "/project/.git/MERGE_HEAD\n";
        let unknown = "--path-format=absolute\n.git/MERGE_HEAD\n";

        assert_eq!(path_in(known), "/project/.git/MERGE_HEAD");
        assert_eq!(path_in(unknown), ".git/MERGE_HEAD");
    }
}
