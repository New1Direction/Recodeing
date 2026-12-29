//! What a power cut may take: only commits nothing outside the database depends on, newest first.
//!
//! A power cut is played with files. The write-ahead log is copied up to its length at the last
//! synced commit, or to any length after it, which is every state a disk can be left in when
//! writes reach it in order; the copy is then opened like a store after a restart.

use crate::common::*;
use recode_core::{Channel, Effect, RunId, StopReason, Usage};
use recode_store::{
    CommitCounts, ModelCallDone, ModelCallStart, ModelCallState, RunOutcome, RunState, SpendClaim,
    Store, TakeState, ToolIntent, ToolResult,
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

#[test]
fn pre_request_commit_count_matrix() {
    let store = memory();
    let mut synced_take = None;
    assert_eq!(
        commits(&store, || {
            synced_take = Some(store.create_take(&plain_take()).unwrap().id);
        }),
        (1, 0),
        "create_take syncs immediately"
    );
    let synced_take = synced_take.unwrap();

    let mut deferred_take = None;
    assert_eq!(
        commits(&store, || {
            deferred_take = Some(store.create_take_for_request(&plain_take()).unwrap().id);
        }),
        (0, 1),
        "create_take_for_request defers sync"
    );
    let deferred_take = deferred_take.unwrap();
    // A failing deferred create is not counted as a commit.
    assert_eq!(
        commits(&store, || {
            store
                .create_take_for_request(&plain_take().with_id(deferred_take.clone()))
                .unwrap_err();
        }),
        (0, 0)
    );

    let run = RunId::new();
    assert_eq!(
        commits(&store, || {
            store.start_run(&deferred_take, &run).unwrap();
        }),
        (0, 1),
        "start_run defers sync"
    );
    assert_eq!(
        commits(&store, || {
            store
                .append_message_for_request(&deferred_take, &user("prompt"))
                .unwrap();
        }),
        (0, 1),
        "append_message_for_request defers sync"
    );
    assert_eq!(
        commits(&store, || {
            store
                .append_message(&synced_take, &user("standalone"))
                .unwrap();
        }),
        (1, 0),
        "append_message syncs immediately"
    );

    let start = ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: "sha256:matrix".into(),
    };
    let mut call = None;
    assert_eq!(
        commits(&store, || {
            call = Some(store.model_call_sent(&run, &start).unwrap());
        }),
        (1, 0),
        "model_call_sent syncs immediately"
    );
    let done = ModelCallDone {
        usage: Usage::default(),
        stop: StopReason::EndTurn,
        cost_micro_usd: Some(5),
        served_by: None,
    };
    assert_eq!(
        commits(&store, || {
            store
                .model_call_completed(call.unwrap(), &done, Some(&assistant("reply")))
                .unwrap();
        }),
        (1, 0),
        "model_call_completed syncs immediately"
    );
    assert_eq!(
        commits(&store, || {
            store
                .end_run(
                    &run,
                    &RunOutcome::Finished {
                        stop: StopReason::EndTurn,
                    },
                )
                .unwrap();
        }),
        (1, 0),
        "end_run syncs immediately"
    );

    // One full short turn on a fresh store: 3 deferred pre-request writes, 3 synced writes.
    let fresh = memory();
    let take = fresh.create_take_for_request(&plain_take()).unwrap().id;
    let run = RunId::new();
    fresh.start_run(&take, &run).unwrap();
    fresh
        .append_message_for_request(&take, &user("hello"))
        .unwrap();
    let call = fresh.model_call_sent(&run, &start).unwrap();
    fresh
        .model_call_completed(call, &done, Some(&assistant("hi")))
        .unwrap();
    fresh
        .end_run(
            &run,
            &RunOutcome::Finished {
                stop: StopReason::EndTurn,
            },
        )
        .unwrap();
    assert_eq!(
        fresh.commit_counts(),
        CommitCounts {
            synced: 3,
            deferred: 3,
        }
    );
}

#[test]
fn a_power_cut_before_the_first_request_leaves_only_a_clean_prefix() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().join("recode.db");
    let store = open(&database);
    let existing = new_take(&store).id;
    let synced = wal(&database).len();

    let take = store.create_take_for_request(&plain_take()).unwrap().id;
    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    store
        .append_message_for_request(&take, &user("first prompt"))
        .unwrap();
    let written = wal(&database).len();
    assert!(
        written > synced,
        "deferred pre-request commits are in the log at once"
    );

    let mut seen = std::collections::BTreeSet::new();
    for kept in (synced..written).step_by(1000).chain([written]) {
        let survivor = after_power_cut(&database, kept, folder.path());
        assert!(
            survivor.find_take(&existing).unwrap().is_some(),
            "earlier synced take is gone at {kept} bytes"
        );
        let stage = match survivor.find_take(&take).unwrap() {
            None => {
                assert!(
                    survivor.run(&run).is_err(),
                    "orphan run without its take at {kept} bytes"
                );
                0u8
            }
            Some(saved) => {
                assert!(survivor.model_calls(&take).unwrap().is_empty());
                assert!(survivor.open_tool_calls(Some(&take)).unwrap().is_empty());
                let runs = survivor.runs(&take).unwrap();
                let messages = survivor.messages(&take).unwrap();
                match (runs.len(), messages.len()) {
                    (0, 0) => {
                        assert_eq!(saved.state, TakeState::Idle);
                        1
                    }
                    (1, 0) => {
                        assert_eq!(saved.state, TakeState::Error);
                        assert_eq!(runs[0].id, run);
                        assert_eq!(runs[0].state, RunState::Interrupted);
                        2
                    }
                    (1, 1) => {
                        assert_eq!(saved.state, TakeState::Error);
                        assert_eq!(runs[0].id, run);
                        assert_eq!(runs[0].state, RunState::Interrupted);
                        assert_eq!(texts(&messages), ["first prompt"]);
                        3
                    }
                    other => panic!("unexpected prefix state {other:?} at {kept} bytes"),
                }
            }
        };
        seen.insert(stage);
    }
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), [0, 1, 2, 3]);
}

#[test]
fn model_call_sent_syncs_the_deferred_take_run_and_user_message() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().join("recode.db");
    let store = open(&database);

    let take = store.create_take_for_request(&plain_take()).unwrap().id;
    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    store
        .append_message_for_request(&take, &user("hello"))
        .unwrap();
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 0,
            deferred: 3,
        }
    );

    let start = ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: "sha256:first".into(),
    };
    let call = store.model_call_sent(&run, &start).unwrap();
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 1,
            deferred: 3,
        }
    );
    let synced = wal(&database).len();

    let survivor = after_power_cut(&database, synced, folder.path());
    assert_eq!(survivor.take(&take).unwrap().state, TakeState::Error);
    let runs = survivor.runs(&take).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, run);
    assert_eq!(runs[0].state, RunState::Interrupted);
    assert_eq!(texts(&survivor.messages(&take).unwrap()), ["hello"]);
    let calls = survivor.model_calls(&take).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, call);
    assert_eq!(calls[0].state, ModelCallState::Lost);
}

#[test]
fn end_run_syncs_the_deferred_take_run_and_message_without_a_model_call() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().join("recode.db");
    let store = open(&database);

    let take = store.create_take_for_request(&plain_take()).unwrap().id;
    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    store
        .append_message_for_request(&take, &user("stopped before send"))
        .unwrap();
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 0,
            deferred: 3,
        }
    );

    store
        .end_run(
            &run,
            &RunOutcome::Failed {
                code: "cancelled".into(),
                message: "stopped before first request".into(),
            },
        )
        .unwrap();
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 1,
            deferred: 3,
        }
    );
    let synced = wal(&database).len();

    let survivor = after_power_cut(&database, synced, folder.path());
    assert_eq!(survivor.take(&take).unwrap().state, TakeState::Error);
    let runs = survivor.runs(&take).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, run);
    assert_eq!(runs[0].state, RunState::Failed);
    assert_eq!(runs[0].error_code.as_deref(), Some("cancelled"));
    assert_eq!(
        texts(&survivor.messages(&take).unwrap()),
        ["stopped before send"]
    );
    assert!(survivor.model_calls(&take).unwrap().is_empty());
}

#[test]
fn synced_create_take_and_append_message_survive_without_a_following_write() {
    let folder = tempfile::tempdir().unwrap();
    let database = folder.path().join("recode.db");
    let store = open(&database);

    let mut take = None;
    assert_eq!(
        commits(&store, || {
            take = Some(store.create_take(&plain_take()).unwrap().id);
        }),
        (1, 0)
    );
    let take = take.unwrap();
    let synced_take = wal(&database).len();

    let survivor = after_power_cut(&database, synced_take, folder.path());
    assert_eq!(survivor.take(&take).unwrap().state, TakeState::Idle);
    assert!(survivor.messages(&take).unwrap().is_empty());

    assert_eq!(
        commits(&store, || {
            store
                .append_message(&take, &user("saved immediately"))
                .unwrap();
        }),
        (1, 0)
    );
    let synced_message = wal(&database).len();
    assert!(synced_message > synced_take);

    let survivor = after_power_cut(&database, synced_message, folder.path());
    assert_eq!(
        texts(&survivor.messages(&take).unwrap()),
        ["saved immediately"]
    );
}
