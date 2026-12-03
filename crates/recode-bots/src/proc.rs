//! Processes that outlive the controller.
//!
//! Every run is started through a small `/bin/sh` wrapper in its own process group. The wrapper
//! sends the command's output to `stdout`/`stderr` files in the run folder and, when the command
//! ends, writes its exit status to `exit` (through a rename, so a reader never sees half a
//! number). A restarted controller needs nothing from the old one: it reads the files, and checks
//! whether the recorded process is still the same run by looking for the run's token in the
//! process's command line, which guards against a reused process id.

use crate::error::{BotsError, Result};
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const WRAPPER: &str = r#"printf '%s' "$$" >"$RECODE_BOT_RUN_DIR/pid"
"$@" >"$RECODE_BOT_RUN_DIR/stdout" 2>"$RECODE_BOT_RUN_DIR/stderr" </dev/null
code=$?
printf '%s' "$code" >"$RECODE_BOT_RUN_DIR/exit.tmp" && mv "$RECODE_BOT_RUN_DIR/exit.tmp" "$RECODE_BOT_RUN_DIR/exit""#;

/// What to start.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The command and its arguments.
    pub argv: Vec<OsString>,
    pub cwd: PathBuf,
    /// Extra environment variables. The rest is inherited.
    pub env: Vec<(String, OsString)>,
    /// The run folder: `stdout`, `stderr`, `exit` and `tmp/` go here.
    pub dir: PathBuf,
    /// Unique token for this run, visible in the process list.
    pub token: String,
}

/// Start `launch` detached in a new process group. The returned child must be polled with
/// `try_wait` while the controller lives, so it does not linger as a zombie.
pub fn spawn(launch: &Launch) -> Result<Child> {
    let Some((program, args)) = launch.argv.split_first() else {
        return Err(BotsError::Environment("empty command".into()));
    };
    if !launch
        .token
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(BotsError::Environment(
            "run token has unexpected characters".into(),
        ));
    }
    let tmp = launch.dir.join("tmp");
    std::fs::create_dir_all(&tmp)?;
    for stale in ["exit", "exit.tmp", "pid"] {
        match std::fs::remove_file(launch.dir.join(stale)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(WRAPPER)
        .arg(format!("recode-bot-run-{}", launch.token))
        .arg(program)
        .args(args)
        .current_dir(&launch.cwd)
        .env("RECODE_BOT_RUN_DIR", &launch.dir)
        .env("TMPDIR", &tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    for (key, value) in &launch.env {
        cmd.env(key, value);
    }
    cmd.spawn().map_err(|e| {
        BotsError::Environment(format!(
            "could not start {}: {e}",
            Path::new(program).display()
        ))
    })
}

/// The exit status a finished run left behind, if it finished.
pub fn read_exit(dir: &Path) -> Result<Option<i64>> {
    match std::fs::read_to_string(dir.join("exit")) {
        Ok(text) => text.trim().parse::<i64>().map(Some).map_err(|_| {
            BotsError::Environment(format!("unreadable exit status `{}`", text.trim()))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The process id the wrapper recorded, if it got that far.
pub fn read_pid(dir: &Path) -> Result<Option<i64>> {
    match std::fs::read_to_string(dir.join("pid")) {
        Ok(text) => Ok(text.trim().parse::<i64>().ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Whether process `pid` is alive and is still the run with `token`.
pub fn is_alive(pid: i64, token: &str) -> bool {
    if pid <= 1 {
        return false;
    }
    let Ok(out) = Command::new("/bin/ps")
        .args(["-o", "stat=,command=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.trim();
    // A zombie (`Z`) has finished; its parent just has not collected it yet.
    !line.is_empty() && !line.starts_with('Z') && line.contains(&format!("recode-bot-run-{token}"))
}

/// Ask the run's whole process group to stop (`TERM`), or force it (`KILL`).
pub fn signal_group(pid: i64, force: bool) -> Result<()> {
    if pid <= 1 {
        return Err(BotsError::Environment(format!(
            "refusing to signal process {pid}"
        )));
    }
    let signal = if force { "-KILL" } else { "-TERM" };
    let status = Command::new("/bin/kill")
        .args([signal, "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(BotsError::Environment(format!(
            "could not signal process group {pid}"
        )))
    }
}

/// Read at most `max` bytes of a run file (missing files read as empty).
pub fn read_capped(path: &Path, max: usize) -> Result<String> {
    use std::io::Read;
    match std::fs::File::open(path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(max as u64).read_to_end(&mut bytes)?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_exit(dir: &Path) -> i64 {
        let start = Instant::now();
        loop {
            if let Some(code) = read_exit(dir).unwrap() {
                return code;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "run did not finish"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn records_output_and_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let launch = Launch {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "echo hi; echo oops >&2; exit 3".into(),
            ],
            cwd: dir.path().to_path_buf(),
            env: vec![],
            dir: dir.path().join("run"),
            token: "t1".into(),
        };
        let mut child = spawn(&launch).unwrap();
        assert_eq!(wait_exit(&launch.dir), 3);
        child.wait().unwrap();
        assert_eq!(
            read_capped(&launch.dir.join("stdout"), 100).unwrap(),
            "hi\n"
        );
        assert_eq!(
            read_capped(&launch.dir.join("stderr"), 100).unwrap(),
            "oops\n"
        );
    }

    #[test]
    fn liveness_follows_the_token_and_group_kill_stops_it() {
        let dir = tempfile::tempdir().unwrap();
        let launch = Launch {
            argv: vec!["/bin/sleep".into(), "30".into()],
            cwd: dir.path().to_path_buf(),
            env: vec![],
            dir: dir.path().join("run"),
            token: "t2".into(),
        };
        let mut child = spawn(&launch).unwrap();
        let pid = i64::from(child.id());
        assert!(is_alive(pid, "t2"));
        assert!(!is_alive(pid, "someone-else"));
        signal_group(pid, false).unwrap();
        child.wait().unwrap();
        assert!(!is_alive(pid, "t2"));
        assert_eq!(read_exit(&launch.dir).unwrap(), None);
    }
}
