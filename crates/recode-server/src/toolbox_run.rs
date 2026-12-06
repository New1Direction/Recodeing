//! Running a toolbox script the person trusts (see `toolbox_trust`).
//!
//! What runs is the bytes that were checked, not the file in the project: they are written to a
//! new file, readable and runnable only by the person, in a new private folder in the system
//! temporary folder, and that copy is run. The folder is removed when the script ends. The script
//! runs in the project directory with the dashboard's environment, its arguments as JSON on
//! standard input, for at most [`RUN_TIMEOUT`].
//!
//! # Limits
//!
//! - `$0` is the copy's path, so a script that looks for files next to itself does not find
//!   them; the working directory is the project.
//! - Where the temporary folder does not allow running programs, the copy cannot start.

use recode_ext::toolbox::ToolboxScript;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// How long a script may run.
pub(crate) const RUN_TIMEOUT: Duration = Duration::from_secs(10);
/// The start of the name of the private folder a script's checked bytes are copied to.
const COPY_PREFIX: &str = "recode-toolbox-";
/// `ETXTBSY`, the same number on Linux and macOS: a file just written can still be open in a
/// child another thread is starting, until that child runs its own program.
const TEXT_FILE_BUSY: i32 = 26;
const SPAWN_ATTEMPTS: u32 = 5;
const SPAWN_RETRY_DELAY: Duration = Duration::from_millis(20);

/// Why a script did not finish.
#[derive(Debug)]
pub(crate) enum RunError {
    /// The copy could not be written, or started.
    Spawn,
    /// It ran longer than [`RUN_TIMEOUT`] and was stopped.
    Timeout,
}

/// The checked bytes, written where only the person can read, change or run them.
struct PrivateCopy {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl PrivateCopy {
    fn write(script: &ToolboxScript) -> std::io::Result<Self> {
        // `tempfile` makes the folder with a random name, readable only by the person.
        let dir = tempfile::Builder::new().prefix(COPY_PREFIX).tempdir()?;
        let path = dir.path().join(&script.name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o700);
        let mut file = options.open(&path)?;
        file.write_all(&script.contents)?;
        // Closed before it runs: a program still open for writing cannot be started.
        drop(file);
        Ok(Self { dir, path })
    }

    /// Remove the folder and say so if that failed.
    fn remove(self) {
        let shown = self.dir.path().display().to_string();
        if let Err(error) = self.dir.close() {
            tracing::warn!(folder = %shown, %error, "the private copy of a toolbox script was not removed");
        }
    }
}

/// Run the checked bytes of `script` in `project` with `payload` on standard input.
pub(crate) async fn run(
    project: &Path,
    script: &ToolboxScript,
    payload: &[u8],
) -> Result<Output, RunError> {
    let copy = PrivateCopy::write(script).map_err(|error| {
        tracing::warn!(%error, "could not write the private copy of a toolbox script");
        RunError::Spawn
    })?;
    let result = run_copy(project, &copy.path, payload).await;
    copy.remove();
    result
}

async fn run_copy(project: &Path, program: &Path, payload: &[u8]) -> Result<Output, RunError> {
    let mut attempt = 1;
    let mut child = loop {
        let mut cmd = Command::new(program);
        cmd.current_dir(project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        match cmd.spawn() {
            Ok(child) => break child,
            Err(error)
                if error.raw_os_error() == Some(TEXT_FILE_BUSY) && attempt < SPAWN_ATTEMPTS =>
            {
                attempt += 1;
                tokio::time::sleep(SPAWN_RETRY_DELAY).await;
            }
            Err(error) => {
                tracing::warn!(%error, "could not start the private copy of a toolbox script");
                return Err(RunError::Spawn);
            }
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload).await;
    }
    match tokio::time::timeout(RUN_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => Ok(out),
        _ => Err(RunError::Timeout),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The bytes that were checked are the bytes that run: a file swapped on disk after the
    /// check does not run in their place.
    #[tokio::test]
    async fn the_checked_bytes_run_not_the_file_on_disk() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let path = project.join("tool.sh");
        std::fs::write(&path, "#!/bin/sh\necho swapped\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = ToolboxScript {
            name: "tool.sh".to_string(),
            relative: ".recode/toolbox/tool.sh".to_string(),
            path: path.clone(),
            contents: b"#!/bin/sh\necho checked; pwd; read line; echo \"$line\"\n".to_vec(),
        };

        let out = run(&project, &script, b"{\"a\":1}").await.unwrap();

        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            stdout,
            format!("checked\n{}\n{{\"a\":1}}\n", project.display()),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // The copy that ran is gone.
        let copies: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(COPY_PREFIX))
            .filter(|entry| entry.path().join("tool.sh").exists())
            .collect();
        assert!(copies.is_empty(), "a private copy was left behind");
    }
}
