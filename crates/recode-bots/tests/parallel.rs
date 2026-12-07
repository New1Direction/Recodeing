//! Milestone 2: several workers, dependencies, limits, budgets, conflicts and integration.

mod common;

use common::Harness;
use recode_bots::commands;
use recode_bots::model::{BotLimits, BotPolicy, Rule, TaskState};
use recode_bots::store::{inbox, runs};
use serde_json::json;

/// A worker script that edits a different file per task, picked from the prompt.
const PER_TASK: &str = r#"sleep 1
case "$*" in
  *"Task: Edit lib"*) printf 'pub fn a() { /* lib */ }\n' > src/lib.rs ;;
  *"Task: Edit other"*) printf 'pub fn b() { /* other */ }\n' > src/other.rs ;;
  *"Task: Readme one"*) printf 'one\n' > README.md ;;
  *"Task: Readme two"*) printf 'two\n' > README.md ;;
esac
"#;

fn two_tasks(scope_a: &str, scope_b: &str, title_a: &str, title_b: &str) -> serde_json::Value {
    json!({
        "format": "recode-bot-actions@v1",
        "reply": "Two changes.",
        "tasks": [
            {"key": "a", "title": title_a, "objective": "first", "write_scope": [scope_a]},
            {"key": "b", "title": title_b, "objective": "second", "write_scope": [scope_b]}
        ]
    })
}

fn live_workers(h: &Harness, bot: &str) -> u32 {
    runs::count_live(h.ctl.conn(), bot, "worker").unwrap()
}

fn no_publish() -> BotPolicy {
    BotPolicy {
        publish_pr: Rule::Deny,
        ..BotPolicy::default()
    }
}

#[test]
fn independent_tasks_run_in_parallel_within_the_limit() {
    let mut h = Harness::new();
    let bot = h.bot(no_publish(), BotLimits::default(), "");
    h.worker_does(None, PER_TASK);
    h.lead_says(
        1,
        "",
        two_tasks("src/lib.rs", "src/other.rs", "Edit lib", "Edit other"),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Edit both files.").unwrap();
    let mut peak = 0;
    h.until(20, "both reviewed", |h| {
        peak = peak.max(live_workers(h, &bot.id));
        h.task_state(&bot, "a") == Some(TaskState::Reviewing)
            && h.task_state(&bot, "b") == Some(TaskState::Reviewing)
    });
    assert_eq!(peak, 2, "two independent tasks should run at once");
}

#[test]
fn overlapping_write_scopes_run_one_at_a_time() {
    let mut h = Harness::new();
    let bot = h.bot(no_publish(), BotLimits::default(), "");
    h.worker_does(None, PER_TASK);
    h.lead_says(
        1,
        "",
        two_tasks("README.md", "README.md", "Readme one", "Readme two"),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Two README edits.").unwrap();
    let mut peak = 0;
    h.until(30, "both finished", |h| {
        peak = peak.max(live_workers(h, &bot.id));
        h.task_state(&bot, "b")
            .is_some_and(|s| s == TaskState::Reviewing)
    });
    assert_eq!(peak, 1);
    // They both rewrote the README differently: the controller says they conflict.
    assert!(
        h.all_events()
            .iter()
            .any(|e| e.kind == "conflict" && e.text.contains("README.md"))
    );
}

#[test]
fn the_daily_budget_is_reserved_before_dispatch() {
    let mut h = Harness::new();
    let limits = BotLimits {
        max_requests_per_task: 20,
        max_requests_per_lead_run: 5,
        max_requests_per_day: 30,
        ..BotLimits::default()
    };
    let bot = h.bot(no_publish(), limits, "");
    h.worker_does(None, PER_TASK);
    h.lead_says(
        1,
        "",
        two_tasks("src/lib.rs", "src/other.rs", "Edit lib", "Edit other"),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Edit both files.").unwrap();
    h.until(20, "budget item", |h| {
        h.pending(&bot).iter().any(|i| i.kind == "budget")
    });
    // One task runs; the second waits because 1 + 20 + 20 > 30.
    assert_eq!(live_workers(&h, &bot.id), 1);
    let queued =
        recode_bots::store::tasks::list_in(h.ctl.conn(), &bot.id, &[TaskState::Queued]).unwrap();
    assert_eq!(queued.len(), 1);
    // The budget item is created once, not on every pass.
    for _ in 0..5 {
        h.ctl.tick().unwrap();
    }
    let budget_items = inbox::list(h.ctl.conn(), Some(&bot.id), true)
        .unwrap()
        .into_iter()
        .filter(|i| i.kind == "budget")
        .count();
    assert_eq!(budget_items, 1);
}

#[test]
fn dependencies_wait_for_acceptance_and_fail_with_their_parent() {
    let mut h = Harness::new();
    let bot = h.bot(no_publish(), BotLimits::default(), "");
    h.worker_does(None, PER_TASK);
    h.lead_says(1, "", json!({
        "format": "recode-bot-actions@v1",
        "tasks": [
            {"key": "a", "title": "Edit lib", "objective": "first", "write_scope": ["src/lib.rs"]},
            {"key": "b", "title": "Edit other", "objective": "after a", "write_scope": ["src/other.rs"], "depends_on": ["a"]}
        ]
    }));
    // The lead rejects the first task when it comes back.
    h.lead_says(2, "", json!({"format": "recode-bot-actions@v1", "reject": [{"task": "a", "note": "wrong approach"}]}));
    commands::send_message(h.ctl.conn(), &bot.id, "Do a, then b.").unwrap();
    h.until(20, "a running", |h| {
        h.task_state(&bot, "a") == Some(TaskState::Running)
    });
    assert_eq!(h.task_state(&bot, "b"), Some(TaskState::Queued));
    h.until(20, "b fails with a", |h| {
        h.task_state(&bot, "b") == Some(TaskState::Failed)
    });
    let b = h.task_by_key(&bot, "b").unwrap();
    assert!(b.failure.unwrap().contains("depends on task \"Edit lib\""));
    assert_eq!(runs::list_for_task(h.ctl.conn(), &b.id).unwrap().len(), 0);
}

#[test]
fn accepted_tasks_are_combined_and_verified_together() {
    let mut h = Harness::new();
    let bot = h.bot(
        BotPolicy::default(),
        BotLimits::default(),
        "grep -q lib src/lib.rs && grep -q other src/other.rs",
    );
    h.worker_does(None, PER_TASK);
    h.lead_says(
        1,
        "",
        two_tasks("src/lib.rs", "src/other.rs", "Edit lib", "Edit other"),
    );
    let combine = json!({
        "format": "recode-bot-actions@v1",
        "reply": "Combining both.",
        "integrate": [{"key": "both", "title": "Lib and other together", "inputs": ["a", "b"]}],
        "accept": [{"task": "a"}, {"task": "b"}]
    });
    // Wait for both independent worker runs and any automated lead reactions to settle first.
    commands::send_message(h.ctl.conn(), &bot.id, "Edit both, ship together.").unwrap();
    h.until(30, "both reviewing", |h| {
        h.task_state(&bot, "a") == Some(TaskState::Reviewing)
            && h.task_state(&bot, "b") == Some(TaskState::Reviewing)
            && runs::count_live(h.ctl.conn(), &bot.id, "lead").unwrap() == 0
    });
    // Combine them in a dedicated lead turn and wait until verification finishes cleanly.
    let next = h.lead_count() + 1;
    h.lead_says(next, "", combine);
    commands::send_message(h.ctl.conn(), &bot.id, "Combine them.").unwrap();
    h.until(30, "combined task reviewing", |h| {
        h.task_state(&bot, "both") == Some(TaskState::Reviewing)
            && runs::count_live(h.ctl.conn(), &bot.id, "lead").unwrap() == 0
    });
    // Only once verification finished and "both" is Reviewing, accept it for human approval.
    let approve_turn = h.lead_count() + 1;
    h.lead_says(
        approve_turn,
        "",
        json!({"format": "recode-bot-actions@v1", "accept": [{"task": "both"}]}),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Ship it.").unwrap();
    h.until(30, "combined review item", |h| {
        h.task_state(&bot, "both") == Some(TaskState::AwaitingApproval)
    });
    let both = h.task_by_key(&bot, "both").unwrap();
    assert_eq!(both.outcomes.checks_passed, Some(true));
    let mut files = both.changed_files.clone();
    files.sort();
    assert_eq!(
        files,
        vec!["src/lib.rs".to_owned(), "src/other.rs".to_owned()]
    );
    // The inputs are done; only the combined branch asks for approval.
    assert_eq!(h.task_state(&bot, "a"), Some(TaskState::Succeeded));
    let reviews: Vec<_> = h
        .pending(&bot)
        .into_iter()
        .filter(|i| i.kind == "review_patch")
        .collect();
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].task_id.as_deref(), Some(both.id.as_str()));
}

#[test]
fn conflicting_tasks_block_the_integration_and_ask_you() {
    let mut h = Harness::new();
    let bot = h.bot(
        no_publish(),
        BotLimits {
            max_concurrent_workers: 2,
            ..BotLimits::default()
        },
        "",
    );
    h.worker_does(None, PER_TASK);
    // Both rewrite the README from the same base (one after the other: the scopes overlap).
    h.lead_says(
        1,
        "",
        two_tasks("README.md", "READ*", "Readme one", "Readme two"),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Two README edits.").unwrap();
    h.until(30, "both reviewing", |h| {
        h.task_state(&bot, "a") == Some(TaskState::Reviewing)
            && h.task_state(&bot, "b") == Some(TaskState::Reviewing)
    });
    let next = h.lead_count() + 1;
    h.lead_says(
        next,
        "",
        json!({
            "format": "recode-bot-actions@v1",
            "integrate": [{"key": "both", "title": "Both README edits", "inputs": ["a", "b"]}],
            "accept": [{"task": "a"}, {"task": "b"}]
        }),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Combine them.").unwrap();
    h.until(30, "integration blocked", |h| {
        h.task_state(&bot, "both") == Some(TaskState::Blocked)
    });
    let items = h.pending(&bot);
    assert!(
        items
            .iter()
            .any(|i| i.kind == "blocker" && i.title.contains("Conflict")),
        "{items:?}"
    );
}

#[test]
fn an_integration_without_a_verify_command_goes_straight_to_review() {
    let mut h = Harness::new();
    let bot = h.bot(no_publish(), BotLimits::default(), "");
    h.worker_does(None, PER_TASK);
    h.lead_says(
        1,
        "",
        two_tasks("src/lib.rs", "src/other.rs", "Edit lib", "Edit other"),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Edit both.").unwrap();
    h.until(30, "both reviewing", |h| {
        h.task_state(&bot, "a") == Some(TaskState::Reviewing)
            && h.task_state(&bot, "b") == Some(TaskState::Reviewing)
    });
    let next = h.lead_count() + 1;
    h.lead_says(
        next,
        "",
        json!({
            "format": "recode-bot-actions@v1",
            "integrate": [{"key": "both", "title": "Both edits", "inputs": ["a", "b"]}],
            "accept": [{"task": "a"}, {"task": "b"}]
        }),
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Combine them.").unwrap();
    h.until(30, "integration reviewing", |h| {
        h.task_state(&bot, "both") == Some(TaskState::Reviewing)
    });
    let both = h.task_by_key(&bot, "both").unwrap();
    assert!(both.outcomes.patch_prepared);
    assert_eq!(
        both.outcomes.checks_passed, None,
        "no checks ran: unknown, not passed"
    );
    assert!(h.has_event("worker_result"));
}
