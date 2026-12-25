//! What a power cut may take: only commits nothing outside the database depends on, newest first.
//!
//! A power cut is played with files. The write-ahead log is copied up to its length at the last
//! synced commit, or to any length after it, which is every state a disk can be left in when
//! writes reach it in order; the copy is then opened like a store after a restart.

use crate::common::*;
use recode_core::{Channel, Effect, RunId, StopReason, Usage};
use recode_store::{
    CommitCounts, ModelCallDone, ModelCallStart, SpendClaim, Store, ToolIntent, ToolResult,
};
use std::path::Path;

fn wal(database: &Path) -> Vec<u8> {
    std::fs::read(database.with_extension("db-wal")).unwrap()
}

/// The store as it is after a power cut that left `kept` bytes of the log on the disk.
fn after_power_cut(database: &Path, kept: usize, folder: &Path) -> Store {
    let copy = folder.join(format!("cut-{kept}.db"));
    std::fs::copy(database, &copy).unwrap();
    std::fs::write(copy.with_extension("db-wal"), &wal(database)[..kept]).unwrap();
    let store = open(&copy);
    store.recover().unwrap();
    store
}

fn send(store: &Store, run: &RunId) {
    let start = ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: "sha256:request".into(),
    };
    let call = store.model_call_sent(run, &start).unwrap();
    let done = ModelCallDone {
        usage: Usage::default(),
        stop: StopReason::ToolUse,
        cost_micro_usd: Some(5),
        served_by: None,
    };
    store.model_call_completed(call, &done, None).unwrap();
}

fn call_tool(store: &Store, run: &RunId, id: &str, effect: Effect) {
    let intent = ToolIntent {
        call_id: id.into(),
        tool: "tool".into(),
        input_hash: format!("sha256:{id}"),
        effect,
    };
    store.tool_intent(run, &intent).unwrap();
    let result = ToolResult {
        is_error: false,
        output_hash: None,
        duration_ms: Some(1),
    };
    store.tool_result(run, id, &result).unwrap();
}

fn commits(store: &Store, work: impl FnOnce()) -> (u64, u64) {
    let CommitCounts { synced, deferred } = store.commit_counts();
    work();
    let after = store.commit_counts();
    (after.synced - synced, after.deferred - deferred)
}

#[test]
fn only_calls_that_change_nothing_wait_for_the_next_sync() {
    let store = memory();
    let take = new_take(&store).id;
    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    let with = |id: &str, effect| commits(&store, || call_tool(&store, &run, id, effect));
    assert_eq!(with("a", Effect::ReadOnly), (0, 2));
    assert_eq!(with("b", Effect::IdempotentEffect), (2, 0));
    assert_eq!(with("c", Effect::NonIdempotentEffect), (2, 0));
    assert_eq!(commits(&store, || send(&store, &run)), (2, 0));
    let message = user("the results");
    assert_eq!(
        commits(&store, || {
            store.append_message_for_request(&take, &message).unwrap();
        }),
        (0, 1)
    );
    assert_eq!(
        commits(&store, || {
            store.append_message(&take, &user("a question")).unwrap();
        }),
        (1, 0)
    );
}

#[test]
fn only_the_claim_of_a_journaled_request_waits() {
    let store = memory();
    let take = new_take(&store).id;
    for (journaled, expected) in [(true, (0, 2)), (false, (2, 0))] {
        let claim = SpendClaim {
            take: take.clone(),
            ceiling_micro_usd: 100,
            worst_case_micro_usd: 10,
            journaled,
        };
        let made = commits(&store, || {
            let id = store.claim_spend(&claim).unwrap().unwrap();
            store.release_claim(id).unwrap();
        });
        assert_eq!(made, expected, "journaled: {journaled}");
    }
}

#[test]
fn a_power_cut_takes_read_only_calls_from_the_end_and_nothing_else() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().join("recode.db");
    let store = open(&database);
    let take = new_take(&store).id;
    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    send(&store, &run);
    call_tool(&store, &run, "write", Effect::NonIdempotentEffect);
    let synced = wal(&database).len();
    for id in ["read-1", "read-2", "read-3"] {
        call_tool(&store, &run, id, Effect::ReadOnly);
    }
    let written = wal(&database).len();
    assert!(written > synced, "deferred commits are in the log at once");

    let all = ["write", "read-1", "read-2", "read-3"];
    let mut seen = std::collections::BTreeSet::new();
    // Every 1,000 bytes, so inside pages and at their ends alike, and the whole log.
    for kept in (synced..written).step_by(1000).chain([written]) {
        let survivor = after_power_cut(&database, kept, folder.path());
        let calls = survivor.tool_calls(&run).unwrap();
        let ids: Vec<_> = calls.iter().map(|call| call.call_id.as_str()).collect();
        assert_eq!(ids, all[..ids.len()], "a hole at {kept} bytes");
        assert!(!ids.is_empty(), "the synced call is gone at {kept} bytes");
        assert!(calls[0].end.is_some(), "its result too, at {kept} bytes");
        assert_eq!(survivor.model_calls(&take).unwrap().len(), 1);
        seen.insert(ids.len());
    }
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4]);
}

#[test]
fn a_request_on_disk_takes_everything_before_it_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().join("recode.db");
    let store = open(&database);
    let take = new_take(&store).id;
    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    call_tool(&store, &run, "read", Effect::ReadOnly);
    store
        .append_message_for_request(&take, &user("the results"))
        .unwrap();
    send(&store, &run);
    let synced = wal(&database).len();

    let survivor = after_power_cut(&database, synced, folder.path());
    assert_eq!(survivor.tool_calls(&run).unwrap().len(), 1);
    assert_eq!(survivor.model_calls(&take).unwrap().len(), 1);
    assert_eq!(survivor.messages(&take).unwrap().len(), 1);
}
