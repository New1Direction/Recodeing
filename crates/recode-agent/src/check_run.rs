//! One run of a check that a person set: `--until`, and the check of what an editing helper proposes.
//!
//! In the sandbox it runs as a command of the model does. Outside it, it is the person's own command: `sh -c`, with the
//! environment that commands get, so without keys. Either way the check is stopped on timeout or cancel, with what it
//! started. It has ended when what it started has let go of its output too: a check that leaves a server running with the
//! output open takes too long.
//!
//! Limits: what the check changed before it was stopped stays. Outside the sandbox those of [`recode_gate::programs`]:
//! a check can start a program that leaves its process group, and that goes on.

use crate::AgentError;
use recode_core::{CancellationToken, ToolCall};
use recode_gate::programs::{Program, RunError};
use std::path::Path;
use std::time::{Duration, Instant};

/// The longest a check in the sandbox may take, as any command there.
const SANDBOXED_MAX_MS: u64 = 1_800_000;

/// One run of the check.
pub(crate) struct CheckRun {
    pub(crate) passed: bool,
    pub(crate) exit_code: Option<i32>,
    /// Set when the check was stopped for taking too long.
    pub(crate) timed_out: bool,
    pub(crate) output: String,
    pub(crate) seconds: u64,
}

impl CheckRun {
    /// How the check ended, in words; an exit code that was not observed is not shown as one.
    pub(crate) fn ending(&self) -> String {
        match (self.exit_code, self.timed_out) {
            (Some(code), _) => format!("exit {code}"),
            (None, true) => format!("stopped after {} s", self.seconds),
            (None, false) => "ended by a signal, exit code unknown".to_string(),
        }
    }
}

/// Runs the check in the sandbox, also when the commands of the model run without one: the person asked for it.
/// Where the sandbox cannot be had, the check does not run, and that is an error and not a check that failed.
pub(crate) async fn in_sandbox(
    root: &Path,
    command: &str,
    timeout: Duration,
    base: &recode_tools::ExecutionOptions,
    cancel: Option<&CancellationToken>,
) -> Result<CheckRun, AgentError> {
    let started = Instant::now();
    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(SANDBOXED_MAX_MS);
    let call = ToolCall {
        id: "check".into(),
        name: "execute_command".into(),
        input: serde_json::json!({
            "command": command,
            "timeout_ms": timeout_ms.min(SANDBOXED_MAX_MS),
        }),
    };
    let prepared = recode_tools::prepare(&call, root)
        .map_err(|error| AgentError::Rolling(format!("cannot prepare the check: {error}")))?;
    let options = recode_tools::ExecutionOptions {
        booth: match base.booth {
            recode_tools::Booth::Vm => recode_tools::Booth::Vm,
            _ => recode_tools::Booth::Required,
        },
        // It tells how to run commands without the sandbox, and here the person asked for it.
        booth_unavailable_hint: None,
        cancel: cancel.cloned(),
        ..base.clone()
    };
    let folder = root.to_path_buf();
    let output = tokio::task::spawn_blocking(move || prepared.run_with(&folder, &options))
        .await
        .map_err(|error| AgentError::Rolling(format!("the check's worker failed: {error}")))?;
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(interrupted());
    }
    if output.data["code"] == recode_tools::BOOTH_UNAVAILABLE {
        return Err(AgentError::Rolling(format!(
            "the check did not run, because it is to run in the sandbox: {}",
            output.text()
        )));
    }
    let exit_code = output.data["exit_code"].as_i64();
    let exit_code = exit_code.and_then(|code| i32::try_from(code).ok());
    Ok(CheckRun {
        passed: !output.is_error && exit_code == Some(0),
        exit_code,
        timed_out: output.data["timed_out"] == true,
        output: output.text(),
        seconds: started.elapsed().as_secs(),
    })
}

pub(crate) fn interrupted() -> AgentError {
    AgentError::Stop("the turn was interrupted; review any changes before continuing".into())
}

/// Ends when the person cancels; without a token, never.
pub(crate) async fn cancelled(cancel: Option<&CancellationToken>) {
    match cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
    }
}

/// Runs the check in `root` with `sh -c`, its output and errors in one stream. On timeout or
/// cancel it is stopped with what it started.
pub(crate) async fn as_the_person(
    root: &Path,
    command: &str,
    timeout: Duration,
    env_allow: &recode_tools::EnvAllow,
    cancel: Option<&CancellationToken>,
) -> Result<CheckRun, AgentError> {
    let started = Instant::now();
    let held = recode_tools::HeldFolder::open(root);
    let held = held.map_err(|why| AgentError::Rolling(format!("cannot start the check: {why}")))?;
    // What the agent's own commands get, so that a check passes here where it passes there.
    let mut environment = recode_tools::command_environment();
    env_allow.add_to(&mut environment);
    // The full path matters: with a changed environment and a bare name, Rust starts the child with
    // fork, to look the name up in the child, and that copies the page tables of this process.
    let mut cmd = tokio::process::Command::new("/bin/sh");
    // `exec 2>&1` first, so errors land in order with the output.
    cmd.arg("-c")
        .arg(format!("exec 2>&1\n{command}"))
        .current_dir(&held)
        .env_clear()
        .envs(environment);
    let run = |passed, exit_code, timed_out, output| CheckRun {
        passed,
        exit_code,
        timed_out,
        output,
        seconds: started.elapsed().as_secs(),
    };
    let check = async {
        let check = Program::listened_to(&mut cmd)?.with_what_it_starts();
        check.output_unless(cancelled(cancel), &[], timeout).await
    };
    match check.await {
        Ok(Some(ended)) => {
            let said = String::from_utf8_lossy(&ended.stdout);
            let said = env_allow.secrets().hide(&said);
            Ok(run(
                ended.status.success(),
                ended.status.code(),
                false,
                said,
            ))
        }
        Ok(None) => Err(interrupted()),
        Err(RunError::Timeout { .. }) => Ok(run(
            false,
            None,
            true,
            "(the check was stopped for taking too long; its output was not kept)".to_string(),
        )),
        Err(RunError::Spawn { reason, .. }) => Err(AgentError::Rolling(format!(
            "cannot start the check: {reason}"
        ))),
        Err(RunError::Io { reason, .. }) => Err(AgentError::Rolling(format!(
            "the check could not be waited for: {reason}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    /// Whether `pid` is still running, waiting up to two seconds for it to go.
    fn still_running(pid: &str) -> bool {
        for _ in 0..40 {
            let alive = std::process::Command::new("/bin/kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    #[tokio::test]
    async fn a_check_that_leaves_something_running_has_not_ended() {
        let folder = tempfile::tempdir().unwrap();
        let line = "sleep 30 & echo $! > left; exit 0";
        let limit = Duration::from_millis(500);
        let allow = recode_tools::EnvAllow::default();
        let run = as_the_person(folder.path(), line, limit, &allow, None).await;
        let run = run.unwrap();
        assert!(run.timed_out && !run.passed);
        let left = std::fs::read_to_string(folder.path().join("left")).unwrap();
        assert!(!still_running(left.trim()));
    }

    #[tokio::test]
    async fn a_check_that_takes_too_long_is_stopped_with_its_children() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("child.pid");
        let command = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        let cancel = CancellationToken::new();
        let none = recode_tools::EnvAllow::default();
        let run = as_the_person(
            temp.path(),
            &command,
            Duration::from_millis(500),
            &none,
            Some(&cancel),
        )
        .await
        .unwrap();
        assert!(run.timed_out && !run.passed);
        assert_eq!(run.exit_code, None);
        assert!(run.ending().starts_with("stopped after"));
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(!still_running(pid.trim()), "the check's child kept running");
    }

    /// The commands of another agent can put a link in the place of the folder.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_check_does_not_run_behind_a_link() {
        let temp = tempfile::tempdir().unwrap();
        let (place, other) = (temp.path().join("place"), temp.path().join("other"));
        std::fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, &place).unwrap();
        let none = recode_tools::EnvAllow::default();

        let run = as_the_person(&place, "touch ran", Duration::from_secs(20), &none, None).await;

        let refused = run.map(|run| run.output).unwrap_err().to_string();
        assert!(refused.contains("is not where it was"), "{refused}");
        assert!(!other.join("ran").exists());
    }

    #[tokio::test]
    async fn a_cancelled_check_stops_the_turn() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let none = recode_tools::EnvAllow::default();
        let result = as_the_person(
            temp.path(),
            "sleep 30",
            Duration::from_secs(60),
            &none,
            Some(&cancel),
        )
        .await;
        assert!(matches!(result, Err(AgentError::Stop(_))));
    }

    /// The check gets the variables that the agent's commands get. Cargo sets this one for tests.
    #[tokio::test]
    async fn the_check_gets_the_variables_a_person_named() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let command = "test -n \"$CARGO_PKG_NAME\"";
        for (names, passes) in [(vec![], false), (vec!["CARGO_PKG_NAME".to_string()], true)] {
            let allowed = recode_tools::EnvAllow::new(&names).unwrap();
            let limit = Duration::from_secs(20);
            let run = as_the_person(temp.path(), command, limit, &allowed, Some(&cancel)).await;
            assert_eq!(run.unwrap().passed, passes, "{names:?}");
        }
        // What it holds is not in the output that the model gets.
        let name = "CARGO_PKG_DESCRIPTION";
        let allowed = recode_tools::EnvAllow::new(&[name.to_string()]).unwrap();
        let limit = Duration::from_secs(20);
        let run = as_the_person(
            temp.path(),
            "echo \"at $CARGO_PKG_DESCRIPTION\"",
            limit,
            &allowed,
            Some(&cancel),
        );
        assert_eq!(run.await.unwrap().output, format!("at [REDACTED:{name}]\n"));
    }

    /// Without a launcher there is no sandbox to be had.
    #[tokio::test]
    async fn a_check_for_the_sandbox_does_not_run_outside_of_it() {
        for booth in [recode_tools::Booth::Off, recode_tools::Booth::Auto] {
            let temp = tempfile::tempdir().unwrap();
            let options = recode_tools::ExecutionOptions {
                booth,
                ..Default::default()
            };
            let limit = Duration::from_secs(20);

            let run = in_sandbox(temp.path(), "touch ran", limit, &options, None).await;

            assert!(!temp.path().join("ran").exists(), "{booth:?}");
            let error = run.map(|run| run.output).unwrap_err().to_string();
            assert!(error.contains("the check did not run"), "{error}");
        }
    }
}
