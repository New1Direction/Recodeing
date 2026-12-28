//! Milestone 1: one complete loop, from a message to an approved pull request.

mod common;

use common::{Harness, accept, git, plan_readme};
use recode_bots::commands::{self, Answer, Decision};
use recode_bots::github::CreateFault;
use recode_bots::model::{BotLimits, BotPolicy, TaskState};
use recode_bots::store::{artifacts, memory, runs};

fn approve(h: &Harness, item: &str) -> recode_bots::Result<recode_bots::model::InboxItem> {
    let mut conn = recode_bots::db::open(&h.data.join("bots.db")).unwrap();
    commands::answer(
        &mut conn,
        item,
        &Answer {
            decision: Decision::Approve,
            text: String::new(),
            snooze_until_ms: None,
        },
    )
}

/// Drive a bot to the point where its README task waits for approval.
fn to_review(h: &mut Harness) -> recode_bots::model::Bot {
    let bot = h.default_bot();
    h.lead_says(1, "On it.", plan_readme());
    h.lead_says(2, "Ready for you.", accept("readme"));
    commands::send_message(h.ctl.conn(), &bot.id, "The README should say fixed.").unwrap();
    h.until(20, "review item", |h| !h.pending(&bot).is_empty());
    bot
}

#[test]
fn message_to_reviewed_patch_to_pull_request() {
    let mut h = Harness::new();
    let bot = to_review(&mut h);
    let task = h.task_by_key(&bot, "readme").unwrap();
    assert_eq!(task.state, TaskState::AwaitingApproval);
    assert!(task.outcomes.patch_prepared);
    assert_eq!(task.outcomes.checks_passed, Some(true));
    assert!(task.outcomes.reviewed);
    assert_eq!(task.changed_files, vec!["README.md".to_owned()]);
    // The worker's edit is on the task branch, not in the user's checkout.
    assert_eq!(
        std::fs::read_to_string(h.project.join("README.md")).unwrap(),
        "hello\n"
    );
    let patch = artifacts::latest(h.ctl.conn(), &task.id, "patch")
        .unwrap()
        .unwrap();
    assert!(
        artifacts::read(&patch, 10_000)
            .unwrap()
            .contains("+hello fixed")
    );
    assert!(
        artifacts::latest(h.ctl.conn(), &task.id, "verification")
            .unwrap()
            .is_some()
    );

    let item = h.pending(&bot).remove(0);
    assert_eq!(item.kind, "review_patch");
    assert!(item.action_hash.is_some());
    approve(&h, &item.id).unwrap();
    h.until(20, "pull request", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Succeeded)
    });
    let done = h.task_by_key(&bot, "readme").unwrap();
    assert_eq!(
        done.outcomes.pr_url.as_deref(),
        Some("https://github.com/acme/app/pull/1")
    );
    assert!(done.outcomes.approved);
    assert!(
        !done.outcomes.merged,
        "merged is only recorded when GitHub says so"
    );
    assert_eq!(h.github.creates().unwrap(), 1);
    // The publish result wakes the lead to tell you; the worktree is cleaned up.
    h.until(20, "lead told about the PR", |h| h.lead_count() >= 3);
    h.until(5, "worktree removed", |h| {
        !h.data
            .join(&bot.id)
            .join("tasks")
            .join(&done.id)
            .join("worktree")
            .exists()
    });
    let kinds: Vec<String> = h.all_events().into_iter().map(|e| e.kind).collect();
    for kind in [
        "user_message",
        "bot_message",
        "task_created",
        "task_started",
        "worker_result",
        "approved",
        "publish_result",
    ] {
        assert!(kinds.iter().any(|k| k == kind), "missing {kind}: {kinds:?}");
    }
    // The lead's second wake saw the worker's evidence, fenced as data.
    let ctx = std::fs::read_to_string(h.fake.join("lead_ctx_2.md")).unwrap();
    assert!(ctx.contains("<task-evidence>") && ctx.contains("+hello fixed"));
    // Usage: confirmed counts from the runs, never invented. The lead was counted when it started.
    let totals = |h: &Harness| runs::requests_since(h.ctl.conn(), &bot.id, 0).unwrap();
    h.until(20, "every run said what it used", |h| {
        totals(h).reserved_or_unknown == 0
    });
    assert!(totals(&h).confirmed >= 4);
}

#[test]
fn uncertain_pull_request_is_reconciled_not_duplicated() {
    let mut h = Harness::new();
    let bot = to_review(&mut h);
    h.github.set_fault(CreateFault::FailAfter).unwrap();
    let item = h.pending(&bot).remove(0);
    approve(&h, &item.id).unwrap();
    h.until(20, "published after a lost reply", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Succeeded)
    });
    assert_eq!(
        h.github.creates().unwrap(),
        1,
        "the controller must check before creating again"
    );
    assert_eq!(h.github.pr_count().unwrap(), 1);
    assert!(h.has_event("publish_retry"));
}

#[test]
fn restart_during_publishing_does_not_open_a_second_pull_request() {
    let mut h = Harness::new();
    let bot = to_review(&mut h);
    let item = h.pending(&bot).remove(0);
    // Simulate a crash after GitHub created the PR but before the controller recorded it.
    h.github.set_fault(CreateFault::FailAfter).unwrap();
    approve(&h, &item.id).unwrap();
    h.ctl.tick().unwrap();
    assert_eq!(h.task_state(&bot, "readme"), Some(TaskState::Publishing));
    h.restart("second-dashboard");
    let later = recode_bots::db::now_ms() + recode_bots::store::ops::LEASE_MS + 1_000;
    let report = h.ctl.tick_at(later).unwrap();
    assert!(report.leader);
    assert_eq!(h.task_state(&bot, "readme"), Some(TaskState::Succeeded));
    assert_eq!(h.github.creates().unwrap(), 1);
}

#[test]
fn approval_is_refused_when_the_patch_changed() {
    let mut h = Harness::new();
    let bot = to_review(&mut h);
    let task = h.task_by_key(&bot, "readme").unwrap();
    h.ctl
        .conn()
        .execute(
            "UPDATE bot_tasks SET patch_sha256 = 'different' WHERE id = ?1",
            [&task.id],
        )
        .unwrap();
    let item = h.pending(&bot).remove(0);
    let err = approve(&h, &item.id).unwrap_err();
    assert!(err.to_string().contains("out of date"), "{err}");
    let item = recode_bots::store::inbox::get(h.ctl.conn(), &item.id).unwrap();
    assert_eq!(item.state, "stale");
    assert_eq!(
        h.task_state(&bot, "readme"),
        Some(TaskState::AwaitingApproval)
    );
    assert_eq!(h.github.creates().unwrap(), 0);
}

#[test]
fn request_changes_sends_the_task_back_with_feedback() {
    let mut h = Harness::new();
    let bot = to_review(&mut h);
    let item = h.pending(&bot).remove(0);
    let mut conn = recode_bots::db::open(&h.data.join("bots.db")).unwrap();
    commands::answer(
        &mut conn,
        &item.id,
        &Answer {
            decision: Decision::RequestChanges,
            text: "Also add a newline.".into(),
            snooze_until_ms: None,
        },
    )
    .unwrap();
    let task = h.task_by_key(&bot, "readme").unwrap();
    assert_eq!(task.state, TaskState::Queued);
    assert!(task.context.contains("Also add a newline."));
    h.until(20, "second worker attempt", |h| {
        runs::list_for_task(h.ctl.conn(), &task.id)
            .unwrap()
            .iter()
            .filter(|r| r.kind == "worker")
            .count()
            == 2
    });
}

#[test]
fn worker_edits_outside_its_scope_fail_the_task() {
    let mut h = Harness::new();
    let bot = h.default_bot();
    h.worker_does(None, "printf 'x' > README.md; printf 'y' > src/lib.rs\n");
    h.lead_says(1, "On it.", plan_readme());
    commands::send_message(h.ctl.conn(), &bot.id, "Fix the README.").unwrap();
    h.until(20, "scope failure", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Failed)
    });
    let task = h.task_by_key(&bot, "readme").unwrap();
    assert!(
        task.failure
            .unwrap()
            .contains("outside its write scope: src/lib.rs")
    );
}

#[test]
fn work_that_cannot_be_committed_fails_the_task_and_stays_in_its_worktree() {
    let mut h = Harness::new();
    let bot = h.default_bot();
    h.lead_says(1, "On it.", plan_readme());
    h.worker_does(
        None,
        "git init -q site && echo work > site/page.html && echo 'hello fixed' > README.md",
    );
    commands::send_message(h.ctl.conn(), &bot.id, "Fix the README.").unwrap();
    h.until(20, "the task fails", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Failed)
    });
    let task = h.task_by_key(&bot, "readme").unwrap();
    let why = task.failure.clone().unwrap_or_default();
    assert!(why.contains("site"), "{why}");
    let folder = h.data.join(&bot.id).join("tasks").join(&task.id);
    // The lead is told by a wake that comes after the sweep of the same tick.
    h.until(20, "lead told", |h| h.lead_count() >= 2);
    assert!(folder.join("worktree/site/page.html").exists());
    let kept = folder.join("worktree").display().to_string();
    assert!(why.contains(&kept), "{why}");

    // The person deletes what was in the way. The rest of the work is still only here, after a restart too.
    std::fs::remove_dir_all(folder.join("worktree/site")).unwrap();
    let sweep = |h: &mut Harness, owner: &str, waits: i64| {
        h.restart(owner);
        let later = recode_bots::db::now_ms() + waits * recode_bots::store::ops::LEASE_MS + 1_000;
        assert!(h.ctl.tick_at(later).unwrap().leader);
    };
    sweep(&mut h, "second-dashboard", 1);
    let readme = folder.join("worktree/README.md");
    let text = std::fs::read_to_string(&readme).expect("the edit is kept");
    assert_eq!(text, "hello fixed\n");

    git(&folder.join("worktree"), &["commit", "-qam", "by hand"]);
    sweep(&mut h, "third-dashboard", 3);
    assert!(!folder.join("worktree").exists(), "nothing would be lost");
}

#[test]
fn memory_needs_provenance() {
    let mut h = Harness::new();
    let bot = h.bot(BotPolicy::default(), BotLimits::default(), "");
    let seq = commands::send_message(h.ctl.conn(), &bot.id, "Always keep patches small.").unwrap();
    h.lead_says(1, "Noted.", serde_json::json!({
        "format": "recode-bot-actions@v1",
        "reply": "I will keep patches small.",
        "remember": [
            {"kind": "preference", "status": "user_instruction", "text": "Keep patches small", "sources": [{"event": seq}]},
            {"kind": "fact", "status": "user_instruction", "text": "The user loves big rewrites", "sources": []}
        ]
    }));
    h.until(20, "memory recorded", |h| h.has_event("memory_recorded"));
    let entries = memory::active(h.ctl.conn(), &bot.id).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "Keep patches small");
    assert!(
        h.all_events()
            .iter()
            .any(|e| e.kind == "refused" && e.text.contains("user instruction needs"))
    );
    // The next wake sees the memory in its context.
    commands::send_message(h.ctl.conn(), &bot.id, "Anything else?").unwrap();
    h.until(20, "second wake", |h| h.lead_count() >= 2);
    let ctx = std::fs::read_to_string(h.fake.join("lead_ctx_2.md")).unwrap();
    assert!(ctx.contains("user_instruction preference: Keep patches small"));
    // Its evidence reopens: the source resolves to the message it came from.
    let evidence = commands::memory_evidence(h.ctl.conn(), &bot.id, &entries[0].id).unwrap();
    let source = &evidence["sources"][0];
    assert_eq!(source["kind"], "event");
    assert_eq!(source["event"]["actor"], "user");
    assert_eq!(source["event"]["text"], "Always keep patches small.");
    // Another bot cannot read it, and a deleted entry has no evidence left.
    let other = h.bot(BotPolicy::default(), BotLimits::default(), "");
    assert!(matches!(
        commands::memory_evidence(h.ctl.conn(), &other.id, &entries[0].id),
        Err(recode_bots::BotsError::NotFound { .. })
    ));
    memory::delete(h.ctl.conn(), &bot.id, &entries[0].id).unwrap();
    assert!(matches!(
        commands::memory_evidence(h.ctl.conn(), &bot.id, &entries[0].id),
        Err(recode_bots::BotsError::Conflict(_))
    ));
}

#[test]
fn a_memory_the_lead_repeats_is_kept_once() {
    let mut h = Harness::new();
    let bot = h.bot(BotPolicy::default(), BotLimits::default(), "");
    let remember = serde_json::json!({
        "format": "recode-bot-actions@v1",
        "remember": [{"kind": "preference", "status": "hypothesis", "text": "Short READMEs", "sources": []}]
    });
    h.lead_says(1, "Noted.", remember.clone());
    h.lead_says(2, "Still noted.", remember);
    commands::send_message(h.ctl.conn(), &bot.id, "Hello.").unwrap();
    h.until(20, "first memory", |h| h.has_event("memory_recorded"));
    commands::send_message(h.ctl.conn(), &bot.id, "Hello again.").unwrap();
    h.until(20, "second reply", |h| {
        h.all_events()
            .iter()
            .filter(|e| e.kind == "bot_message")
            .count()
            >= 2
    });
    assert_eq!(memory::active(h.ctl.conn(), &bot.id).unwrap().len(), 1);
    let recorded = h
        .all_events()
        .iter()
        .filter(|e| e.kind == "memory_recorded")
        .count();
    assert_eq!(recorded, 1, "the repeat is not recorded again");
}

#[test]
fn reusing_a_finished_tasks_key_is_refused_out_loud() {
    let mut h = Harness::new();
    let policy = BotPolicy {
        prepare: recode_bots::model::Rule::Ask,
        ..BotPolicy::default()
    };
    let bot = h.bot(policy, BotLimits::default(), "");
    h.lead_says(1, "Planned.", plan_readme());
    h.lead_says(2, "Planned again.", plan_readme());
    commands::send_message(h.ctl.conn(), &bot.id, "Fix the README.").unwrap();
    h.until(20, "task waits for approval", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Blocked)
    });
    let task = h.task_by_key(&bot, "readme").unwrap();
    commands::cancel_task(h.ctl.conn_mut(), &bot.id, &task.id).unwrap();
    commands::send_message(h.ctl.conn(), &bot.id, "Try again.").unwrap();
    h.until(20, "refusal", |h| {
        h.all_events()
            .iter()
            .any(|e| e.kind == "refused" && e.text.contains("new key"))
    });
    assert_eq!(h.task_state(&bot, "readme"), Some(TaskState::Cancelled));
}

#[test]
fn a_rejected_patch_is_never_published() {
    let mut h = Harness::new();
    let bot = to_review(&mut h);
    let item = h.pending(&bot).remove(0);
    // The lead tries to accept the same task again after you reject it.
    h.lead_says(3, "Trying again.", accept("readme"));
    let mut conn = recode_bots::db::open(&h.data.join("bots.db")).unwrap();
    commands::answer(
        &mut conn,
        &item.id,
        &Answer {
            decision: Decision::Reject,
            text: "Not this change.".into(),
            snooze_until_ms: None,
        },
    )
    .unwrap();
    assert_eq!(h.task_state(&bot, "readme"), Some(TaskState::Failed));
    h.until(20, "the lead's next wake", |h| h.lead_count() >= 3);
    for _ in 0..20 {
        h.ctl.tick().unwrap();
    }
    assert_eq!(h.task_state(&bot, "readme"), Some(TaskState::Failed));
    assert!(h.pending(&bot).is_empty(), "nothing new to approve");
    assert_eq!(h.github.pr_count().unwrap(), 0);
    assert!(h.github.state.lock().unwrap().pushes.is_empty());
    // The rejected item cannot be approved afterwards.
    let late = commands::answer(
        &mut conn,
        &item.id,
        &Answer {
            decision: Decision::Approve,
            text: String::new(),
            snooze_until_ms: None,
        },
    );
    assert!(
        matches!(late, Err(recode_bots::BotsError::Conflict(_))),
        "{late:?}"
    );
}

#[test]
fn a_patch_whose_checks_did_not_run_waits_for_you_even_when_publishing_is_allowed() {
    let mut h = Harness::new();
    let allowed = BotPolicy {
        publish_pr: recode_bots::model::Rule::Allow,
        ..BotPolicy::default()
    };
    // No verification command: the checks cannot run.
    let bot = h.bot(allowed, BotLimits::default(), "");
    h.lead_says(1, "On it.", plan_readme());
    h.lead_says(2, "Ready.", accept("readme"));
    commands::send_message(h.ctl.conn(), &bot.id, "The README should say fixed.").unwrap();
    h.until(20, "the task to settle", |h| {
        matches!(
            h.task_state(&bot, "readme"),
            Some(TaskState::AwaitingApproval | TaskState::Publishing | TaskState::Succeeded)
        )
    });

    let task = h.task_by_key(&bot, "readme").unwrap();
    assert_eq!(task.outcomes.checks_passed, None);
    assert_eq!(
        task.state,
        TaskState::AwaitingApproval,
        "never published on its own"
    );
    assert_eq!(h.github.pr_count().unwrap(), 0);
    let item = h.pending(&bot).remove(0);
    assert_eq!(item.kind, "review_patch");
    assert!(item.title.contains("checks didn't run"), "{}", item.title);
    assert!(item.why.contains("Checks didn't run."), "{}", item.why);

    // Your approval is the manual override: it publishes the exact patch.
    approve(&h, &item.id).unwrap();
    h.until(20, "pull request", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Succeeded)
    });
    assert_eq!(h.github.creates().unwrap(), 1);
}

#[test]
fn a_patch_whose_checks_passed_publishes_on_its_own_when_publishing_is_allowed() {
    let mut h = Harness::new();
    let allowed = BotPolicy {
        publish_pr: recode_bots::model::Rule::Allow,
        ..BotPolicy::default()
    };
    let bot = h.bot(allowed, BotLimits::default(), "grep -q fixed README.md");
    h.lead_says(1, "On it.", plan_readme());
    h.lead_says(2, "Ready.", accept("readme"));
    commands::send_message(h.ctl.conn(), &bot.id, "The README should say fixed.").unwrap();
    h.until(20, "pull request", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Succeeded)
    });

    assert_eq!(h.github.creates().unwrap(), 1);
    assert!(h.pending(&bot).is_empty(), "nothing waited for you");
}

#[test]
fn a_pull_request_with_a_key_in_its_text_is_not_opened_and_nothing_is_pushed() {
    let mut h = Harness::new();
    let allowed = BotPolicy {
        publish_pr: recode_bots::model::Rule::Allow,
        ..BotPolicy::default()
    };
    // The text says which command was run as a check.
    let key = format!("sk-ant-api03-{}", "A".repeat(48));
    let check = format!("API_KEY={key} grep -q fixed README.md");
    let bot = h.bot(allowed, BotLimits::default(), &check);
    h.lead_says(1, "On it.", plan_readme());
    h.lead_says(2, "Ready.", accept("readme"));
    commands::send_message(h.ctl.conn(), &bot.id, "The README should say fixed.").unwrap();
    h.until(20, "refusal", |h| {
        h.task_state(&bot, "readme") == Some(TaskState::Blocked)
    });

    let why = h.task_by_key(&bot, "readme").unwrap().failure.unwrap();
    assert!(why.contains("the text of the pull request"), "{why}");
    assert!(!why.contains(&key), "{why}");
    assert_eq!(h.github.creates().unwrap(), 0);
    assert!(h.github.pushes().unwrap().is_empty());
}
