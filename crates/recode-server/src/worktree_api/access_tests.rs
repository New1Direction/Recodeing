//! A worker never gets more than the level allows at the time it starts, however long it waited.

use super::loss_tests::Run;
use super::run::run_attempt;
use super::start::{note_on_card, thread_access};
use crate::run_access::{Access, RunAccess};
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::sleep;

/// The level as the page has it.
type Level = Arc<Mutex<&'static str>>;

/// A thread that was asked for while the level was `asked_with`. Its workers write down their arguments.
async fn run_with(strategy: &str, worker: &str, asked_with: &'static str) -> (Run, Level) {
    let script = format!(r#"echo "$*" >> "$(dirname "$0")/asked"; {worker}"#);
    let mut run = Run::new(strategy, &script).await;
    let level = Arc::new(Mutex::new(asked_with));
    let in_force = Arc::clone(&level);
    run.context.access = Arc::new(RunAccess::new(
        Access::new(asked_with, "off"),
        move || Access::new(*in_force.lock().unwrap(), "off"),
        note_on_card(&run.context.manager, &run.context.id),
    ));
    (run, level)
}

fn gates(run: &Run) -> Vec<String> {
    given(run, "--gate")
}

/// What each worker got for `flag`, in turn.
fn given(run: &Run, flag: &str) -> Vec<String> {
    let asked = fs::read_to_string(run.worker.with_file_name("asked")).unwrap_or_default();
    let words: Vec<&str> = asked.split_whitespace().collect();
    let given = words.windows(2).filter(|pair| pair[0] == flag);
    given.map(|pair| pair[1].to_owned()).collect()
}

#[tokio::test]
async fn a_thread_that_waited_starts_with_the_stricter_level() {
    let (run, level) = run_with("single", "echo work > new.txt", "free").await;
    *level.lock().unwrap() = "ask";

    run_attempt(&run.context, &run.worker).await;

    assert_eq!(gates(&run), ["workspace"]);
    let note = run.thread().access_note.expect("the card says it");
    assert!(
        note.contains("Full access") && note.contains("Ask first"),
        "{note}"
    );
}

#[tokio::test]
async fn a_thread_that_waited_gets_no_more_than_it_was_asked_for_with() {
    let (run, level) = run_with("single", "echo work > new.txt", "workspace").await;
    *level.lock().unwrap() = "free";

    run_attempt(&run.context, &run.worker).await;

    assert_eq!(gates(&run), ["workspace"]);
    assert_eq!(run.thread().access_note, None);
}

#[tokio::test]
async fn a_later_attempt_starts_with_the_level_of_its_own_time() {
    let waits = r#"case "$*" in *strong*) ;; *) while [ ! -e "$(dirname "$0")/go" ]; do sleep 0.05; done;; esac"#;
    let (run, level) = run_with("cascade", waits, "free").await;

    let attempts = run_attempt(&run.context, &run.worker);
    let change = async {
        while gates(&run).is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
        *level.lock().unwrap() = "ask";
        fs::write(run.worker.with_file_name("go"), "").unwrap();
    };
    tokio::join!(attempts, change);

    assert_eq!(gates(&run), ["workspace", "workspace"]);
    assert_eq!(given(&run, "--booth-network"), ["deny", "deny"]);
    assert!(run.thread().access_note.is_some());
}

#[tokio::test]
async fn the_review_of_a_thread_runs_in_its_sandbox() {
    let (mut run, _) = run_with("single", "echo work >> calc.py", "free").await;
    run.context.access = RunAccess::unchanged("free", "required");
    run.context.verify_command = Some("true".into());
    run.context.adversarial_review = true;

    run_attempt(&run.context, &run.worker).await;

    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        assert_eq!(gates(&run), ["workspace"]);
        assert_eq!(given(&run, "--booth"), ["required"]);
        assert_eq!(given(&run, "--booth-network"), ["deny"]);
        return;
    }
    assert_eq!(given(&run, "--gate"), ["workspace", "workspace"]);
    assert_eq!(given(&run, "--booth-network"), ["deny", "deny"]);
    assert_eq!(given(&run, "--booth"), ["required", "required"]);
}

#[tokio::test]
async fn a_thread_may_not_push_when_the_page_says_so() {
    let state = crate::tests::test_state("demo", None);
    state.permission_state.lock().unwrap().no_push = true;

    let access = thread_access(&state, "thr-1").for_a_worker();

    assert!(access.args().contains(&"--no-push"));
}

#[tokio::test]
async fn a_thread_cannot_inherit_full_access_from_the_page() {
    let state = crate::tests::test_state("demo", None);
    let choose = |level: &str| state.permission_state.lock().unwrap().gate_mode = level.to_owned();
    let gate = |access: &RunAccess| access.for_a_worker().args()[1];

    choose("free");
    let access = thread_access(&state, "thr-1");
    assert_eq!(gate(&access), "workspace");
    choose("ask");
    assert_eq!(gate(&access), "workspace");

    let access = thread_access(&state, "thr-2");
    choose("free");
    assert_eq!(gate(&access), "workspace");
}

/// A background worker always requires a sandbox, even when the dashboard began without one.
#[tokio::test]
async fn changing_the_level_keeps_the_sandbox_required() {
    let mut state = Arc::try_unwrap(crate::tests::test_state("demo", None))
        .unwrap_or_else(|_| panic!("unique"));
    state.config.intro.booth = "off".into();
    let state = Arc::new(state);
    let choose = |level: &str| state.permission_state.lock().unwrap().gate_mode = level.to_owned();
    let booth = |access: &RunAccess| access.for_a_worker().args()[3];

    choose("free");
    let access = thread_access(&state, "thr-1");
    assert_eq!(booth(&access), "required");
    for level in ["workspace", "dev", "ask", "full_auto"] {
        choose(level);
        assert_eq!(booth(&access), "required", "one that waited, at {level}");
        assert_eq!(
            booth(&thread_access(&state, "thr-2")),
            "required",
            "{level}"
        );
    }
}
