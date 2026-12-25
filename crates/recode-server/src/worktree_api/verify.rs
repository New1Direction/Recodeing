//! The check that decides whether an attempt works.

use super::bounded_tail;
use recode_tape::preference::{CandidateTrace, detect_repo_verify_command};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::Notify;

const VERIFY_TIMEOUT: Duration = Duration::from_secs(90);

/// The command that says whether an attempt in `copy` works: the one asked for, or the one the files
/// there call for. If the attempt took that away, it is judged by the one `project` calls for.
///
/// Limits: an attempt can still change what the command does, such as the `test` script in
/// `package.json`. That is in its diff, which a person sees before a merge.
pub(super) fn check_for(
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
    cancel_notify: Option<&Notify>,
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

    let mut cmd = Command::new("sh");
    cmd.args(["-lc", &cmd_text])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(child) = cmd.spawn() else {
        return (
            "failed".to_string(),
            None,
            format!("Failed to launch verify command `{cmd_text}`."),
            cmd_text,
        );
    };

    let res = if let Some(notify) = cancel_notify {
        tokio::select! {
            r = tokio::time::timeout(VERIFY_TIMEOUT, child.wait_with_output()) => Some(r),
            _ = notify.notified() => None,
        }
    } else {
        Some(tokio::time::timeout(VERIFY_TIMEOUT, child.wait_with_output()).await)
    };

    match res {
        None => (
            "failed".to_string(),
            None,
            "Verification cancelled.".to_string(),
            cmd_text,
        ),
        Some(Ok(Ok(out))) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
                (false, false) => format!("{}\n{}", stdout.trim(), stderr.trim()),
                (false, true) => stdout.trim().to_string(),
                (true, false) => stderr.trim().to_string(),
                (true, true) => "Command exited with no output.".to_string(),
            };
            let clean = bounded_tail(&combined, 8 * 1024);
            let status = if out.status.success() {
                "passed"
            } else {
                "failed"
            };
            (status.to_string(), out.status.code(), clean, cmd_text)
        }
        Some(Ok(Err(err))) => (
            "failed".to_string(),
            None,
            format!("Verify process error: {err}"),
            cmd_text,
        ),
        Some(Err(_)) => (
            "failed".to_string(),
            None,
            format!("Verify timed out after {}s.", VERIFY_TIMEOUT.as_secs()),
            cmd_text,
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::{ArmTempWorktree, CandidateArmConfig, run_isolated_candidate_arm};
    use super::rejected_beside;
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
            gate_mode: "free".into(),
            booth: "off".into(),
            provider: None,
            model: None,
            verify_cmd: None,
            base_commit: "HEAD".into(),
            cancel_notify: Arc::default(),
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
