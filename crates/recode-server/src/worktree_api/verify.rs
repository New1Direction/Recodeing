//! The check that decides whether an attempt works.

use super::bounded_tail;
use crate::stop_signal::StopSignal;
use recode_tape::preference::{CandidateTrace, detect_repo_verify_command};
use std::path::Path;
use std::time::Duration;

const VERIFY_TIMEOUT: Duration = Duration::from_secs(90);

/// The command that says whether an attempt in `copy` works: the one asked for, or the one the files
/// there call for. If the attempt took that away, it is judged by the one `project` calls for.
///
/// Limits: an attempt can still change what the command does, such as the `test` script in
/// `package.json`. That is in its diff, which a person sees before a merge. The command runs in the
/// attempt's own folder, and what the attempt changed there where Git ignores it, such as an installed
/// dependency, is in no diff.
pub(crate) fn check_for(
    asked: Option<&str>,
    copy: &Path,
    project: &Path,
    changed_files: &[String],
) -> Option<String> {
    asked
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(str::to_string)
        .or_else(|| detect_repo_verify_command(copy, changed_files))
        .or_else(|| detect_repo_verify_command(project, changed_files))
}

/// The attempt that a merge of `chosen` turned down: one whose check failed. Not one that nothing
/// checked, and not the merged one itself.
pub(super) fn rejected_beside<'a>(
    chosen: &CandidateTrace,
    attempts: &'a [CandidateTrace],
) -> Option<&'a CandidateTrace> {
    let failed = |attempt: &&CandidateTrace| attempt.failed_its_check();
    let mut others = attempts.iter().filter(|other| other.diff != chosen.diff);
    others.find(failed)
}

pub(super) async fn run_verify_step(
    dir: &Path,
    explicit_cmd: Option<&str>,
    changed_files: &[String],
    stop: Option<&StopSignal>,
) -> (String, Option<i32>, String, String) {
    let cmd_opt = explicit_cmd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| detect_repo_verify_command(dir, changed_files));
    let Some(cmd_text) = cmd_opt else {
        return (
            "skipped".to_string(),
            None,
            "No verify command specified or auto-detected.".to_string(),
            String::new(),
        );
    };

    sandbox_check(dir, cmd_text, VERIFY_TIMEOUT, stop).await
}

#[cfg(not(test))]
pub(crate) fn launcher() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok()
}

// The Rust test harness has no __jail subcommand. Use the native suite's real launcher.
#[cfg(test)]
pub(crate) fn launcher() -> Option<std::path::PathBuf> {
    static BIN: std::sync::OnceLock<Option<tempfile::TempDir>> = std::sync::OnceLock::new();
    let dir = BIN.get_or_init(|| {
        let dir = tempfile::tempdir().ok()?;
        let root = dir.path().display();
        let status = std::process::Command::new("make")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../native"))
            .args([format!("BUILD={root}"), format!("{root}/test_jail")])
            .status()
            .ok()?;
        status.success().then_some(dir)
    });
    dir.as_ref().map(|d| d.path().join("test_jail"))
}

pub(crate) async fn sandbox_check(
    dir: &Path,
    command: String,
    timeout: Duration,
    stop: Option<&StopSignal>,
) -> (String, Option<i32>, String, String) {
    sandbox_check_with_launcher(dir, command, timeout, stop, launcher()).await
}

/// An embedded dashboard may have a different host binary. Only the executable chosen by
/// the local launcher can handle the jail request. Never look it up in the project or PATH.
pub(crate) async fn sandbox_check_with_launcher(
    dir: &Path,
    command: String,
    timeout: Duration,
    stop: Option<&StopSignal>,
    executable: Option<std::path::PathBuf>,
) -> (String, Option<i32>, String, String) {
    let cancelled = || {
        (
            "failed".into(),
            None,
            "Verification cancelled.".into(),
            command.clone(),
        )
    };
    if stop.is_some_and(StopSignal::is_stopped) {
        return cancelled();
    }
    let folder = dir.to_owned();
    let cancel = recode_core::CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let token = cancel.clone();
    let call = recode_core::ToolCall {
        id: "verify".into(),
        name: "execute_command".into(),
        input: serde_json::json!({"command":command,"timeout_ms":timeout.as_millis()}),
    };
    let mut work = tokio::task::spawn_blocking(move || {
        let prepared = recode_tools::prepare(&call, &folder)?;
        Ok::<_, String>(prepared.run_with(
            &folder,
            &recode_tools::ExecutionOptions {
                booth: recode_tools::Booth::Required,
                network: recode_core::config::BoothNetwork::Deny,
                launcher: executable.filter(|exe| exe.is_absolute()),
                cancel: Some(token),
                skip_shell_change_report: true,
                output_head_bytes: Some(1024),
                output_tail_bytes: Some(7168),
                ..Default::default()
            },
        ))
    });
    let result = if let Some(stop) = stop {
        tokio::select! {
            biased;
            _ = stop.stopped() => {
                cancel.cancel();
                let _ = work.await;
                return cancelled();
            }
            result = &mut work => result,
        }
    } else {
        work.await
    };
    match result {
        Ok(Ok(out)) => {
            let code = out.data["exit_code"]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok());
            if out.data["timed_out"] == true {
                return (
                    "failed".into(),
                    None,
                    format!("Verify timed out after {}s.", timeout.as_secs()),
                    command,
                );
            }
            let passed = code == Some(0) && !out.is_error;
            // A zero exit belongs to the shell. Cleanup can still have stopped its children
            // before they finished, even when they had closed their output streams.
            if passed && out.data["group_closed"] != true {
                return (
                    "failed".into(),
                    None,
                    "Verification failed because the command left work running.".into(),
                    command,
                );
            }
            let status = if passed { "passed" } else { "failed" };
            (
                status.into(),
                code,
                bounded_tail(&out.text(), 8192),
                command,
            )
        }
        Ok(Err(message)) => ("failed".into(), None, message, command),
        Err(_) => (
            "failed".into(),
            None,
            "Verification interrupted.".into(),
            command,
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::candidates::run_isolated_candidate_arm;
    use super::super::{ArmTempWorktree, CandidateArmConfig};
    use super::rejected_beside;
    use crate::run_access::RunAccess;
    use recode_tape::preference::{CandidateTrace, rank_candidates};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Arc;

    /// A repository with these files, committed.
    fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .current_dir(dir.path())
                .stdout(std::process::Stdio::null())
                .status();
            assert!(status.unwrap().success());
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "start"]);
        dir
    }

    /// One attempt by a worker that runs `script` in its copy of the project.
    async fn attempt(project: &Path, script: &str) -> ArmTempWorktree {
        let bin = tempfile::tempdir().unwrap();
        let exe = bin.path().join("worker");
        std::fs::write(&exe, format!("#!/bin/sh\n{script}\necho done\n")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        run_isolated_candidate_arm(CandidateArmConfig {
            project: project.to_path_buf(),
            exe,
            prompt: "do it".into(),
            label: "cand".into(),
            access: RunAccess::unchanged("free", "off"),
            provider: None,
            model: None,
            verify_cmd: None,
            base_commit: "HEAD".into(),
            stop: Arc::default(),
        })
        .await
        .unwrap()
    }

    #[test]
    fn a_merge_turns_down_only_another_attempt_whose_check_failed() {
        let attempt = |diff: &str, verify_ok, verify_skipped| CandidateTrace {
            diff: diff.into(),
            verify_ok,
            verify_skipped,
            ..CandidateTrace::default()
        };
        let unchecked = attempt("a", false, true);
        let failed = attempt("b", false, false);
        let all = [unchecked.clone(), attempt("c", true, false), failed.clone()];
        assert_eq!(rejected_beside(&unchecked, &all), Some(&failed));
        // Merged although its check failed: it is not its own alternative.
        assert_eq!(rejected_beside(&failed, &all), None);
    }

    #[tokio::test]
    async fn an_attempt_that_removes_the_check_does_not_pass_without_it() {
        let project = repository(&[("pyproject.toml", "[project]\n"), ("a.txt", "a\n")]);
        let removed = attempt(project.path(), "rm pyproject.toml").await;
        assert_eq!(
            removed.verify_status, "failed",
            "{}",
            removed.trace.verify_output
        );
        assert!(!removed.trace.verify_ok);
    }

    #[tokio::test]
    async fn an_attempt_nobody_checked_does_not_beat_one_that_passed() {
        let project = repository(&[("a.txt", "a\n")]);
        // One adds a check and a larger change. The other changes one line and has no check.
        let go = "printf 'module x\\n\\ngo 1.21\\n' > go.mod; seq 1 40 > b.txt";
        let checked = attempt(project.path(), go).await;
        let unchecked = attempt(project.path(), "echo b > a.txt").await;
        assert_eq!(unchecked.verify_status, "skipped");
        assert!(!unchecked.trace.verify_ok, "nothing says that it works");
        assert_eq!(checked.verify_cmd_used, "go test ./...");
        // Whether it passes depends on Go being here. Take it that it does.
        let mut passed = checked.trace.clone();
        (passed.verify_ok, passed.verify_exit_code) = (true, Some(0));
        assert_eq!(rank_candidates(&[unchecked.trace, passed]), [1, 0]);
    }
}
