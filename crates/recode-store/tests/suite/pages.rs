//! Reading a take's history on from where the last reading stopped.

use crate::common::*;
use recode_core::{Channel, MessageKind, RunId, StopReason, TakeId};
use recode_store::{ModelCallStart, RunOutcome, Store};

/// A run with this many model calls.
fn run(store: &Store, take: &TakeId, calls: usize) -> RunId {
    let run = RunId::new();
    store.start_run(take, &run).unwrap();
    for step in 0..calls {
        let start = ModelCallStart {
            channel: Channel::Main,
            model: model(),
            request_hash: format!("{run}-{step}"),
        };
        store.model_call_sent(&run, &start).unwrap();
    }
    let outcome = RunOutcome::Finished {
        stop: StopReason::EndTurn,
    };
    store.end_run(&run, &outcome).unwrap();
    run
}

fn runs(store: &Store, take: &TakeId, how_many: usize) -> Vec<RunId> {
    (0..how_many).map(|_| run(store, take, 0)).collect()
}

#[test]
fn runs_are_read_on_from_where_the_last_reading_stopped() {
    let store = memory();
    let (take, other) = (new_take(&store).id, new_take(&store).id);
    let written = runs(&store, &take, 5);
    runs(&store, &other, 2);
    let mut read = Vec::new();
    let mut last = 0;
    loop {
        let page = store.runs_after(&take, last, 2).unwrap();
        assert!(page.len() <= 2);
        let Some(end) = page.last() else { break };
        last = end.seq;
        read.extend(page);
    }
    assert_eq!(read, store.runs(&take).unwrap());
    let ids: Vec<RunId> = read.into_iter().map(|run| run.id).collect();
    assert_eq!(ids, written);
}

#[test]
fn the_model_calls_of_one_run_are_those_of_that_run() {
    let store = memory();
    let take = new_take(&store).id;
    let two = [run(&store, &take, 1), run(&store, &take, 3)];
    let first = store.model_calls_of(&two[0]).unwrap();
    let second = store.model_calls_of(&two[1]).unwrap();
    let steps: Vec<u64> = second.iter().map(|call| call.step).collect();
    assert_eq!((first.len(), steps), (1, vec![1, 2, 3]));
    let all: Vec<_> = first.into_iter().chain(second).collect();
    assert_eq!(all, store.model_calls(&take).unwrap());
    assert!(store.model_calls_of(&RunId::new()).unwrap().is_empty());
}

#[test]
fn a_message_is_known_without_being_read() {
    let store = memory();
    let take = new_take(&store).id;
    let messages = [user("go"), assistant("yes"), summary("so far")];
    for message in &messages {
        store.append_message(&take, message).unwrap();
    }
    let marks = store.marks_after(&take, 0, 10).unwrap();
    let stored = store.messages_after(&take, 0, 10).unwrap();
    assert_eq!(marks.len(), stored.len());
    for (mark, stored) in marks.iter().zip(&stored) {
        assert_eq!(mark.seq, stored.seq);
        assert_eq!(mark.id, stored.message.id);
        assert_eq!(mark.created_ms, stored.message.meta.created_ms);
    }
    let told: Vec<(bool, &str)> = marks
        .iter()
        .map(|mark| (mark.is_user, mark.kind.as_str()))
        .collect();
    let summary = serde_json::to_value(MessageKind::BounceSummary).unwrap();
    let expected = [
        (true, "normal"),
        (false, "normal"),
        (true, summary.as_str().unwrap()),
    ];
    assert_eq!(told, expected);
    assert_eq!(store.marks_after(&take, 1, 1).unwrap(), marks[1..2]);
    assert!(store.marks_after(&take, 3, 10).unwrap().is_empty());
}
