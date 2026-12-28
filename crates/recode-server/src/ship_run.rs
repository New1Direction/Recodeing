//! Programs that Ship starts, such as `gh` and `wrangler`, each with a time limit.
//!
//! When the time is up, or when nobody waits for the answer any more, the program is stopped with everything
//! that it started. What it had sent by then is not known here, so the message does not say that it failed.
//! Its limits are those of [`programs`].
//!
//! Git for a commit ([`output`]) stays with the terminal of the dashboard, where a key can ask for its passphrase.
//! So only Git itself is stopped then, and a hook that it started can go on.

use recode_gate::programs::{self, RunError};
use recode_tape::checkout::{Checkout, command_with_git};
use recode_tape::redact::redact_string;
use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::process::Command;

/// Run `bin` in `folder`, which was made for it. The answer is whether it went well, and what it said.
pub(super) async fn run_bounded(
    bin: &str,
    arguments: &[&str],
    folder: &Path,
    limit: Duration,
) -> Result<(bool, String), String> {
    let mut command = command_in(bin, arguments, folder);
    // The person's home can be a repository. Its branch and its last message are not for the page that is sent.
    if let Some(around) = folder.parent() {
        command.env("GIT_CEILING_DIRECTORIES", around);
    }
    let (went_well, said) = answered(command, bin, limit).await?;
    Ok((went_well, redact_string(said.join("\n").trim()).0))
}

fn command_in(bin: &str, arguments: &[&str], folder: &Path) -> Command {
    let mut command = Command::from(command_with_git(bin));
    command.args(arguments).current_dir(folder);
    // Nobody is at a terminal here to answer `git`.
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NODE_DISABLE_COMPILE_CACHE", "1")
        .env_remove("NODE_COMPILE_CACHE")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH");
    command
}

/// As [`run_bounded`], with its output and its errors apart. Nothing is taken out of them.
async fn answered(
    mut command: Command,
    bin: &str,
    limit: Duration,
) -> Result<(bool, [String; 2]), String> {
    let ended = programs::output_within(&mut command, limit).await;
    let ended = ended.map_err(|error| match error {
        RunError::Timeout { .. } => format!(
            "`{bin}` did not end within {} seconds and was stopped. If it was sending something, that may still have gone out: look there before you try again",
            limit.as_secs()
        ),
        RunError::Spawn { reason, .. } => format!("failed to run `{bin}`: {reason}"),
        RunError::Io { reason, .. } => format!("`{bin}` could not be waited for: {reason}"),
    })?;
    let said = [ended.stdout, ended.stderr];
    let said = said.map(|said| String::from_utf8_lossy(&said).trim().to_owned());
    Ok((ended.status.success(), said))
}

/// How long GitHub has for a new pull request.
const PULL_REQUEST_LIMIT: Duration = Duration::from_secs(60);

/// Opens a pull request for the branch in `folder` (anchored to `project`) with `gh`, and gives its
/// address. An `Err` says why there is none, or that nobody knows.
pub(crate) async fn open_pull_request(
    project: &Path,
    folder: &Path,
    title: &str,
    body: &str,
    is_draft: bool,
) -> Result<String, String> {
    let mut arguments = vec!["pr", "create", "--title", title, "--body", body];
    if is_draft {
        arguments.push("--draft");
    }
    let wt = Checkout::open_in_project(project, folder).map_err(String::from)?;
    let mut command = Command::from(wt.command_with_git("gh"));
    command
        .args(&arguments)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NODE_DISABLE_COMPILE_CACHE", "1")
        .env_remove("NODE_COMPILE_CACHE")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH");
    let asked = answered(command, "gh", PULL_REQUEST_LIMIT).await;
    let (went_well, said) = asked?;
    if went_well {
        return Ok(redact_string(&address_in(&said)).0);
    }
    Err(redact_string(said.join("\n").trim()).0)
}

/// `gh` ends its output with the address, after what else it has to say. What it tells on the side, such as that there is
/// a newer version, can have an address too.
fn address_in(said: &[String; 2]) -> String {
    let address = said.iter().find_map(|said| {
        said.split_whitespace()
            .rfind(|word| word.starts_with("https://"))
    });
    address.map_or_else(|| said.join("\n").trim().to_owned(), str::to_owned)
}

/// How long a program that was asked to stop has for putting its own files in order. Git takes its locks away.
const TO_STOP: Duration = Duration::from_secs(2);

/// Run `command`, which is asked to stop after `limit` and stopped a moment later.
pub(super) async fn output(mut command: Command, limit: Duration) -> Result<Output, String> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let running = command.spawn().map_err(|e| e.to_string())?;
    let id = running.id();
    let mut ended = std::pin::pin!(running.wait_with_output());
    if let Ok(ended) = tokio::time::timeout(limit, &mut ended).await {
        return ended.map_err(|e| e.to_string());
    }
    if let Some(id) = id.filter(|_| cfg!(unix)) {
        ask_to_end(id);
        let _ = tokio::time::timeout(TO_STOP, &mut ended).await;
    }
    Err(format!(
        "it did not end within {} seconds and was stopped",
        limit.as_secs()
    ))
}

/// A program can have ended just now, and then there is nothing to stop.
fn ask_to_end(id: u32) {
    let mut kill = std::process::Command::new("/bin/kill");
    kill.args(["-TERM", &id.to_string()]);
    let _ = kill.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A program that puts something online after a while, through another one.
    fn slow(online: &Path) -> String {
        format!("sh -c 'sleep 3; touch \"{}\"'; :", online.display())
    }

    #[tokio::test]
    async fn a_program_whose_time_is_up_can_put_its_files_in_order() {
        let folder = tempfile::tempdir().unwrap();
        let lock = folder.path().join("index.lock");
        std::fs::write(&lock, "").unwrap();
        let mut git = Command::new("sh");
        let text = "trap 'rm index.lock; exit 1' TERM; while :; do sleep 0.05; done";
        git.args(["-c", text]).current_dir(folder.path());
        let said = output(git, Duration::from_millis(500)).await.unwrap_err();
        assert!(said.contains("was stopped"), "{said}");
        assert!(!lock.exists(), "the next command of Git would be refused");

        let mut deaf = Command::new("sh");
        deaf.args(["-c", "trap '' TERM; while :; do sleep 0.05; done"]);
        assert!(output(deaf, Duration::from_millis(100)).await.is_err());
    }

    #[tokio::test]
    async fn a_program_that_is_stopped_puts_nothing_online_later() {
        let folder = tempfile::tempdir().unwrap();
        let online = folder.path().join("online");
        let arguments = ["-c", &slow(&online)];
        let limit = Duration::from_secs(1);
        let ended = run_bounded("sh", &arguments, folder.path(), limit).await;
        let message = ended.unwrap_err();
        assert!(message.contains("within 1 seconds"), "{message}");
        assert!(message.contains("may still have gone out"), "{message}");

        // The same when the person closes the page.
        let limit = Duration::from_secs(60);
        let closed = run_bounded("sh", &arguments, folder.path(), limit);
        let closed = tokio::time::timeout(Duration::from_secs(1), closed).await;
        assert!(closed.is_err());
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!online.exists(), "it went on");
    }

    #[tokio::test]
    async fn a_program_that_ends_in_time_says_how() {
        let folder = tempfile::tempdir().unwrap();
        let limit = Duration::from_secs(60);
        let run = |script: &'static str| {
            let folder = folder.path().to_owned();
            async move { run_bounded("sh", &["-c", script], &folder, limit).await }
        };
        let said = run("echo out; echo err >&2").await.unwrap();
        assert_eq!(said, (true, "out\nerr".to_owned()));
        assert!(!run("exit 3").await.unwrap().0);
        // What it leaves running on purpose is its own matter.
        let left = folder.path().join("left");
        let script = format!("(sleep 1; touch '{}') >/dev/null 2>&1 &", left.display());
        let (is_ok, _) = run_bounded("sh", &["-c", &script], folder.path(), limit)
            .await
            .unwrap();
        assert!(is_ok);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(left.exists());
        let missing = run_bounded("no-such-program", &[], folder.path(), limit).await;
        assert!(missing.unwrap_err().contains("failed to run"));
    }

    #[test]
    fn the_address_of_a_pull_request_is_what_gh_says_last() {
        let said = |out: &str, err: &str| address_in(&[out.to_owned(), err.to_owned()]);
        let address = "https://github.com/a/b/pull/7";
        let newer = "A new release of gh is available\nhttps://github.com/cli/cli/releases/tag/v3";
        assert_eq!(said(&format!("Creating\n{address}"), newer), address);
        assert_eq!(said("", &format!("{address}\nWarning: 1 change")), address);
        assert_eq!(said("opened", ""), "opened");
    }
}
