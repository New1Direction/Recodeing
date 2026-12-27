//! A thread that was stopped does nothing more, wherever it was.

use super::candidates::{run_best_of_n, run_isolated_candidate_arm};
use super::loss_tests::{Place, Run, git, write_program};
use super::run::run_attempt;
use super::verify::run_verify_step;
use super::{CandidateArmConfig, MAX_BATCH_TASKS, MAX_THREADS, WorktreeThread};
use crate::stop_signal::StopSignal;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(20);

#[tokio::test]
async fn a_check_is_not_waited_for_when_the_stop_came_before_it() {
    let folder = tempfile::tempdir().unwrap();
    let stop = StopSignal::default();
    stop.stop();

    let check = run_verify_step(folder.path(), Some("exec sleep 60"), &[], Some(&stop));
    let (status, _, output, _) = timeout(PATIENCE, check).await.expect("it ends at once");

    assert_eq!(
        (status.as_str(), output.as_str()),
        ("failed", "Verification cancelled.")
    );
}

/// The process whose id is in `file`, once it is there.
async fn process_in(file: &Path) -> String {
    loop {
        let id = fs::read_to_string(file).unwrap_or_default();
        if id.ends_with('\n') {
            return id.trim().to_owned();
        }
        sleep(Duration::from_millis(10)).await;
    }
}

fn is_running(process: &str) -> bool {
    let mut kill = std::process::Command::new("kill");
    let asked = kill.args(["-0", process]).output().unwrap();
    asked.status.success()
}

#[tokio::test]
async fn a_check_is_stopped_with_what_it_had_started() {
    let folder = tempfile::tempdir().unwrap();
    let stop = StopSignal::default();
    let line = "sleep 600 & echo $! > server; wait";

    let check = run_verify_step(folder.path(), Some(line), &[], Some(&stop));
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        let (result, code, _, _) = timeout(PATIENCE, check).await.expect("sandbox refused");
        assert_eq!((result.as_str(), code), ("failed", None));
        assert!(!folder.path().join("server").exists());
        return;
    }
    let server = async {
        let server = process_in(&folder.path().join("server")).await;
        stop.stop();
        server
    };
    let both = async { tokio::join!(check, server) };
    let ((_, _, output, _), server) = timeout(PATIENCE, both).await.expect("it ends");

    assert_eq!(output, "Verification cancelled.");
    assert!(!is_running(&server), "it went on");
}

#[tokio::test]
async fn an_agent_that_is_stopped_can_put_its_things_in_order() {
    let script = r#"here=$(dirname "$0"); sleep 600 & echo $! > "$here/helper"
trap 'sleep 0.2; echo x > "$here/in-order"; exit 1' TERM; while :; do sleep 0.02; done"#;
    let run = Run::new("single", script).await;
    let beside = |name: &str| run.worker.with_file_name(name);

    let attempt = run_attempt(&run.context, &run.worker);
    let helper = async {
        let helper = process_in(&beside("helper")).await;
        run.context.stop.stop();
        helper
    };
    let both = async { tokio::join!(attempt, helper) };
    let ((), helper) = timeout(PATIENCE, both).await.expect("it ends");

    assert_eq!(run.thread().status, "cancelled");
    assert!(beside("in-order").exists(), "it was given no time");
    assert!(!is_running(&helper), "what it had started went on");
}

/// A list with as many threads as it holds. All of them run or wait, except for those in `ended`.
async fn full_list(ended: &[&str]) -> Run {
    let run = Run::new("single", "").await;
    let manager = &run.context.manager;
    for number in 2..=MAX_THREADS {
        let id = format!("thr-{number}");
        let status = if ended.contains(&id.as_str()) {
            "done"
        } else {
            "running"
        };
        let thread = WorktreeThread {
            id,
            status: status.into(),
            ..run.thread()
        };
        manager.list(thread, Arc::default()).unwrap();
    }
    run
}

fn listed(run: &Run) -> Vec<String> {
    let threads = run.context.manager.snapshot();
    threads.into_iter().map(|thread| thread.id).collect()
}

#[tokio::test]
async fn a_thread_that_still_runs_or_waits_stays_on_the_list() {
    let run = full_list(&["thr-7", "thr-3"]).await;
    let new = |id: &str| WorktreeThread {
        id: id.into(),
        ..run.thread()
    };
    let manager = &run.context.manager;

    for id in ["thr-new", "thr-newer"] {
        manager.list(new(id), Arc::default()).unwrap();
    }

    let ids = listed(&run);
    assert_eq!(ids[..2], ["thr-newer", "thr-new"]);
    assert_eq!(ids.last().unwrap(), "thr-1", "the oldest one still runs");
    assert!(!ids.contains(&"thr-3".into()) && !ids.contains(&"thr-7".into()));
    let stops = manager.controls.lock().unwrap();
    assert!(stops.contains_key("thr-1") && !stops.contains_key("thr-3"));
    drop(stops);

    let refused = manager.list(new("thr-too-many"), Arc::default());
    assert!(refused.unwrap_err().contains("already running or waiting"));
    assert_eq!(listed(&run), ids);
}

#[tokio::test]
async fn no_worktree_is_made_for_a_thread_that_there_is_no_room_for() {
    let place = Place::new().await;
    let all = u32::try_from(place.runs.available_permits()).unwrap();
    let _others = place.runs.acquire_many(all).await.unwrap();
    let mut first = String::new();
    for _ in 0..MAX_THREADS / MAX_BATCH_TASKS {
        let tasks =
            json!({ "tasks": vec!["Change a file"; MAX_BATCH_TASKS], "isolated_worktree": false });
        let (_, made) = place.post("/batch", tasks).await;
        assert_eq!(made["count"], MAX_BATCH_TASKS);
        if first.is_empty() {
            first = made["threads"][0]["id"].as_str().unwrap().to_owned();
        }
    }

    let (status, answer) = place.post("", json!({ "prompt": "One more" })).await;

    assert_eq!(status, 400, "{answer}");
    let error = answer["error"].as_str().unwrap();
    assert!(error.contains("already running or waiting"), "{error}");
    assert!(!place.project.join(".recode/worktrees").exists());
    let (status, _) = place.post(&format!("/{first}/cancel"), json!({})).await;
    assert_eq!(status, 200, "the first one can still be stopped");
}

/// How many workers were started: each adds a line to the file `started` beside its program.
fn started(run: &Run) -> usize {
    let file = run.worker.with_file_name("started");
    fs::read_to_string(file).unwrap_or_default().lines().count()
}

/// Stops the thread of `run` as soon as `is_time`.
async fn stop_when(run: &Run, is_time: impl Fn() -> bool) {
    while !is_time() {
        sleep(Duration::from_millis(10)).await;
    }
    run.context.stop.stop();
}

const SAYS_IT_STARTED: &str = r#"echo x >> "$(dirname "$0")/started""#;

#[tokio::test]
async fn a_thread_that_was_stopped_while_it_waited_does_not_run() {
    let place = Place::new().await;
    let all = u32::try_from(place.runs.available_permits()).unwrap();
    let others = place.runs.acquire_many(all).await.unwrap();
    let (_, created) = place.post("", json!({ "prompt": "Change a file" })).await;
    let id = created["thread"]["id"].as_str().unwrap();
    let before = place.thread(id).await["output_tail"].clone();
    place.post(&format!("/{id}/cancel"), json!({})).await;

    drop(others);
    // The thread was first in the queue, so it has ended when all permits are free again.
    let _all = timeout(PATIENCE, place.runs.acquire_many(all))
        .await
        .unwrap();

    let thread = place.thread(id).await;
    assert_eq!(thread["status"], "cancelled");
    assert_eq!(
        thread["output_tail"], before,
        "nothing looked at the project"
    );
}

#[tokio::test]
async fn an_attempt_that_waited_for_the_others_does_not_start_after_the_stop() {
    let script = format!("{SAYS_IT_STARTED}; exec sleep 600");
    let run = Run::new("best_of_n", &script).await;
    // Three attempts run at the same time. This is what the fourth finds when its turn comes.
    run.context.stop.stop();

    let attempt = run_isolated_candidate_arm(CandidateArmConfig {
        project: run.context.project_root.clone(),
        exe: run.worker.clone(),
        prompt: "Change a file".into(),
        label: "cand-4".into(),
        access: Arc::clone(&run.context.access),
        provider: None,
        model: None,
        verify_cmd: None,
        base_commit: run.base.clone(),
        stop: Arc::clone(&run.context.stop),
    });
    let attempt = timeout(PATIENCE, attempt).await.expect("it ends at once");

    assert!(!attempt.unwrap().worker_ok);
    assert_eq!(started(&run), 0);
}

#[tokio::test]
async fn a_stop_ends_every_attempt_and_the_thread() {
    let script = format!("{SAYS_IT_STARTED}; exec sleep 600");
    let run = Run::new("best_of_n", &script).await;

    let attempts = run_best_of_n(&run.context, &run.worker, &run.base);
    let stop = stop_when(&run, || started(&run) > 0);
    let ended = timeout(PATIENCE, async { tokio::join!(attempts, stop) }).await;

    assert!(ended.expect("no attempt goes on").0);
    assert_eq!(run.thread().status, "cancelled");
}

/// Four attempts, of which only the one with the fast model comes to an end: it leaves `new.txt`.
async fn one_of_four() -> Run {
    let script = format!(
        r#"case "$*" in *fast*) echo work > new.txt; {SAYS_IT_STARTED};; *) echo half > half.txt; {SAYS_IT_STARTED}; exec sleep 600;; esac"#
    );
    let mut run = Run::new("best_of_n", &script).await;
    run.context.candidates = 4;
    run
}

/// Three attempts run at the same time, so the fourth one starts only after the fast one has ended with its check.
fn has_first_ended(run: &Run) -> bool {
    started(run) == 4
}

async fn stop_after_the_first(run: &Run) {
    let attempts = run_best_of_n(&run.context, &run.worker, &run.base);
    let stop = stop_when(run, || has_first_ended(run));
    let ended = timeout(PATIENCE, async { tokio::join!(attempts, stop) }).await;
    assert!(ended.expect("no attempt goes on").0);
    assert_eq!(run.thread().status, "cancelled");
}

fn branches_of_attempts(run: &Run) -> Vec<String> {
    let format = "--format=%(refname:short)";
    let list = git(&run.project, &["branch", "--list", "recode/cand-*", format]);
    list.lines().map(str::to_owned).collect()
}

#[tokio::test]
async fn an_attempt_that_had_passed_its_check_is_kept_on_its_branch() {
    let run = one_of_four().await;

    stop_after_the_first(&run).await;

    let [branch]: [String; 1] = branches_of_attempts(&run).try_into().expect("one is kept");
    let work = git(&run.project, &["show", &format!("{branch}:new.txt")]);
    assert_eq!(work, "work");
    assert!(run.attempts().is_empty(), "the folders are gone");
    let thread = run.thread();
    let error = thread.error.unwrap_or_default();
    assert!(error.contains(&format!("`{branch}`")), "{error}");
    assert!(thread.output_tail.starts_with(&error), "the card shows it");
}

#[tokio::test]
async fn a_checked_attempt_that_cannot_be_committed_keeps_its_folder() {
    let run = one_of_four().await;
    let hook = run.project.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    write_program(&hook, "echo refused by the hook >&2; exit 1");

    stop_after_the_first(&run).await;

    let [folder]: [PathBuf; 1] = run.attempts().try_into().expect("one is kept");
    assert_eq!(
        fs::read_to_string(folder.join("new.txt")).unwrap(),
        "work\n"
    );
    let error = run.thread().error.unwrap_or_default();
    assert!(error.contains(&folder.display().to_string()), "{error}");
    assert!(error.contains("refused by the hook"), "{error}");
}

#[tokio::test]
async fn nothing_is_kept_of_a_thread_that_was_deleted() {
    let run = one_of_four().await;
    let manager = Arc::clone(&run.context.manager);

    let attempts = run_best_of_n(&run.context, &run.worker, &run.base);
    let delete = async {
        while !has_first_ended(&run) {
            sleep(Duration::from_millis(10)).await;
        }
        manager.threads.lock().unwrap().clear();
        run.context.stop.stop();
    };
    let ended = timeout(PATIENCE, async { tokio::join!(attempts, delete) }).await;

    assert!(ended.is_ok());
    assert!(branches_of_attempts(&run).is_empty() && run.attempts().is_empty());
}

#[tokio::test]
async fn a_stop_during_the_check_starts_no_stronger_attempt() {
    let mut run = Run::new("cascade", SAYS_IT_STARTED).await;
    let checking = run.worker.with_file_name("checking");
    let check = |file: &Path| format!(": > '{}'; exec sleep 600", file.display());
    run.context.verify_command = Some(check(&checking));

    let attempt = run_attempt(&run.context, &run.worker);
    let stop = stop_when(&run, || checking.exists());
    let ended = timeout(PATIENCE, async { tokio::join!(attempt, stop) }).await;

    assert!(ended.is_ok());
    assert_eq!(started(&run), 1);
    let thread = run.thread();
    assert_eq!(thread.status, "cancelled");
    assert_eq!(thread.error.as_deref(), Some("Stopped by user"));
}
