//! Running a toolbox script the person trusts (see `toolbox_trust`).
//!
//! What runs is the bytes that were checked, not the file in the project: they are written to a
//! new file, readable and runnable only by the person, in a new private folder in Recodeing's own
//! folder, where no command can change them, and that copy is run. The folder is removed when the
//! script ends. The script runs in the project directory with the dashboard's environment, its
//! arguments as JSON on standard input, for at most [`RUN_TIMEOUT`].
//!
//! # Limits
//!
//! - `$0` is the copy's path, so a script that looks for files next to itself does not find
//!   them; the working directory is the project.
//! - Where Recodeing's folder does not allow running programs, the copy cannot start.

use crate::Shared;
use recode_ext::toolbox::ToolboxScript;
use recode_gate::programs::Program;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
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
    /// It ran longer than [`RUN_TIMEOUT`] and was stopped, with what it started.
    Timeout,
}

/// The checked bytes, written where only the person can read, change or run them.
struct PrivateCopy {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl PrivateCopy {
    fn write(state: &Shared, script: &ToolboxScript) -> std::io::Result<Self> {
        let dir = state.work_folder(COPY_PREFIX)?;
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
    state: &Shared,
    project: &Path,
    script: &ToolboxScript,
    payload: &[u8],
) -> Result<Output, RunError> {
    let copy = PrivateCopy::write(state, script).map_err(|error| {
        tracing::warn!(%error, "could not write the private copy of a toolbox script");
        RunError::Spawn
    })?;
    let result = run_copy(project, &copy.path, payload).await;
    copy.remove();
    result
}

async fn run_copy(project: &Path, program: &Path, payload: &[u8]) -> Result<Output, RunError> {
    let mut attempt = 1;
    let started = loop {
        let mut cmd = Command::new(program);
        cmd.current_dir(project)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match Program::start(&mut cmd, Stdio::piped()) {
            Ok(started) => break started,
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
    let ended = started.output_within(payload, RUN_TIMEOUT).await;
    ended.map_err(|_| RunError::Timeout)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The bytes that were checked are the bytes that run: a file swapped on disk after the
    /// check does not run in their place, and the copy is where no command can swap it.
    #[tokio::test]
    async fn the_checked_bytes_run_not_the_file_on_disk() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let project = top.join("project");
        std::fs::create_dir(&project).unwrap();
        let state = crate::tests::automation_state(&project, &top);
        let path = project.join("tool.sh");
        std::fs::write(&path, "#!/bin/sh\necho swapped\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = ToolboxScript {
            name: "tool.sh".to_string(),
            relative: ".recode/toolbox/tool.sh".to_string(),
            path: path.clone(),
            contents: b"#!/bin/sh\necho checked; pwd; read line; echo \"$line\"; echo \"$0\"\n"
                .to_vec(),
        };

        let out = run(&state, &project, &script, b"{\"a\":1}").await.unwrap();

        let stdout = String::from_utf8_lossy(&out.stdout);
        let expected = format!("checked\n{}\n{{\"a\":1}}\n", project.display());
        let copy = stdout.strip_prefix(&*expected).unwrap_or_else(|| {
            let stderr = String::from_utf8_lossy(&out.stderr);
            panic!("{stdout}{stderr}")
        });
        let copy = Path::new(copy.trim_end());
        let place = state.work_dir().unwrap();
        assert!(copy.starts_with(&place), "{}", copy.display());
        // The copy that ran is gone.
        let left = std::fs::read_dir(&place).unwrap().count();
        assert_eq!(left, 0, "a private copy was left behind");
    }
}
