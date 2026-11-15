use crate::common::*;
use recode_core::{Block, Coded, Effect, Message, MessageKind, Role, RunId, StopReason};
use recode_store::{RunOutcome, ToolIntent};
use std::sync::{Arc, Barrier};

fn guidance(text: &str) -> Message {
    Message::user(text).with_kind(MessageKind::Harness)
}

#[test]
fn checked_bounce_preserves_history_and_replays_effective_guidance() {
    let store = memory();
    let take = new_take(&store);
    store
        .append_message(&take.id, &user("first request"))
        .unwrap();
    store
        .append_message(&take.id, &guidance("original guidance"))
        .unwrap();
    store
        .append_message(&take.id, &assistant("first reply"))
        .unwrap();
    let before = store.messages(&take.id).unwrap();
    let snapshot = store.compaction_snapshot(&take.id).unwrap();
    assert_eq!(snapshot.revision.last_message_seq, 3);
    assert_eq!(snapshot.revision.last_bounce_n, 0);
    assert_eq!(snapshot.revision.last_run_seq, 0);
    assert_eq!(snapshot.context_messages, 3);
    assert_eq!(texts(&snapshot.guidance), ["original guidance"]);

    let point = store
        .bounce_if_unchanged(&take.id, &snapshot.revision, &summary("reviewed summary"))
        .unwrap();
    let all = store.messages(&take.id).unwrap();
    assert_eq!(&all[..before.len()], before.as_slice());
    assert_eq!(all.len(), 5);
    assert_eq!((point.from_seq, point.summary_seq), (4, 4));
    assert_eq!(
        texts(&store.context(&take.id).unwrap()),
        ["reviewed summary", "original guidance"]
    );
    assert_eq!(
        store.context(&take.id).unwrap()[1].message.meta.kind,
        MessageKind::Harness
    );
    assert_ne!(
        store.context(&take.id).unwrap()[1].message.id,
        before[1].message.id
    );
    assert_eq!(point.before_tokens, None);
    assert_eq!(point.after_tokens, None);

    let next = store.compaction_snapshot(&take.id).unwrap();
    assert_eq!(next.context_messages, 2);
    assert_eq!(texts(&next.guidance), ["original guidance"]);
    store
        .bounce_if_unchanged(&take.id, &next.revision, &summary("second summary"))
        .unwrap();
    assert_eq!(
        texts(&store.context(&take.id).unwrap()),
        ["second summary", "original guidance"]
    );
    assert_eq!(store.messages(&take.id).unwrap().len(), 7);
}

#[test]
fn checked_bounce_refuses_messages_or_runs_added_after_review() {
    let store = memory();
    let take = new_take(&store);
    store.append_message(&take.id, &user("one")).unwrap();
    let before = store.compaction_snapshot(&take.id).unwrap().revision;
    store
        .append_message(&take.id, &assistant("new work"))
        .unwrap();
    let error = store
        .bounce_if_unchanged(&take.id, &before, &summary("old summary"))
        .unwrap_err();
    assert_eq!(error.code(), "context_changed");
    assert_eq!(
        texts(&store.messages(&take.id).unwrap()),
        ["one", "new work"]
    );
    assert!(store.bounces(&take.id).unwrap().is_empty());

    let before_run = store.compaction_snapshot(&take.id).unwrap().revision;
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    store
        .end_run(
            &run,
            &RunOutcome::Finished {
                stop: StopReason::EndTurn,
            },
        )
        .unwrap();
    let error = store
        .bounce_if_unchanged(&take.id, &before_run, &summary("old summary"))
        .unwrap_err();
    assert_eq!(error.code(), "context_changed");
    assert!(store.bounces(&take.id).unwrap().is_empty());
}

#[test]
fn checked_bounce_refuses_active_failed_or_unresolved_work() {
    let store = memory();
    let take = new_take(&store);
    let run = RunId::new();
    let before = store.compaction_snapshot(&take.id).unwrap().revision;
    store.start_run(&take.id, &run).unwrap();
    assert_eq!(
        store.compaction_snapshot(&take.id).unwrap_err().code(),
        "context_not_idle"
    );
    assert_eq!(
        store
            .bounce_if_unchanged(&take.id, &before, &summary("summary"))
            .unwrap_err()
            .code(),
        "context_not_idle"
    );
    store
        .end_run(
            &run,
            &RunOutcome::Failed {
                code: "outcome_unknown".into(),
                message: "unknown".into(),
            },
        )
        .unwrap();
    assert_eq!(
        store.compaction_snapshot(&take.id).unwrap_err().code(),
        "context_not_idle"
    );
    assert!(store.bounces(&take.id).unwrap().is_empty());

    let other = new_take(&store);
    let run = RunId::new();
    store.start_run(&other.id, &run).unwrap();
    store
        .tool_intent(
            &run,
            &ToolIntent {
                call_id: "call-1".into(),
                tool: "execute_command".into(),
                input_hash: "sha256:test".into(),
                effect: Effect::NonIdempotentEffect,
            },
        )
        .unwrap();
    store
        .end_run(
            &run,
            &RunOutcome::Finished {
                stop: StopReason::EndTurn,
            },
        )
        .unwrap();
    assert_eq!(
        store.compaction_snapshot(&other.id).unwrap_err().code(),
        "context_not_idle"
    );
    assert!(store.bounces(&other.id).unwrap().is_empty());
}

#[test]
fn checked_bounce_refuses_unsupported_or_oversized_guidance_and_summary() {
    let store = memory();
    let take = new_take(&store);
    store
        .append_message(&take.id, &Message::harness("system guidance"))
        .unwrap();
    assert_eq!(
        store.compaction_snapshot(&take.id).unwrap_err().code(),
        "bad_bounce"
    );
    assert_eq!(store.messages(&take.id).unwrap().len(), 1);

    let other = new_take(&store);
    let revision = store.compaction_snapshot(&other.id).unwrap().revision;
    assert_eq!(
        store
            .bounce_if_unchanged(&other.id, &revision, &summary("nothing to compact"))
            .unwrap_err()
            .code(),
        "bad_bounce"
    );
    let bad = user("not marked as a summary");
    assert_eq!(
        store
            .bounce_if_unchanged(&other.id, &revision, &bad)
            .unwrap_err()
            .code(),
        "bad_bounce"
    );
    let mut bad_role = summary("not a user message");
    bad_role.role = Role::Assistant;
    assert_eq!(
        store
            .bounce_if_unchanged(&other.id, &revision, &bad_role)
            .unwrap_err()
            .code(),
        "bad_bounce"
    );
    let too_big = summary(&"x".repeat(64 * 1024 + 1));
    assert_eq!(
        store
            .bounce_if_unchanged(&other.id, &revision, &too_big)
            .unwrap_err()
            .code(),
        "bad_bounce"
    );
    let image = Message::user_blocks(vec![Block::Image {
        source: recode_core::ImageSource::Url {
            url: "https://example.invalid/image".into(),
        },
    }])
    .with_kind(MessageKind::BounceSummary);
    assert_eq!(
        store
            .bounce_if_unchanged(&other.id, &revision, &image)
            .unwrap_err()
            .code(),
        "bad_bounce"
    );
    assert!(store.messages(&other.id).unwrap().is_empty());
    assert!(store.bounces(&other.id).unwrap().is_empty());
}

#[test]
fn bounded_source_reads_the_entire_effective_context_with_its_revision() {
    let store = memory();
    let take = new_take(&store);
    store
        .append_message(&take.id, &user("old request"))
        .unwrap();
    store
        .append_message(&take.id, &guidance("guidance"))
        .unwrap();
    let revision = store.compaction_snapshot(&take.id).unwrap().revision;
    store
        .bounce_if_unchanged(&take.id, &revision, &summary("reviewed summary"))
        .unwrap();
    store
        .append_message(&take.id, &assistant("new reply"))
        .unwrap();
    let source = store.compaction_source(&take.id, 3, 1024 * 1024).unwrap();
    assert_eq!(source.messages, store.context(&take.id).unwrap());
    assert_eq!(
        texts(&source.messages),
        ["reviewed summary", "guidance", "new reply"]
    );
    assert_eq!(
        source.snapshot,
        store.compaction_snapshot(&take.id).unwrap()
    );
    let before = store.messages(&take.id).unwrap();
    for (count, bytes) in [(2, 1024 * 1024), (3, 1), (0, 100), (3, 0)] {
        assert_eq!(
            store
                .compaction_source(&take.id, count, bytes)
                .unwrap_err()
                .code(),
            "bad_bounce"
        );
        assert_eq!(store.messages(&take.id).unwrap(), before);
    }
}

#[test]
fn compaction_snapshot_bounds_effective_guidance_without_writing() {
    let store = memory();
    let many = new_take(&store);
    for number in 0..9 {
        store
            .append_message(&many.id, &guidance(&format!("guidance {number}")))
            .unwrap();
    }
    assert_eq!(
        store.compaction_snapshot(&many.id).unwrap_err().code(),
        "bad_bounce"
    );
    assert_eq!(store.messages(&many.id).unwrap().len(), 9);
    assert!(store.bounces(&many.id).unwrap().is_empty());

    let large = new_take(&store);
    store
        .append_message(&large.id, &guidance(&"x".repeat(256 * 1024)))
        .unwrap();
    assert_eq!(
        store.compaction_snapshot(&large.id).unwrap_err().code(),
        "bad_bounce"
    );
    assert_eq!(store.messages(&large.id).unwrap().len(), 1);
    assert!(store.bounces(&large.id).unwrap().is_empty());
}

#[test]
fn duplicate_summary_id_rolls_back_the_entire_bounce() {
    let store = memory();
    let take = new_take(&store);
    let existing = user("existing message");
    store.append_message(&take.id, &existing).unwrap();
    let revision = store.compaction_snapshot(&take.id).unwrap().revision;
    let mut duplicate = existing.clone();
    duplicate.meta.kind = MessageKind::BounceSummary;
    assert_eq!(
        store
            .bounce_if_unchanged(&take.id, &revision, &duplicate)
            .unwrap_err()
            .code(),
        "duplicate_message"
    );
    assert_eq!(store.messages(&take.id).unwrap().len(), 1);
    assert!(store.bounces(&take.id).unwrap().is_empty());
}

#[test]
fn simultaneous_checked_bounces_cannot_both_commit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.db");
    let first = Arc::new(recode_store::Store::open(&path).unwrap());
    let second = Arc::new(recode_store::Store::open(&path).unwrap());
    let take = new_take(&first).id;
    first.append_message(&take, &user("work")).unwrap();
    let revision = first.compaction_snapshot(&take).unwrap().revision;
    let barrier = Arc::new(Barrier::new(3));
    let mut threads = Vec::new();
    for (store, text) in [(first.clone(), "first summary"), (second, "second summary")] {
        let take = take.clone();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            store.bounce_if_unchanged(&take, &revision, &summary(text))
        }));
    }
    barrier.wait();
    let outcomes: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter_map(|result| result.as_ref().err())
            .next()
            .unwrap()
            .code(),
        "context_changed"
    );
    assert_eq!(first.bounces(&take).unwrap().len(), 1);
    assert_eq!(first.messages(&take).unwrap().len(), 2);
}
