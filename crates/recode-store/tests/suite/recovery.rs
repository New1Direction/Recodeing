//! Recovery when many processes died at once. What one of them leaves is in `journal`.

use crate::common::*;
use recode_core::{Channel, Effect, RunId};
use recode_store::{ModelCallStart, ModelCallState, Store, ToolIntent};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::Path;

/// A run with a request that is out and a tool call without a result.
fn at_work(store: &Store) -> RunId {
    let (take, run) = (new_take(store).id, RunId::new());
    store.start_run(&take, &run).unwrap();
    let start = ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: "h".into(),
    };
    store.model_call_sent(&run, &start).unwrap();
    let intent = ToolIntent {
        call_id: "c1".into(),
        tool: "execute_command".into(),
        input_hash: "h".into(),
        effect: Effect::NonIdempotentEffect,
    };
    store.tool_intent(&run, &intent).unwrap();
    run
}

fn died_at_work(path: &Path, runs: usize) -> Vec<RunId> {
    let doomed = open(path);
    (0..runs).map(|_| at_work(&doomed)).collect()
}

#[test]
fn the_work_of_every_process_that_died_is_found_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let left: Vec<RunId> = [1, 3, 1, 2, 1]
        .into_iter()
        .flat_map(|runs| died_at_work(&path, runs))
        .collect();
    let alive = open(&path);
    let busy = at_work(&alive);

    let found = alive.recover().unwrap();
    let left: BTreeSet<&str> = left.iter().map(RunId::as_str).collect();
    let runs: Vec<&str> = found
        .interrupted_runs
        .iter()
        .map(|run| run.id.as_str())
        .collect();
    let calls: Vec<&str> = found
        .lost_calls
        .iter()
        .map(|call| call.run.as_str())
        .collect();
    let tools: Vec<&str> = found
        .open_tool_calls
        .iter()
        .map(|tool| tool.run.as_str())
        .collect();
    for each in [runs, calls, tools] {
        assert_eq!(each.len(), left.len(), "{each:?}");
        assert_eq!(each.into_iter().collect::<BTreeSet<_>>(), left);
    }
    assert!(alive.recover().unwrap().is_clean());
    assert_eq!(alive.run(&busy).unwrap().ended_ms, None);
}

/// Such as that of a newer version, which is at work in another window. It is not this one's to read.
#[test]
fn work_of_the_living_that_cannot_be_read_does_not_stop_the_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let left = died_at_work(&path, 1);
    let newer = open(&path);
    let busy = at_work(&newer);
    let raw = Connection::open(&path).unwrap();
    let odd = raw.execute(
        "UPDATE model_calls SET channel = 'of the future' WHERE run_id = ?1",
        [busy.as_str()],
    );
    assert_eq!(odd.unwrap(), 1);

    let found = open(&path).recover().unwrap();
    assert_eq!(found.interrupted_runs.len(), 1);
    assert_eq!(found.interrupted_runs[0].id, left[0]);
    assert_eq!(found.lost_calls[0].state, ModelCallState::Lost);
}
