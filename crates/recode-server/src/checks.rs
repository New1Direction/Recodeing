//! Runs a line that a person wrote to find something out, such as whether the tests pass.
//!
//! # Limits
//!
//! - A line has not ended while something that it started holds its output open: a server that it leaves in the background
//!   makes it take too long, and is stopped with it.
//! - The line has no terminal and nothing to read.

use recode_gate::programs::{self, RunError};
use std::path::Path;
use std::process::Output;
use std::time::Duration;
use tokio::process::Command;

/// How the shell is started that runs a line.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Shell {
    #[cfg(all(test, unix))]
    Plain,
    /// With what the person's profile sets, such as `PATH`.
    Login,
}

/// Runs `line` in `folder` and gives what it printed. After `limit` it is stopped with everything it started.
pub(crate) async fn run(
    shell: Shell,
    line: &str,
    folder: &Path,
    limit: Duration,
) -> Result<Output, RunError> {
    let how = match shell {
        #[cfg(all(test, unix))]
        Shell::Plain => "-c",
        Shell::Login => "-lc",
    };
    let mut command = Command::new("sh");
    command.args([how, line]).current_dir(folder);
    programs::check_within(&mut command, limit).await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_that_leaves_something_running_has_not_ended() {
        let folder = tempfile::tempdir().unwrap();
        for shell in [Shell::Plain, Shell::Login] {
            let line = "(sleep 3; touch late) & exit 0";
            let ran = run(shell, line, folder.path(), Duration::from_secs(1)).await;
            assert!(matches!(ran, Err(RunError::Timeout { .. })), "{ran:?}");
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!folder.path().join("late").exists(), "it went on");
        let ran = run(
            Shell::Plain,
            "echo said; exit 3",
            folder.path(),
            Duration::from_secs(9),
        );
        let ran = ran.await.unwrap();
        assert_eq!(
            (ran.status.code(), &ran.stdout[..]),
            (Some(3), &b"said\n"[..])
        );
    }
}
