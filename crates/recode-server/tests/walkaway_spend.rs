//! What a Walk Away run says it spent, and that nothing goes on spending once it has ended.
//!
//! The agent is a stand-in, see `walkaway_bench`.
#![cfg(unix)]

mod walkaway_bench;

use recode_core::walkaway::{RunCheckpoint, WalkAwayRunState};
use recode_server::walkaway::{WalkAwayManager, WalkAwayRunView};
use recode_store::{Store, StoredWalkAwayRun};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use walkaway_bench::{
    AGAIN, Bench, DOLLAR, LIMIT, WORK_ON, again, at_its_limit_once, home, meter, result,
};

#[tokio::test]
async fn a_run_stopped_before_it_said_its_cost_has_an_unknown_cost() {
    let Some(home) = home("a_run_stopped_before_it_said_its_cost_has_an_unknown_cost") else {
        return;
    };
    let bench = Bench::open(&home);
    let id = bench.start("claude", WORK_ON, 5 * DOLLAR).await;
    bench.when(&id, |run| run.transcript_lines > 2).await;
    let saved = bench.discard(&id).await;
    assert_eq!(
        (saved.state, saved.spent_micro_usd),
        (WalkAwayRunState::Cancelled, None)
    );
}

#[tokio::test]
async fn a_stopped_run_keeps_the_cost_it_said_once() {
    let Some(home) = home("a_stopped_run_keeps_the_cost_it_said_once") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = format!("{}; {WORK_ON}", result("1.00"));
    let id = bench.start("claude", &script, 5 * DOLLAR).await;
    bench.when(&id, |run| run.transcript_lines > 2).await;
    let saved = bench.discard(&id).await;
    assert_eq!(saved.spent_micro_usd, Some(DOLLAR));
}

/// The last total was a running one, so what the request after it cost was never said.
#[tokio::test]
async fn a_run_stopped_after_a_running_total_has_an_unknown_cost() {
    let Some(home) = home("a_run_stopped_after_a_running_total_has_an_unknown_cost") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = format!("{}; {WORK_ON}", meter("0.10"));
    let id = bench.start("claude", &script, 5 * DOLLAR).await;
    let run = bench.when(&id, |run| run.transcript_lines > 2).await;
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR / 10), "while it runs");
    let saved = bench.discard(&id).await;
    assert_eq!(saved.spent_micro_usd, None);
}

#[tokio::test]
async fn a_program_that_could_not_start_cost_nothing() {
    let Some(home) = home("a_program_that_could_not_start_cost_nothing") else {
        return;
    };
    let bench = Bench::open(&home);
    let id = bench.start("opencode", "true", 5 * DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::Failed);
    assert_eq!(run.fuse.spent_micro_usd, Some(0));
}

#[tokio::test]
async fn a_run_that_ends_without_saying_its_cost_has_an_unknown_cost() {
    let Some(home) = home("a_run_that_ends_without_saying_its_cost_has_an_unknown_cost") else {
        return;
    };
    let bench = Bench::open(&home);
    for (script, state) in [
        (WORDS, WalkAwayRunState::Completed),
        ("exit 3", WalkAwayRunState::Failed),
    ] {
        let id = bench.start("claude", script, 5 * DOLLAR).await;
        let run = bench.ended(&id).await;
        assert_eq!((run.state, run.fuse.spent_micro_usd), (state, None));
    }
}
const WORDS: &str = r#"echo '{"type":"assistant","text":"what it cost"}'"#;

/// Every number `claude` and `recode` print is the cost so far, so the last one is the whole of it.
#[tokio::test]
async fn a_cost_is_counted_once_however_often_it_is_said() {
    let Some(home) = home("a_cost_is_counted_once_however_often_it_is_said") else {
        return;
    };
    let bench = Bench::open(&home);
    let mut wrong = Vec::new();
    for (lines, expected) in [
        (vec![result("1.00")], Some(DOLLAR)),
        (vec![result("1.00"), "exit 3".into()], Some(DOLLAR)),
        (vec![result("1.00"), result("1.00")], Some(DOLLAR)),
        (
            vec![meter("0.10"), meter("0.25"), result("0.25")],
            Some(DOLLAR / 4),
        ),
        (vec![meter("0.40"), meter("0.60")], Some(DOLLAR * 6 / 10)),
        // It knew a total, and then no longer.
        (vec![meter("0.10"), result("null")], None),
        (vec![meter("0.10"), "exit 3".into()], None),
    ] {
        let id = bench.start("claude", &lines.join("; "), 5 * DOLLAR).await;
        let run = bench.ended(&id).await;
        if run.fuse.spent_micro_usd != expected {
            let got = run.fuse.spent_micro_usd;
            wrong.push(format!("{lines:?}: {got:?}, not {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test]
async fn the_cap_is_held_against_the_total_and_not_a_sum_of_totals() {
    let Some(home) = home("the_cap_is_held_against_the_total_and_not_a_sum_of_totals") else {
        return;
    };
    let bench = Bench::open(&home);
    let under = [meter("0.40"), meter("0.70"), result("0.70")].join("; ");
    let id = bench.start("claude", &under, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::Completed);
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR * 7 / 10));

    let over = format!("{}; {}; {WORK_ON}", meter("0.70"), result("1.20"));
    let id = bench.start("claude", &over, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::FuseBlown);
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR * 12 / 10));
    let saved = serde_json::to_value(run.checkpoint.unwrap()).unwrap();
    assert_eq!(saved["spent_micro_usd"], DOLLAR * 12 / 10);
}

/// Its last word on the cost comes when it is done. To stop it then, or to have it go on, would lose or repeat
/// what is already paid for.
#[tokio::test]
async fn an_agent_that_ends_its_work_over_the_cap_is_done() {
    let Some(home) = home("an_agent_that_ends_its_work_over_the_cap_is_done") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = format!("{}; sleep 0.5; echo done > made.txt", result("1.20"));
    let id = bench.start("claude", &script, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::Completed);
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR * 12 / 10));
    assert!(Path::new(&run.worktree_path).join("made.txt").exists());
}

#[tokio::test]
async fn an_agent_that_ends_its_work_in_the_last_cent_is_done() {
    let Some(home) = home("an_agent_that_ends_its_work_in_the_last_cent_is_done") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = format!("{}; sleep 0.5; {}", meter("0.995"), result("0.995"));
    let id = bench.start("claude", &script, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::Completed);
    assert_eq!(run.fuse.spent_micro_usd, Some(995_000));
}

/// Some agents call it a good end when they stop at their limit. The work is not done then.
#[tokio::test]
async fn an_agent_that_says_it_stopped_at_its_limit_is_believed() {
    let Some(home) = home("an_agent_that_says_it_stopped_at_its_limit_is_believed") else {
        return;
    };
    let bench = Bench::open(&home);
    let script =
        r#"echo '{"type":"result","subtype":"error_max_budget_usd","total_cost_usd":0.90}'"#;
    let id = bench.start("claude", script, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::FuseBlown);
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR * 9 / 10));
}

/// It was below the cap still, as it stops before the request that could pass it.
#[tokio::test]
async fn an_agent_that_stopped_at_the_limit_it_was_given_can_go_on() {
    let Some(home) = home("an_agent_that_stopped_at_the_limit_it_was_given_can_go_on") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = at_its_limit_once(&home, "0.90");
    let id = bench.start("claude", &script, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::FuseBlown);
    assert_eq!(run.fuse.trip_reason.as_deref(), Some("spend_limit"));
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR * 9 / 10));

    let went_on = bench.manager.bump_cap_and_resume(&id, 2 * DOLLAR, None);
    went_on.await.unwrap();
    let done = |run: &WalkAwayRunView| run.state == WalkAwayRunState::Completed;
    let run = bench.when(&id, done).await;
    assert_eq!(run.fuse.spent_micro_usd, Some(DOLLAR * 18 / 10));
}

/// A process that the agent started, which leaves a mark in the home folder as long as it lives. It
/// ends when the folder is gone.
fn helper(home: &Path) -> String {
    let marks = home.join("marks").display().to_string();
    format!("while echo x >> '{marks}'; do sleep 0.05; done &")
}

fn marks(home: &Path) -> u64 {
    std::fs::metadata(home.join("marks")).map_or(0, |file| file.len())
}

fn wait_for_marks(home: &Path) {
    let deadline = Instant::now() + LIMIT;
    while marks(home) == 0 {
        assert!(Instant::now() < deadline, "the agent never started");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether what the agent started has stopped, or does within a few seconds.
fn stops(home: &Path) -> bool {
    (0..10).any(|_| {
        let before = marks(home);
        std::thread::sleep(Duration::from_millis(400));
        marks(home) == before
    })
}

/// The same in a session of its own, which is how `recode` starts every command.
fn helper_in_its_own_session(home: &Path) -> String {
    let marks = home.join("marks").display().to_string();
    let marking = format!("while echo x >> \"{marks}\"; do sleep 0.05; done");
    format!("perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh -c '{marking}' &")
}

/// Stop runs whose agent has started `helper`, which must end with them.
async fn stop_runs_with(home: &Path, helper: &str) {
    let bench = Bench::open(home);
    // The cap ends the first. The second says nothing at all, and is discarded.
    let marked = home.join("marks").display().to_string();
    let over = format!(
        "{helper} until [ -s '{marked}' ]; do sleep 0.05; done; {}; wait",
        result("2.00")
    );
    let id = bench.start("claude", &over, DOLLAR).await;
    assert_eq!(bench.ended(&id).await.state, WalkAwayRunState::FuseBlown);
    assert!(stops(home), "it outlived the cap");
    std::fs::remove_file(home.join("marks")).unwrap();

    let silent = format!("{helper} wait");
    let id = bench.start("claude", &silent, DOLLAR).await;
    wait_for_marks(home);
    assert_eq!(bench.discard(&id).await.spent_micro_usd, None);
    assert!(stops(home), "it outlived a run that was discarded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_is_stopped_takes_what_its_agent_started_with_it() {
    let Some(home) = home("a_run_that_is_stopped_takes_what_its_agent_started_with_it") else {
        return;
    };
    stop_runs_with(&home, &helper(&home)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_in_a_session_of_its_own_ends_with_the_run() {
    let Some(home) = home("a_command_in_a_session_of_its_own_ends_with_the_run") else {
        return;
    };
    stop_runs_with(&home, &helper_in_its_own_session(&home)).await;
}

/// An agent may save its work and say what it cost before it goes.
#[tokio::test]
async fn an_agent_is_asked_to_stop_and_what_it_says_then_counts() {
    let Some(home) = home("an_agent_is_asked_to_stop_and_what_it_says_then_counts") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = format!(
        "bye() {{ {}; exit 0; }}; trap bye TERM; echo at work; while :; do sleep 0.05; done",
        result("1.00")
    );
    let id = bench.start("claude", &script, 5 * DOLLAR).await;
    bench.when(&id, |run| run.transcript_lines > 0).await;
    let saved = bench.discard(&id).await;
    assert_eq!(saved.spent_micro_usd, Some(DOLLAR));
}

/// This one does not stop when it is asked, and makes its folder again whenever it is gone.
#[tokio::test]
async fn a_folder_is_removed_only_after_its_agent_has_ended() {
    let Some(home) = home("a_folder_is_removed_only_after_its_agent_has_ended") else {
        return;
    };
    let bench = Bench::open(&home);
    let script = "trap '' TERM; here=$PWD; echo at work; \
        while :; do mkdir -p \"$here\"; echo x > \"$here/back.txt\"; sleep 0.02; done";
    let id = bench.start("claude", script, 5 * DOLLAR).await;
    let run = bench.when(&id, |run| run.transcript_lines > 0).await;
    let folder = PathBuf::from(run.worktree_path);
    assert!(folder.exists());
    assert!(bench.discard(&id).await.archived);
    assert!(!folder.exists(), "the agent wrote it back");
}

/// However a dashboard ends: by itself, or killed on the spot.
#[test]
fn an_agent_does_not_outlive_its_dashboard() {
    end_dashboards_with("an_agent_does_not_outlive_its_dashboard", helper);
}

#[test]
fn a_command_in_a_session_of_its_own_does_not_outlive_the_dashboard() {
    const TEST: &str = "a_command_in_a_session_of_its_own_does_not_outlive_the_dashboard";
    end_dashboards_with(TEST, helper_in_its_own_session);
}

fn end_dashboards_with(test: &str, helper: fn(&Path) -> String) {
    const STAY: &str = "WALKAWAY_SPEND_STAY";
    if let Some(home) = std::env::var_os(AGAIN).map(PathBuf::from) {
        // This process is the dashboard.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let bench = Bench::open(&home);
            let silent = format!("{} wait", helper(&home));
            bench.start("claude", &silent, DOLLAR).await;
            wait_for_marks(&home);
            if std::env::var_os(STAY).is_some() {
                tokio::time::sleep(LIMIT).await;
            }
        });
        return;
    }
    let mut outlived = Vec::new();
    for killed in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let mut dashboard = again(test, home.path());
        dashboard.stdout(Stdio::null()).stderr(Stdio::null());
        if killed {
            dashboard.env(STAY, "1");
        }
        let mut dashboard = dashboard.spawn().unwrap();
        wait_for_marks(home.path());
        if killed {
            dashboard.kill().unwrap();
        }
        dashboard.wait().unwrap();
        if !stops(home.path()) {
            outlived.push(if killed { "killed" } else { "ended by itself" });
        }
    }
    assert!(outlived.is_empty(), "its dashboard was {outlived:?}");
}

#[tokio::test]
async fn a_discarded_run_does_not_come_back_with_a_restart() {
    let Some(home) = home("a_discarded_run_does_not_come_back_with_a_restart") else {
        return;
    };
    let bench = Bench::open(&home);
    let id = bench
        .start("claude", "echo at work; sleep 30", 5 * DOLLAR)
        .await;
    bench.when(&id, |run| run.transcript_lines > 0).await;
    assert!(bench.discard(&id).await.archived);
    let bench = Bench::open(&home);
    assert!(bench.manager.get_run(&id).is_none());
}

#[tokio::test]
async fn a_run_cut_off_by_a_restart_is_not_running_and_its_cost_is_unknown() {
    let Some(home) = home("a_run_cut_off_by_a_restart_is_not_running_and_its_cost_is_unknown")
    else {
        return;
    };
    let bench = Bench::open(&home);
    let id = bench.start("claude", "sleep 30", 5 * DOLLAR).await;
    drop(bench.close());
    let bench = Bench::open(&home);
    // It is cut off once its agent has ended, which the first dashboard still sees to.
    let run = bench.ended(&id).await;
    assert_eq!(
        (run.state, run.fuse.spent_micro_usd),
        (WalkAwayRunState::Failed, None)
    );
    let why = run.error_message.expect("a reason");
    assert!(why.contains("interrupted"), "{why}");
}

/// A saved run in `state` that a dashboard finds when it opens, after `events`.
fn reopened(change: Value, events: &[Value]) -> WalkAwayRunView {
    let data = tempfile::tempdir().unwrap();
    let mut row = json!({
        "id": "wa-1", "project_root": "/p", "title": "t", "prompt": "p", "provider": "claude",
        "model": "m", "branch": "b", "worktree_path": "/p/w", "isolated_worktree": true,
        "state": "RUNNING", "spend_cap_micro_usd": 5 * DOLLAR, "spent_micro_usd": 0,
        "in_flight_estimate_micro_usd": 0, "egress_profile": "offline", "egress_allowlist": [],
        "egress_allowed": 0, "egress_blocked": 0, "gate_blocked": 0, "archived": false,
        "created_ms": 1, "updated_ms": 2
    });
    for (key, value) in change.as_object().unwrap() {
        row[key] = value.clone();
    }
    let row: StoredWalkAwayRun = serde_json::from_value(row).unwrap();
    {
        let store = Store::open(data.path().join("walkaway.db")).unwrap();
        store.upsert_walkaway_run(&row).unwrap();
        for event in events {
            let mut event = event.clone();
            event["run_id"] = "wa-1".into();
            event["seq"] = 0.into();
            event["timestamp_ms"] = 1.into();
            let event = serde_json::from_value(event).unwrap();
            store.append_walkaway_event(&event).unwrap();
        }
    }
    let manager = WalkAwayManager::open(Some(data.path().to_path_buf()));
    let run = manager.get_run("wa-1").unwrap().run;
    manager.shutdown_all();
    run
}

fn started(state: &str) -> Value {
    json!({"type": "state_changed", "to": state})
}

fn tick(spent: u64, held: u64) -> Value {
    json!({"type": "spend_tick", "fuse": {
        "spent_micro_usd": spent, "cap_micro_usd": 5 * DOLLAR, "in_flight_estimate_micro_usd": held,
        "remaining_micro_usd": null, "burn_rate_micro_usd_per_min": null, "tripped": false
    }})
}

/// The agent had ended and its cost was counted. Only the tests of a race were still at work.
#[test]
fn a_cost_that_was_settled_before_a_restart_stays_known() {
    let row = json!({"spent_micro_usd": 300_000});
    let settled = [started("RUNNING"), tick(300_000, 10_000), tick(300_000, 0)];
    let run = reopened(row.clone(), &settled);
    assert_eq!(run.state, WalkAwayRunState::Failed);
    assert_eq!(run.fuse.spent_micro_usd, Some(300_000));

    let row = json!({"spent_micro_usd": 300_000, "in_flight_estimate_micro_usd": 10_000});
    let run = reopened(row, &settled[..2]);
    assert_eq!(run.fuse.spent_micro_usd, None, "the agent was at work");

    let row = json!({"state": "RESUMED", "spent_micro_usd": 300_000});
    let resumed = [settled.as_slice(), &[started("RESUMED")]].concat();
    let run = reopened(row, &resumed);
    assert_eq!(run.state, WalkAwayRunState::Failed);
    assert_eq!(run.fuse.spent_micro_usd, None, "it had started again");
}

fn checkpoint(spent: Value) -> Value {
    json!({
        "run_id": "wa-1", "worktree_path": "/p/w", "branch": "b", "spent_micro_usd": spent,
        "cap_micro_usd": 5 * DOLLAR, "completed_requests": 3, "failed_requests": 0,
        "requested_output_tokens": 0, "transcript_len": 0, "saved_ms": 1
    })
}

#[test]
fn a_checkpoint_can_say_that_the_cost_is_unknown() {
    for spent in [json!(90_000), json!(null)] {
        let kept: Result<RunCheckpoint, _> = serde_json::from_value(checkpoint(spent.clone()));
        let kept = serde_json::to_value(kept.expect("a checkpoint")).unwrap();
        assert_eq!(kept["spent_micro_usd"], spent);
    }
}

/// Checkpoints said 0 for unknown, and they are from before a run went on. The row beside one is right.
#[test]
fn the_cost_after_a_restart_is_not_taken_from_an_older_checkpoint() {
    let row =
        json!({"state": "FUSE_BLOWN", "spent_micro_usd": null, "checkpoint": checkpoint(json!(0))});
    let run = reopened(row, &[]);
    assert_eq!(run.state, WalkAwayRunState::FuseBlown);
    assert_eq!(
        run.fuse.spent_micro_usd, None,
        "0 was written for an unknown cost"
    );

    let row = json!({
        "state": "COMPLETED", "spent_micro_usd": 150_000, "checkpoint": checkpoint(json!(90_000))
    });
    let run = reopened(row, &[]);
    assert_eq!(run.fuse.spent_micro_usd, Some(150_000));
}

/// All dashboards keep their runs in one file. The second must not take a run for one that was cut off.
#[tokio::test]
async fn a_run_at_work_in_another_dashboard_is_left_alone() {
    let Some(home) = home("a_run_at_work_in_another_dashboard_is_left_alone") else {
        return;
    };
    let first = Bench::open(&home);
    let id = first
        .start("claude", "echo at work; sleep 30", 5 * DOLLAR)
        .await;
    first.when(&id, |run| run.transcript_lines > 0).await;

    let second = Bench::open(&home);
    let run = second.manager.get_run(&id).unwrap().run;
    assert_eq!(
        (run.state, run.error_message),
        (WalkAwayRunState::Running, None)
    );
    let refused = second.manager.archive_and_prune(&id);
    let refused = refused.expect_err("another dashboard is at work on it");
    assert!(refused.contains("another dashboard"), "{refused}");
    assert!(Path::new(&run.worktree_path).exists());
    let store = Store::open(home.join("data/walkaway.db")).unwrap();
    let saved = store.get_walkaway_run(&id).unwrap().unwrap();
    assert!(!saved.archived, "it still spends, and would be hidden");
    let here = first.manager.get_run(&id).unwrap().run;
    assert_eq!(here.state, WalkAwayRunState::Running);

    assert!(first.discard(&id).await.archived);
    let gone = second.manager.get_run(&id);
    assert!(gone.is_none(), "the second does not see that it is gone");
}

/// The second dashboard read the run when it had stopped at its cap, and the first went on with it.
#[tokio::test]
async fn a_run_that_went_on_in_another_dashboard_does_not_go_on_twice() {
    let Some(home) = home("a_run_that_went_on_in_another_dashboard_does_not_go_on_twice") else {
        return;
    };
    let first = Bench::open(&home);
    let script = at_its_limit_once(&home, "2.00");
    let id = first.start("claude", &script, DOLLAR).await;
    assert_eq!(first.ended(&id).await.state, WalkAwayRunState::FuseBlown);
    let second = Bench::open(&home);
    let raised = 10 * DOLLAR;
    let went_on = first.manager.bump_cap_and_resume(&id, raised, None).await;
    went_on.unwrap();
    let done = |run: &WalkAwayRunView| run.state == WalkAwayRunState::Completed;
    first.when(&id, done).await;

    let again = second.manager.bump_cap_and_resume(&id, raised, None).await;
    assert!(again.is_err(), "it would be done and paid for twice");
    let run = second.manager.get_run(&id).unwrap().run;
    assert_eq!(
        (run.state, run.fuse.spent_micro_usd),
        (WalkAwayRunState::Completed, Some(4 * DOLLAR))
    );
}

/// The total is that before the request under way, which is paid for as well.
#[tokio::test]
async fn a_cap_reached_with_a_request_under_way_leaves_the_cost_unknown() {
    let Some(home) = home("a_cap_reached_with_a_request_under_way_leaves_the_cost_unknown") else {
        return;
    };
    let bench = Bench::open(&home);
    let over = format!("{}; {}; {WORK_ON}", meter("0.70"), meter("1.20"));
    let id = bench.start("claude", &over, DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::FuseBlown);
    assert_eq!(run.fuse.spent_micro_usd, None);
    let saved = serde_json::to_value(run.checkpoint.unwrap()).unwrap();
    assert_eq!(saved["spent_micro_usd"], Value::Null);
    assert!(bench.says(&id, "$1.20"), "what is known is not said");
}

#[tokio::test]
async fn a_total_that_is_no_longer_known_is_not_shown_and_that_is_said() {
    let Some(home) = home("a_total_that_is_no_longer_known_is_not_shown_and_that_is_said") else {
        return;
    };
    let bench = Bench::open(&home);
    let lost = format!("{}; {}; {WORK_ON}", meter("0.10"), meter("null"));
    let id = bench.start("claude", &lost, 5 * DOLLAR).await;
    let run = bench.when(&id, |run| run.transcript_lines > 4).await;
    assert_eq!(run.state, WalkAwayRunState::Running);
    assert_eq!(run.fuse.spent_micro_usd, None);
    assert!(bench.says(&id, "cap cannot stop it"));

    // A total that is known again is held against the cap.
    let found = format!("{}; {}; {WORK_ON}", meter("null"), meter("6.00"));
    let id = bench.start("claude", &found, 5 * DOLLAR).await;
    let run = bench.ended(&id).await;
    assert_eq!(run.state, WalkAwayRunState::FuseBlown);
}
