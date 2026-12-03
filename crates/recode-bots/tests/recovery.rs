//! Failure cases: restarts, lost and stuck processes, cancellation, and bounded retries.

mod common;

use common::{Harness, plan_readme};
use recode_bots::commands;
use recode_bots::controller::{BACKOFF_MS, LEAD_MAX_ATTEMPTS};
use recode_bots::db::now_ms;
use recode_bots::model::{BotLimits, BotPolicy, TaskState};
use recode_bots::proc;
use recode_bots::store::{ops, runs};

fn start_slow_worker(
    h: &mut Harness,
    secs: u32,
) -> (recode_bots::model::Bot, recode_bots::model::Task) {
    let bot = h.default_bot();
    h.worker_does(
        None,
        &format!("sleep {secs}; printf 'hello fixed\\n' > README.md\n"),
    );
    h.lead_says(1, "On it.", plan_readme());
    commands::send_message(h.ctl.conn(), &bot.id, "Fix the README.").unwrap();
    h.until(20, "worker running", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Running)
    });
    let task = h.task_by_key(&bot, "readme").unwrap();
    (bot, task)
}

fn worker_runs(h: &Harness, task_id: &str) -> Vec<recode_bots::model::Run> {
    runs::list_for_task(h.ctl.conn(), task_id)
        .unwrap()
        .into_iter()
        .filter(|r| r.kind == "worker")
        .collect()
}

#[test]
fn restarted_controller_collects_a_running_worker_without_rerunning_it() {
    let mut h = Harness::new();
    let (bot, task) = start_slow_worker(&mut h, 2);
    // The dashboard dies. A new one starts while the worker is still running.
    h.restart("after-crash");
    let report = h.ctl.tick().unwrap();
    assert!(!report.leader, "the old lease has not expired yet");
    let later = now_ms() + ops::LEASE_MS + 1_000;
    let report = h.ctl.tick_at(later).unwrap();
    assert!(report.leader);
    assert!(report.epoch >= 2);
    h.until(30, "collected after restart", |h| {
        matches!(
            h.task_state(&bot, "readme"),
            Some(TaskState::Reviewing | TaskState::AwaitingApproval)
        )
    });
    let runs = worker_runs(&h, &task.id);
    assert_eq!(runs.len(), 1, "the worker must not be started twice");
    assert_eq!(runs[0].state, "exited");
    assert_eq!(runs[0].exit_code, Some(0));
}

#[test]
fn a_worker_that_vanishes_fails_its_task_and_is_not_restarted() {
    let mut h = Harness::new();
    let (bot, task) = start_slow_worker(&mut h, 30);
    let run = worker_runs(&h, &task.id).remove(0);
    proc::signal_group(run.pid.unwrap(), true).unwrap();
    h.until(20, "lost run noticed", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Failed)
    });
    let failed = h.task_by_key(&bot, "readme").unwrap();
    assert!(
        failed
            .failure
            .unwrap()
            .contains("ended without reporting a result")
    );
    let runs = worker_runs(&h, &task.id);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, "lost");
    // The failure wakes the lead agent so it can decide what to do.
    assert!(h.has_event("task_failed"));
}

#[test]
fn cancelling_a_task_stops_its_worker() {
    let mut h = Harness::new();
    let (bot, task) = start_slow_worker(&mut h, 30);
    let pid = worker_runs(&h, &task.id).remove(0).pid.unwrap();
    let mut conn = recode_bots::db::open(&h.data.join("bots.db")).unwrap();
    commands::cancel_task(&mut conn, &bot.id, &task.id).unwrap();
    h.until(10, "worker stopped", |h| {
        !proc::is_alive(pid, &worker_runs(h, &task.id)[0].id)
    });
    let run = worker_runs(&h, &task.id).remove(0);
    assert_eq!(run.state, "cancelled");
    assert_eq!(h.task_state(&bot, "readme"), Some(TaskState::Cancelled));
}

#[test]
fn a_worker_past_its_deadline_is_stopped_and_the_task_fails() {
    let mut h = Harness::new();
    let (bot, task) = start_slow_worker(&mut h, 30);
    let pid = worker_runs(&h, &task.id).remove(0).pid.unwrap();
    let late = now_ms() + BotLimits::default().max_task_runtime_ms + 1_000;
    h.ctl.tick_at(late).unwrap();
    let failed = h.task_by_key(&bot, "readme").unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert!(failed.failure.unwrap().contains("timed out"));
    h.until(10, "process gone", |h| {
        !proc::is_alive(pid, &worker_runs(h, &task.id)[0].id)
    });
}

#[test]
fn lead_failures_back_off_then_ask_you() {
    let mut h = Harness::new();
    let bot = h.default_bot();
    for n in 1..=LEAD_MAX_ATTEMPTS {
        h.lead_raw(n, r#"{"ok":false,"error":"provider_unavailable"}"#);
    }
    commands::send_message(h.ctl.conn(), &bot.id, "Hello?").unwrap();
    h.until(10, "first failure", |h| {
        h.lead_count() == 1 && h.has_event("lead_retry")
    });
    // Backoff: nothing new starts right away.
    for _ in 0..5 {
        h.ctl.tick().unwrap();
    }
    assert_eq!(
        h.lead_count(),
        1,
        "a failed lead run is retried only after the backoff"
    );
    let mut t = now_ms();
    while h.lead_count() < LEAD_MAX_ATTEMPTS
        || runs::count_live(h.ctl.conn(), &bot.id, "lead").unwrap() > 0
    {
        t += BACKOFF_MS * 8;
        h.ctl.tick_at(t).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    h.ctl.tick_at(t + 1).unwrap();
    assert!(h.has_event("lead_failed"));
    let items = h.pending(&bot);
    assert!(items.iter().any(|i| i.kind == "blocker"), "{items:?}");
    // It gave up: no more lead runs until something new happens.
    h.ctl.tick_at(t + BACKOFF_MS * 100).unwrap();
    assert_eq!(h.lead_count(), LEAD_MAX_ATTEMPTS);
}

#[test]
fn workspace_failures_retry_with_backoff_then_fail() {
    let mut h = Harness::new();
    let mut bot = h.default_bot();
    bot = recode_bots::store::bots::update(
        h.ctl.conn(),
        &bot.id,
        &recode_bots::store::bots::BotUpdate::default(),
    )
    .unwrap();
    h.ctl
        .conn()
        .execute(
            "UPDATE bots SET base_branch = 'missing-branch' WHERE id = ?1",
            [&bot.id],
        )
        .unwrap();
    h.lead_says(1, "On it.", plan_readme());
    commands::send_message(h.ctl.conn(), &bot.id, "Fix it.").unwrap();
    h.until(10, "first provisioning failure", |h| {
        h.has_event("task_retry")
    });
    let task = h.task_by_key(&bot, "readme").unwrap();
    assert_eq!(task.state, TaskState::Queued);
    assert!(task.next_attempt_at_ms.is_some());
    h.ctl.tick_at(now_ms() + BACKOFF_MS * 4).unwrap();
    let task = h.task_by_key(&bot, "readme").unwrap();
    assert_eq!(task.state, TaskState::Failed);
    assert!(task.failure.unwrap().contains("missing-branch"));
}

#[test]
fn paused_bots_do_not_start_new_work() {
    let mut h = Harness::new();
    let bot = h.bot(BotPolicy::default(), BotLimits::default(), "");
    let mut conn = recode_bots::db::open(&h.data.join("bots.db")).unwrap();
    commands::update_bot(
        &mut conn,
        &bot.id,
        &recode_bots::store::bots::BotUpdate {
            state: Some(recode_bots::model::BotState::Paused),
            ..Default::default()
        },
    )
    .unwrap();
    commands::send_message(h.ctl.conn(), &bot.id, "Hello").unwrap();
    for _ in 0..5 {
        h.ctl.tick().unwrap();
    }
    assert_eq!(h.lead_count(), 0);
    commands::update_bot(
        &mut conn,
        &bot.id,
        &recode_bots::store::bots::BotUpdate {
            state: Some(recode_bots::model::BotState::Active),
            ..Default::default()
        },
    )
    .unwrap();
    h.until(10, "wakes after resume", |h| h.lead_count() == 1);
}
