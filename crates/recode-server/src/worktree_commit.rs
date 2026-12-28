//! [`recode_tape::checkout`] for the tasks of the dashboard: the same, without holding a thread that others need, and in
//! a folder that nothing can take the place of meanwhile ([`HeldFolder`]). Git runs programs that the folder it is in
//! names, and in no sandbox.

use crate::project_git;
use recode_core::Coded;
use recode_tape::checkout::{self, Checkout, CheckoutError};
pub(crate) use recode_tape::checkout::{CommitError, OWN_NAME};
use recode_tools::HeldFolder;
use serde_json::{Value, json};
use std::fmt;
use std::path::Path;
use std::process::Stdio;
use tokio::process::Command;

/// Why something was not done, for the answer to the person who asked for it.
#[derive(Debug)]
pub(crate) struct Refused {
    pub(crate) error: String,
    code: Option<&'static str>,
}

impl Refused {
    /// Nothing was done, because the work could not be put on its branch. `what` says which thing it was.
    pub(crate) fn uncommitted(what: &str, why: &CommitError) -> Self {
        Self {
            error: format!("{what}: {why}."),
            code: Some(why.code()),
        }
    }

    pub(crate) fn coded(code: &'static str, error: String) -> Self {
        Self {
            error,
            code: Some(code),
        }
    }

    pub(crate) fn view(&self) -> Value {
        match self.code {
            Some(code) => json!({ "error": self.error, "code": code }),
            None => json!({ "error": self.error }),
        }
    }
}

impl From<String> for Refused {
    fn from(error: String) -> Self {
        Self { error, code: None }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.error)
    }
}

/// [`Checkout::commit_all`], anchored to `project` so `<worktree>/.git` is never trusted.
pub(crate) async fn commit_all(
    project: &Path,
    folder: &Path,
    branch: &str,
    settings: &'static [&'static str],
    message: &str,
) -> Result<(), CommitError> {
    let known = folder.to_path_buf();
    let (project, folder) = (project.to_path_buf(), folder.to_path_buf());
    let [branch, message] = [branch, message].map(str::to_owned);
    aside(move || {
        let wt = Checkout::open_in_project(&project, &folder)?;
        wt.commit_all(&branch, settings, &message)
            .map_err(|why| why.in_folder(&known))
    })
    .await
}

/// [`checkout::has_open_merge`]
pub(crate) async fn has_open_merge(project: &Path) -> Result<bool, String> {
    in_place(project, checkout::has_open_merge).await
}

/// [`checkout::has_commit`]
pub(crate) async fn has_commit(project: &Path) -> Result<bool, String> {
    let project = project.to_path_buf();
    aside(move || checkout::has_commit(&project)).await
}

/// [`Checkout::lost_with`], anchored to `project`.
pub(crate) async fn lost_with(project: &Path, folder: &Path) -> Result<Vec<String>, String> {
    let (project, folder) = (project.to_path_buf(), folder.to_path_buf());
    aside(move || {
        let wt = Checkout::open_in_project(&project, &folder)?;
        wt.lost_with().map_err(String::from)
    })
    .await
}

/// [`Checkout::lost_with_branch`], anchored to `project`.
pub(crate) async fn lost_with_branch(
    project: &Path,
    folder: &Path,
    branch: &str,
) -> Result<Vec<String>, String> {
    let (project, folder, branch) = (
        project.to_path_buf(),
        folder.to_path_buf(),
        branch.to_owned(),
    );
    aside(move || {
        let wt = Checkout::open_in_project(&project, &folder)?;
        wt.lost_with_branch(&branch).map_err(String::from)
    })
    .await
}

/// [`checkout::current_branch`]
pub(crate) async fn current_branch(project: &Path) -> Result<Option<String>, String> {
    in_place(project, checkout::current_branch).await
}

/// [`checkout::undo_merge`], for a merge of `branch` that Git did not finish. How the project is now, in words for
/// the person who asked for the merge.
pub(crate) async fn undo_merge(project: &Path, branch: &str) -> String {
    match in_place(project, checkout::undo_merge).await {
        Ok(true) => format!(
            "The merge of `{branch}` stopped, and was aborted cleanly, so your project is as it was."
        ),
        Ok(false) => {
            format!("`{branch}` was not merged. Git did not begin, so your project is as it was.")
        }
        Err(why) => format!(
            "The merge of `{branch}` stopped, and your project is still in the middle of it, because it could not be undone: {why}."
        ),
    }
}

/// [`checkout::git`] in a project repository.
pub(crate) async fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    in_place(folder, move |folder| checkout::git(folder, &args)).await
}

/// [`Checkout::git`] in `folder` anchored to `project` (ignoring `<worktree>/.git`).
pub(crate) async fn git_in(
    project: &Path,
    folder: &Path,
    args: &[&str],
) -> Result<String, CheckoutError> {
    let (project, folder) = (project.to_path_buf(), folder.to_path_buf());
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    let answer = tokio::task::spawn_blocking(move || {
        let wt = Checkout::open_in_project(&project, &folder)?;
        wt.git(&args)
    })
    .await;
    answer.unwrap_or_else(|error| {
        Err(CheckoutError::Git(format!(
            "the look at the checkout ended early: {error}"
        )))
    })
}

/// What Git prints for a command that only looks at a project repository, as [`project_git::look`] runs it.
pub(crate) async fn look(folder: &Path, args: &[&str]) -> Result<String, String> {
    let held = HeldFolder::open(folder).map_err(String::from)?;
    printed(project_git::look(held.as_ref(), args).await).await
}

/// What Git prints for a command that only looks at `folder` anchored to `project`, without reading `<worktree>/.git`.
pub(crate) async fn look_in(
    project: &Path,
    folder: &Path,
    args: &[&str],
) -> Result<String, CheckoutError> {
    let (project, folder) = (project.to_path_buf(), folder.to_path_buf());
    let checkout =
        tokio::task::spawn_blocking(move || Checkout::open_in_project(&project, &folder))
            .await
            .unwrap_or_else(|error| {
                Err(CheckoutError::Git(format!(
                    "the look at the checkout ended early: {error}"
                )))
            })?;
    printed(project_git::look_in_checkout(&checkout, args).await)
        .await
        .map_err(CheckoutError::Git)
}

async fn printed(mut command: Command) -> Result<String, String> {
    let output = command.stdin(Stdio::null()).output().await;
    let output = output.map_err(|error| format!("git could not be started: {error}"))?;
    checkout::printed_by(&output)
}

/// `work` in `folder`, which has to be resolved, on a thread where it can wait for Git. A link that took the folder's place
/// since is not followed: the folder can be one that the commands of an agent may change.
async fn in_place<Answer: Send + 'static, Why: From<String> + Send + 'static>(
    folder: &Path,
    work: impl FnOnce(&Path) -> Result<Answer, Why> + Send + 'static,
) -> Result<Answer, Why> {
    let folder = folder.to_path_buf();
    aside(move || {
        let held = HeldFolder::open(&folder).map_err(String::from)?;
        work(held.as_ref())
    })
    .await
}

/// `work` on a thread where it can wait for Git.
pub(crate) async fn aside<Answer: Send + 'static, Why: From<String> + Send + 'static>(
    work: impl FnOnce() -> Result<Answer, Why> + Send + 'static,
) -> Result<Answer, Why> {
    let answer = tokio::task::spawn_blocking(work).await;
    answer.unwrap_or_else(|error| {
        Err(format!("the look at the checkout ended early: {error}").into())
    })
}
