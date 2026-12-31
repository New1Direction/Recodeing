//! Running an automation: its command, what that says, and the note that it ran.
//!
//! # Limits
//! A command has [`RUN_TIMEOUT`]. One that is not over when Recodeing ends is stopped, and its run is not noted.

use super::{
    Automation, AutomationRun, automations_file, bounded_redacted, job_command, now_ms, random_id,
    runs_file,
};
use crate::Shared;
use recode_ext::state_file::StateFileError;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::task::{JoinError, JoinHandle};

/// Long enough for the tests of a project.
const RUN_TIMEOUT: Duration = Duration::from_secs(600);
/// How long "Run now" waits for the end. After that the run goes on without anybody waiting for it.
pub(super) const RUN_PATIENCE: Duration = Duration::from_secs(20);
const MAX_OUTPUT_BYTES: usize = 16 * 1024;
const MAX_RUNS: usize = 25;

/// The automations that run now, by their id.
#[derive(Default)]
pub(crate) struct Running(Mutex<HashSet<String>>);

impl Running {
    fn held(&self) -> MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn ids(&self) -> Vec<String> {
        self.held().iter().cloned().collect()
    }

    /// `id` counts as running until the turn is dropped. None when it runs already.
    pub(super) fn begin(self: &Arc<Self>, id: &str) -> Option<Turn> {
        self.held().insert(id.to_owned()).then(|| Turn {
            id: id.to_owned(),
            running: Arc::clone(self),
        })
    }
}

pub(super) struct Turn {
    id: String,
    running: Arc<Running>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.running.held().remove(&self.id);
    }
}

/// A run that is over, and whether it could be noted.
type Ended = (AutomationRun, Result<(), StateFileError>);

/// Runs `job` and notes it, whether or not somebody waits. None when it runs already.
pub(crate) fn start_run(
    state: &Arc<Shared>,
    project: &Path,
    job: Automation,
) -> Option<JoinHandle<Ended>> {
    let turn = state.automation_manager.running.begin(&job.id)?;
    let (state, project) = (Arc::clone(state), project.to_owned());
    Some(tokio::spawn(async move {
        let _turn = turn;
        let run = execute(&project, &job, &state.config.executable).await;
        let noted = record(&state, &project, &run);
        state.automation_manager.trouble.note("automations", &noted);
        (run, noted)
    }))
}

/// None when the run takes longer than `patience`. It goes on then.
pub(crate) async fn ended_within(
    run: JoinHandle<Ended>,
    patience: Duration,
) -> Option<Result<Ended, JoinError>> {
    tokio::time::timeout(patience, run).await.ok()
}

/// What came of an automation: how it ended, that in a sentence, and what it said.
struct Ran {
    is_ok: bool,
    summary: String,
    output: String,
}

async fn run_line(line: &str, project: &Path, limit: Duration, launcher: &Path) -> Ran {
    let (verdict, code, text, _) = crate::worktree_api::verify::sandbox_check_with_launcher(
        project,
        line.to_owned(),
        limit,
        None,
        Some(launcher.to_owned()),
    )
    .await;
    let is_ok = verdict == "passed";
    let summary = match (is_ok, code) {
        (true, _) => "Sandboxed command passed.".to_string(),
        (false, Some(c)) => format!("Sandboxed command exited with status {c}."),
        (false, None) => "No exit status from sandboxed command.".to_string(),
    };
    Ran {
        is_ok,
        summary,
        output: bounded_redacted(&text, MAX_OUTPUT_BYTES),
    }
}

pub(super) async fn execute(project: &Path, job: &Automation, launcher: &Path) -> AutomationRun {
    let started = now_ms();
    let ran = match job_command(job) {
        Some(line) => run_line(line, project, RUN_TIMEOUT, launcher).await,
        None => Ran {
            is_ok: false,
            summary: "It has no command, so nothing ran.".to_owned(),
            output: String::new(),
        },
    };
    AutomationRun {
        id: random_id("run"),
        automation_id: job.id.clone(),
        automation_name: job.name.clone(),
        started_at_ms: started,
        finished_at_ms: now_ms(),
        status: if ran.is_ok { "ok" } else { "failed" }.to_string(),
        summary: bounded_redacted(&ran.summary, 512),
        output: ran.output,
        unread: true,
    }
}

/// Notes on the job how its run ended, and puts the run in the inbox.
pub(super) fn record(
    state: &Shared,
    project: &Path,
    run: &AutomationRun,
) -> Result<(), StateFileError> {
    automations_file(state, project).update(|jobs: &mut Vec<Automation>| {
        if let Some(job) = jobs.iter_mut().find(|job| job.id == run.automation_id) {
            job.last_run_at_ms = run.finished_at_ms;
            job.last_status.clone_from(&run.status);
        }
        Ok::<(), StateFileError>(())
    })?;
    runs_file(state, project).update(|runs: &mut Vec<AutomationRun>| {
        runs.insert(0, run.clone());
        runs.truncate(MAX_RUNS);
        Ok(())
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_relative_launcher_cannot_run_a_command() {
        let folder = tempfile::tempdir().unwrap();
        let ran = run_line(
            "touch unexpected",
            folder.path(),
            RUN_TIMEOUT,
            Path::new("recode"),
        )
        .await;
        assert!(!ran.is_ok);
        assert!(!folder.path().join("unexpected").exists());
    }

    #[tokio::test]
    async fn a_line_that_leaves_something_running_has_failed_and_all_of_it_is_stopped() {
        let launcher = crate::worktree_api::verify::launcher().expect("build the native launcher");
        let folder = tempfile::tempdir().unwrap();
        let limit = Duration::from_secs(1);
        let ran = run_line(
            "(sleep 3; touch late) & exit 0",
            folder.path(),
            limit,
            &launcher,
        )
        .await;
        assert!(!ran.is_ok);
        if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
            assert!(!folder.path().join("late").exists());
            return;
        }
        assert!(ran.output.contains("left work running"), "{}", ran.output);
        let slow = run_line("sleep 10", folder.path(), limit, &launcher).await;
        assert!(!slow.is_ok);
        assert_eq!(slow.output, "Verify timed out after 1s.");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!folder.path().join("late").exists());

        let ran = run_line(
            "echo a; echo b >&2; exit 4",
            folder.path(),
            RUN_TIMEOUT,
            &launcher,
        )
        .await;
        assert!(!ran.is_ok);
        let lines: Vec<_> = ran.output.lines().collect();
        assert!(
            lines.contains(&"a") && lines.contains(&"b"),
            "{}",
            ran.output
        );
        assert!(
            ran.summary.ends_with("exited with status 4."),
            "{}",
            ran.summary
        );
    }
}
