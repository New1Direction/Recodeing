//! Git for the changes panel.

use crate::project_git;
use recode_tape::checkout::git_command;
use recode_tools::HeldFolder;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub(super) const GIT_TIMEOUT: Duration = Duration::from_secs(10);

/// What Git said: whether it worked, its answer, and its messages.
pub(super) type Said = (bool, String, String);

/// Run Git to look at the project. Nothing that the project names runs.
pub(super) async fn look(project: &Path, args: &[&str]) -> Result<Said, String> {
    text(finish(project_git::look(project, args).await).await)
}

/// As [`look`], with the answer as Git gives it: a file need not be UTF-8.
pub(super) async fn look_raw(project: &Path, args: &[&str]) -> Result<(bool, Vec<u8>), String> {
    let out = finish(project_git::look(project, args).await).await?;
    Ok((out.status.success(), out.stdout))
}

/// As [`look`], for a command that reads `input`.
pub(super) async fn look_with(project: &Path, args: &[&str], input: &[u8]) -> Result<Said, String> {
    let mut command = project_git::look(project, args).await;
    command.stdin(Stdio::piped());
    let mut child = started(command)?;
    if let Some(mut stdin) = child.stdin.take() {
        // A Git that stops early says why itself.
        let _ = stdin.write_all(input).await;
    }
    text(ended(child).await)
}

/// Run Git to do what a person asked for, with the project's filters and hooks. Not `worktree_commit::git`: the panel
/// does not wait longer than [`GIT_TIMEOUT`], and tells apart what Git printed and what it said.
pub(super) async fn run_git(project: &Path, args: &[&str]) -> Result<Said, String> {
    let (command, _held) = own(project, args)?;
    text(finish(command).await)
}

/// As [`run_git`], with the answer in the file `to`.
pub(super) async fn run_git_into(
    project: &Path,
    args: &[&str],
    to: std::fs::File,
) -> Result<Said, String> {
    let (mut command, _held) = own(project, args)?;
    command.stdin(Stdio::null()).stdout(to);
    text(ended(started(command)?).await)
}

/// Git in `project`, for a start while that is held: a link in its place leads to another repository of the person.
fn own(project: &Path, args: &[&str]) -> Result<(Command, HeldFolder), String> {
    let held = HeldFolder::open(project)?;
    let mut command = Command::from(git_command());
    command.args(args).current_dir(&held);
    Ok((command, held))
}

async fn finish(mut command: Command) -> Result<std::process::Output, String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    ended(started(command)?).await
}

fn started(mut command: Command) -> Result<tokio::process::Child, String> {
    command
        // A path is the name of one file, also when it has a `*` in it.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not launch git: {e}"))
}

async fn ended(child: tokio::process::Child) -> Result<std::process::Output, String> {
    tokio::time::timeout(GIT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "git command timed out".to_string())?
        .map_err(|e| format!("git failed: {e}"))
}

fn text(out: Result<std::process::Output, String>) -> Result<Said, String> {
    let out = out?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

pub(super) async fn is_git_repo(project: &Path) -> bool {
    matches!(
        run_git(project, &["rev-parse", "--is-inside-work-tree"]).await,
        Ok((true, out, _)) if out.trim() == "true"
    )
}

pub(super) async fn current_branch(project: &Path) -> String {
    match run_git(project, &["rev-parse", "--abbrev-ref", "HEAD"]).await {
        Ok((true, out, _)) if !out.trim().is_empty() => out.trim().to_string(),
        _ => "HEAD".to_string(),
    }
}
