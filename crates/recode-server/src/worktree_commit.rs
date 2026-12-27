//! [`recode_tape::checkout`] for the tasks of the dashboard: the same, without holding a thread that others need.

use recode_core::Coded;
use recode_tape::checkout;
pub(crate) use recode_tape::checkout::{CommitError, OWN_NAME};
use serde_json::{Value, json};
use std::fmt;
use std::path::Path;
use std::process::Stdio;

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

/// [`checkout::commit_all`]
pub(crate) async fn commit_all(
    folder: &Path,
    branch: &str,
    settings: &'static [&'static str],
    message: &str,
) -> Result<(), CommitError> {
    let folder = folder.to_path_buf();
    let [branch, message] = [branch, message].map(str::to_owned);
    aside(move || checkout::commit_all(&folder, &branch, settings, &message)).await
}

/// [`checkout::has_open_merge`]
pub(crate) async fn has_open_merge(project: &Path) -> Result<bool, String> {
    let project = project.to_path_buf();
    aside(move || checkout::has_open_merge(&project)).await
}

/// [`checkout::has_commit`]
pub(crate) async fn has_commit(project: &Path) -> Result<bool, String> {
    let project = project.to_path_buf();
    aside(move || checkout::has_commit(&project)).await
}

/// [`checkout::lost_with`]
pub(crate) async fn lost_with(folder: &Path) -> Result<Vec<String>, String> {
    let folder = folder.to_path_buf();
    aside(move || checkout::lost_with(&folder)).await
}

/// [`checkout::lost_with_branch`]
pub(crate) async fn lost_with_branch(folder: &Path, branch: &str) -> Result<Vec<String>, String> {
    let (folder, branch) = (folder.to_path_buf(), branch.to_owned());
    aside(move || checkout::lost_with_branch(&folder, &branch)).await
}

/// [`checkout::current_branch`]
pub(crate) async fn current_branch(project: &Path) -> Result<Option<String>, String> {
    let project = project.to_path_buf();
    aside(move || checkout::current_branch(&project)).await
}

/// [`checkout::undo_merge`], for a merge of `branch` that Git did not finish. How the project is now, in words for
/// the person who asked for the merge.
pub(crate) async fn undo_merge(project: &Path, branch: &str) -> String {
    let project = project.to_path_buf();
    match aside(move || checkout::undo_merge(&project)).await {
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

/// [`checkout::git`]
pub(crate) async fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let folder = folder.to_path_buf();
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    aside(move || checkout::git(&folder, &args)).await
}

/// What Git prints for a command that only looks at `folder`, as [`crate::project_git::look`] runs it.
pub(crate) async fn look(folder: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = crate::project_git::look(folder, args).await;
    let output = command.stdin(Stdio::null()).output().await;
    let output = output.map_err(|error| format!("git could not be started: {error}"))?;
    checkout::printed_by(&output)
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
