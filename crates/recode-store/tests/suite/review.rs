//! Tests added by an independent review: hostile imports, malformed ids, bounce edge cases,
//! recovery when one file has two names, and input nobody should type.

use crate::common::*;
use recode_core::{
    Block, Channel, Coded, Message, MessageId, Part, RunId, StopReason, TakeId, Usage,
};
use recode_store::{
    ImportMode, Include, MAX_QUERY_TERMS, ModelCallDone, ModelCallStart, ModelCallState, ReelPage,
    ReelQuery, Store, StoreError, TakeKind, Totals,
};
use serde_json::{Value, json};
use std::sync::Barrier;

fn request(hash: &str) -> ModelCallStart {
    ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: hash.to_string(),
    }
}

fn done(usage: Usage, cost_micro_usd: Option<u64>) -> ModelCallDone {
    ModelCallDone {
        usage,
        stop: StopReason::EndTurn,
        cost_micro_usd,
        served_by: None,
    }
}

/// Every take in the store, whatever its kind and wherever it is filed.
fn everything() -> ReelQuery {
    ReelQuery {
        shelved: Include::Any,
        held: Include::Any,
        any_kind: true,
        ..ReelQuery::default()
    }
}

/// An id as it would arrive from a file or a socket: serde does not check its form.
fn raw_take_id(text: &str) -> TakeId {
    serde_json::from_value(json!(text)).unwrap()
}

fn raw_message_id(text: &str) -> MessageId {
    serde_json::from_value(json!(text)).unwrap()
}

/// The export of a small child take, as a JSON value a test can damage.
fn child_export() -> Value {
    let store = memory();
    let parent = new_take(&store);
    let origin = store.append_message(&parent.id, &user("go")).unwrap();
    let take = store
        .create_take(&plain_take().with_title("Heron survey").child_of(
            TakeKind::Splice,
            parent.id.clone(),
            Some(origin.message.id.clone()),
        ))
        .unwrap();
    store
        .append_message(&take.id, &user("count the herons"))
        .unwrap();
    store
        .append_message(&take.id, &assistant("seven herons"))
        .unwrap();
    serde_json::from_str(&store.export_json(&take.id).unwrap()).unwrap()
}

// -------------------------------------------------------------------------------------------
// Ids from outside
// -------------------------------------------------------------------------------------------

#[test]
fn an_import_whose_ids_are_not_ids_is_refused() {
    let good = child_export();
    let valid_take = good["take"]["id"].as_str().unwrap().to_string();
    let valid_message = good["messages"][0]["message"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let cases: Vec<(&str, String)> = vec![
        // A path, where a caller would go on to make `takes/<id>/`.
        ("/take/id", "tk_../../../../etc/passwd".to_string()),
        ("/take/id", String::new()),
        ("/take/id", "x".to_string()),
        // The right letters in the wrong case: no lookup by the parsed id would find the row.
        ("/take/id", valid_take.to_ascii_uppercase()),
        ("/take/id", format!(" {valid_take}")),
        ("/take/id", valid_message.clone()),
        ("/take/parent/take", "nope".to_string()),
        ("/take/parent/message", valid_take.clone()),
        ("/messages/0/message/id", "msg_BAD".to_string()),
        ("/messages/1/message/id", format!("{valid_message}\n")),
        ("/messages/1/message/id", valid_message.to_ascii_uppercase()),
    ];
    for (pointer, value) in cases {
        let mut doc = good.clone();
        *doc.pointer_mut(pointer).unwrap() = json!(value);
        let text = doc.to_string();

        for mode in [ImportMode::KeepId, ImportMode::NewId] {
            let target = memory();
            let error = match target.import_json(&text, mode) {
                Err(error) => error,
                Ok(take) => panic!("{pointer} = {value:?} was imported as take `{}`", take.id),
            };
            assert_eq!(error.code(), "bad_export", "{pointer} = {value:?}: {error}");
            // Nothing was stored, and the reel and the index still read.
            assert!(
                target
                    .reel(&everything(), &ReelPage::default())
                    .unwrap()
                    .is_empty()
            );
            assert!(
                target
                    .search("herons shelved:any held:any kind:any", 10)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    // The undamaged document goes in, and everything about it reads back.
    let target = memory();
    let imported = target
        .import_json(&good.to_string(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(imported.id.as_str(), valid_take);
    assert_eq!(
        target
            .reel(&everything(), &ReelPage::default())
            .unwrap()
            .len(),
        1
    );
    let found = target.search("herons", 10).unwrap();
    assert_eq!(found.len(), 1);
    assert!(found[0].snippet.as_ref().unwrap().message.is_some());
}

#[test]
fn a_take_with_a_malformed_id_is_refused_before_it_is_stored() {
    let store = memory();
    let good = new_take(&store);

    for text in ["tk_not-a-ulid", "", "TK_00000000000000000000000000", "tk_"] {
        let error = store
            .create_take(&plain_take().with_id(raw_take_id(text)))
            .unwrap_err();
        assert_eq!(error.code(), "bad_take", "{text:?}: {error}");
    }
    // A child that names a parent message whose id is not an id.
    let stray = plain_take().child_of(
        TakeKind::Overdub,
        good.id.clone(),
        Some(raw_message_id("msg_1")),
    );
    assert!(store.create_take(&stray).is_err());

    // The reel still lists what is there: one bad row would make every listing fail.
    let listed = store.reel(&everything(), &ReelPage::default()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].take.id, good.id);
    assert_eq!(store.count(&everything()).unwrap(), 1);
}

#[test]
fn a_message_with_a_malformed_id_is_refused_before_it_is_stored() {
    let store = memory();
    let take = new_take(&store);

    for text in ["msg_1", "", "MSG_00000000000000000000000000", "tk_x"] {
        let mut message = user("a heron on the weir");
        message.id = raw_message_id(text);
        let error = store.append_message(&take.id, &message).unwrap_err();
        assert_eq!(error.code(), "bad_message", "{text:?}: {error}");
        assert!(!error.retryable());

        // A batch holding one such message stores none of it.
        let batch = [user("a good heron"), message.clone()];
        let error = store.append_messages(&take.id, &batch).unwrap_err();
        assert_eq!(error.code(), "bad_message", "{text:?}");

        // Nor can it arrive as a model's reply; the call stays open and nothing is counted.
        let run = RunId::new();
        store.start_run(&take.id, &run).unwrap();
        let call = store.model_call_sent(&run, &request("h")).unwrap();
        let mut reply = assistant("a heron in reply");
        reply.id = raw_message_id(text);
        let error = store
            .model_call_completed(call, &done(Usage::default(), Some(5)), Some(&reply))
            .unwrap_err();
        assert_eq!(error.code(), "bad_message", "{text:?}");
        assert_eq!(
            store.model_call(call).unwrap().state,
            ModelCallState::Sent,
            "the failed write left the call as it was"
        );
        store
            .model_call_completed(call, &done(Usage::default(), Some(0)), None)
            .unwrap();
        store
            .end_run(
                &run,
                &recode_store::RunOutcome::Finished {
                    stop: StopReason::EndTurn,
                },
            )
            .unwrap();
    }

    assert!(store.messages(&take.id).unwrap().is_empty());
    assert_eq!(store.take(&take.id).unwrap().message_count, 0);
    // Search reads every hit's message id; it must not trip over one that should not be there.
    assert!(store.search("heron", 10).unwrap().is_empty());
    assert!(!store.model_calls(&take.id).unwrap().is_empty());
}

#[test]
fn a_run_with_a_malformed_id_is_not_journaled() {
    let store = memory();
    let take = new_take(&store);
    let run: RunId = serde_json::from_value(json!("run_../x")).unwrap();
    assert!(store.start_run(&take.id, &run).is_err());
    assert!(store.runs(&take.id).unwrap().is_empty());
    assert_eq!(
        store.take(&take.id).unwrap().state,
        recode_store::TakeState::Idle
    );
    // The take is still free to be driven.
    store.start_run(&take.id, &RunId::new()).unwrap();
}

// -------------------------------------------------------------------------------------------
// Bounce
// -------------------------------------------------------------------------------------------

#[test]
fn a_later_bounce_replaces_the_earlier_summary_even_when_it_keeps_older_messages() {
    let store = memory();
    let take = new_take(&store);
    for text in ["one", "two", "three"] {
        store.append_message(&take.id, &user(text)).unwrap();
    }
    // Keep message 3 word for word; summarize 1 and 2.
    let first = store
        .bounce(&take.id, &summary("first summary"), Some(3), None, None)
        .unwrap();
    assert_eq!((first.from_seq, first.summary_seq), (3, 4));
    store.append_message(&take.id, &user("five")).unwrap();
    assert_eq!(
        texts(&store.context(&take.id).unwrap()),
        ["first summary", "three", "five"]
    );

    // Bounce again, still keeping message 3 word for word. The new summary was written from a
    // context that began with the old one, so it stands in for it: the model must not be shown
    // the old summary again, least of all in the middle of the messages that followed it.
    let second = store
        .bounce(&take.id, &summary("second summary"), Some(3), None, None)
        .unwrap();
    assert_eq!((second.from_seq, second.summary_seq), (3, 6));
    let context = store.context(&take.id).unwrap();
    assert_eq!(texts(&context), ["second summary", "three", "five"]);
    assert_eq!(seqs(&context), [6, 3, 5]);

    store.append_message(&take.id, &user("seven")).unwrap();
    assert_eq!(seqs(&store.context(&take.id).unwrap()), [6, 3, 5, 7]);

    // Keeping from the old summary's own position does not bring it back either.
    let third = store
        .bounce(&take.id, &summary("third summary"), Some(4), None, None)
        .unwrap();
    assert_eq!((third.from_seq, third.summary_seq), (4, 8));
    assert_eq!(
        texts(&store.context(&take.id).unwrap()),
        ["third summary", "five", "seven"]
    );

    // The history still holds every summary, in order.
    assert_eq!(
        texts(&store.messages(&take.id).unwrap()),
        [
            "one",
            "two",
            "three",
            "first summary",
            "five",
            "second summary",
            "seven",
            "third summary"
        ]
    );

    // An alt take and an imported copy see the same context as the take they came from.
    let last = store.last_message(&take.id).unwrap().unwrap();
    let alt = store.alt_take(&take.id, &last.message.id, None).unwrap();
    assert_eq!(
        store.context(&alt.id).unwrap(),
        store.context(&take.id).unwrap()
    );
    let target = memory();
    target
        .import_take(&store.export_take(&take.id).unwrap(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(
        target.context(&take.id).unwrap(),
        store.context(&take.id).unwrap()
    );
}

#[test]
fn a_bounce_whose_summary_is_already_stored_changes_nothing() {
    let store = memory();
    let take = new_take(&store);
    store.append_message(&take.id, &user("one")).unwrap();
    let recap = summary("recap");
    store.bounce(&take.id, &recap, None, None, None).unwrap();
    let before = store.take(&take.id).unwrap();

    let error = store
        .bounce(&take.id, &recap, None, None, None)
        .unwrap_err();
    assert_eq!(error.code(), "duplicate_message");
    assert_eq!(store.take(&take.id).unwrap(), before);
    assert_eq!(store.bounces(&take.id).unwrap().len(), 1);
    assert_eq!(store.messages(&take.id).unwrap().len(), 2);
}

// -------------------------------------------------------------------------------------------
// Journal
// -------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn recovery_knows_a_live_store_that_opened_the_file_under_another_name() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("recode.db");
    let link = dir.path().join("link.db");
    let busy = open(&real);
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let take = new_take(&busy);
    let run = RunId::new();
    busy.start_run(&take.id, &run).unwrap();
    let in_flight = busy.model_call_sent(&run, &request("h")).unwrap();

    // Another process reaches the same file through a symlink. The first process is alive and
    // mid-request: its work must not be declared lost.
    let newcomer = open(&link);
    assert_eq!(newcomer.take(&take.id).unwrap().id, take.id);
    let recovery = newcomer.recover().unwrap();
    assert!(recovery.is_clean(), "{recovery:?}");
    assert_eq!(
        busy.model_call(in_flight).unwrap().state,
        ModelCallState::Sent
    );
    assert_eq!(
        newcomer
            .start_run(&take.id, &RunId::new())
            .unwrap_err()
            .code(),
        "take_busy"
    );

    // And the other way round.
    let other = new_take(&newcomer);
    let other_run = RunId::new();
    newcomer.start_run(&other.id, &other_run).unwrap();
    assert!(busy.recover().unwrap().is_clean());
    assert_eq!(
        busy.run(&other_run).unwrap().state,
        recode_store::RunState::Running
    );

    // The first process finishes normally.
    busy.model_call_completed(in_flight, &done(Usage::default(), Some(7)), None)
        .unwrap();

    // Once the store that came in through the symlink is gone, its run is found abandoned.
    drop(newcomer);
    let recovery = busy.recover().unwrap();
    assert_eq!(recovery.interrupted_runs.len(), 1);
    assert_eq!(recovery.interrupted_runs[0].id, other_run);
}

#[test]
fn a_reply_that_cannot_be_stored_leaves_the_call_open_and_the_totals_alone() {
    let store = memory();
    let take = new_take(&store);
    let already = store.append_message(&take.id, &user("hello")).unwrap();
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    let call = store.model_call_sent(&run, &request("h")).unwrap();

    // The reply reuses an id the take already holds, so the append fails.
    let mut reply = assistant("hi");
    reply.id = already.message.id.clone();
    let usage = Usage {
        input: Some(10),
        output: Some(2),
        ..Usage::default()
    };
    let error = store
        .model_call_completed(call, &done(usage, Some(99)), Some(&reply))
        .unwrap_err();
    assert_eq!(error.code(), "duplicate_message");

    // All or nothing: no usage was added and the call can still be closed properly.
    assert_eq!(store.model_call(call).unwrap().state, ModelCallState::Sent);
    assert_eq!(store.take(&take.id).unwrap().totals, Totals::default());
    assert_eq!(store.messages(&take.id).unwrap().len(), 1);
    let stored = store
        .model_call_completed(call, &done(usage, Some(99)), Some(&assistant("hi")))
        .unwrap()
        .unwrap();
    assert_eq!(stored.seq, 2);
    assert_eq!(
        store.take(&take.id).unwrap().totals.cost_micro_usd(),
        Some(99)
    );
}

#[test]
fn totals_that_would_overflow_are_an_error_never_a_wrong_number() {
    let store = memory();
    let take = new_take(&store);
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    let largest = i64::MAX as u64;

    // A count the database cannot hold is refused outright.
    let call = store.model_call_sent(&run, &request("a")).unwrap();
    let too_big = Usage {
        input: Some(largest + 1),
        ..Usage::default()
    };
    assert!(
        store
            .model_call_completed(call, &done(too_big, Some(1)), None)
            .is_err()
    );
    assert_eq!(store.model_call(call).unwrap().state, ModelCallState::Sent);
    assert_eq!(store.take(&take.id).unwrap().totals, Totals::default());

    // The largest count it can hold is stored exactly.
    let at_limit = Usage {
        input: Some(largest),
        ..Usage::default()
    };
    store
        .model_call_completed(call, &done(at_limit, Some(largest)), None)
        .unwrap();
    let totals = store.take(&take.id).unwrap().totals;
    assert_eq!(totals.usage.input, Some(largest));
    assert_eq!(totals.cost_micro_usd(), Some(largest));

    // One more token does not fit. The request is refused; the total does not wrap or round.
    let call = store.model_call_sent(&run, &request("b")).unwrap();
    let one_more = Usage {
        input: Some(1),
        ..Usage::default()
    };
    assert!(
        store
            .model_call_completed(call, &done(one_more, Some(1)), None)
            .is_err()
    );
    assert_eq!(store.take(&take.id).unwrap().totals, totals);
    assert_eq!(store.model_call(call).unwrap().state, ModelCallState::Sent);
}

#[test]
fn two_processes_starting_a_run_on_one_take_at_once_get_one_run() {
    const ROUNDS: usize = 15;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let stores = [open(&path), open(&path), open(&path)];

    for round in 0..ROUNDS {
        let take = new_take(&stores[0]);
        let barrier = Barrier::new(stores.len());
        let results: Vec<Result<RunId, StoreError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = stores
                .iter()
                .map(|store| {
                    let (take, barrier) = (&take.id, &barrier);
                    scope.spawn(move || {
                        let run = RunId::new();
                        barrier.wait();
                        store.start_run(take, &run).map(|_| run)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });

        let winners: Vec<&RunId> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(winners.len(), 1, "round {round}: {results:?}");
        for result in &results {
            if let Err(error) = result {
                assert_eq!(error.code(), "take_busy", "round {round}");
            }
        }
        let runs = stores[2].runs(&take.id).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(&runs[0].id, winners[0]);
        assert_eq!(runs[0].seq, 1);
    }
}

// -------------------------------------------------------------------------------------------
// Search input
// -------------------------------------------------------------------------------------------

/// A search may find nothing or be refused by the query parser. It may not fail in the database.
#[track_caller]
fn search_is_well_behaved(store: &Store, query: &str) {
    match store.search(query, 10) {
        Ok(_) | Err(StoreError::Query(_)) => {}
        Err(other) => panic!("search for {query:?} failed in the database: {other:?}"),
    }
}

#[test]
fn text_nobody_should_type_is_still_only_a_search() {
    let store = memory();
    let take = store
        .create_take(&plain_take().with_title("Needle hunt"))
        .unwrap();
    store
        .append_message(&take.id, &user("a needle in the hay, caf\u{e9} and all"))
        .unwrap();

    for query in [
        "nee\0dle",
        "\0",
        "needle\0",
        "\0needle",
        "\"a\0b\"",
        "needle \"\0\"",
        "\u{345}",
        "\u{345}*",
        "a\u{301}",
        "\u{feff}needle",
        "\u{202e}needle",
        "needle \u{1}x",
        "\"\u{2}x\"",
        "\u{1f4a5}",
        "\u{ff4e}\u{ff45}\u{ff45}\u{ff44}\u{ff4c}\u{ff45}",
        "x\0*",
        "dir:\"/w\0\"",
        "repo:a\0b",
        "tag:a\0b",
        "id:\0",
        "after:\0",
    ] {
        search_is_well_behaved(&store, query);
    }
    // A NUL is not a letter. Like any other punctuation it separates words, so what is around
    // it is looked for as words next to each other.
    assert_eq!(store.search("needle\0", 10).unwrap().len(), 1);
    assert_eq!(store.search("\0needle", 10).unwrap().len(), 1);
    assert_eq!(store.search("in\0the", 10).unwrap().len(), 1);
    assert!(store.search("needle\0zebra", 10).unwrap().is_empty());
}

#[test]
fn random_queries_never_fail_in_the_database() {
    let store = memory();
    for (title, text) in [
        ("Fix the retry loop", "the retry loop never backs off"),
        ("Parser notes", "tag:bug is \"quoted\" text with a * star"),
    ] {
        let take = store
            .create_take(&plain_take().with_title(title).with_tags(["bug"]))
            .unwrap();
        store.append_message(&take.id, &user(text)).unwrap();
    }

    let pieces = [
        "retry",
        "loop",
        "tag",
        "repo",
        "dir",
        "gain",
        "state",
        "kind",
        "id",
        "parent",
        "pinned",
        "shelved",
        "held",
        "after",
        "before",
        "label",
        ":",
        ":",
        "\"",
        "\"",
        "*",
        " ",
        " ",
        "/",
        "-",
        "+",
        "(",
        ")",
        "^",
        "{",
        "}",
        "'",
        ";",
        ",",
        ".",
        "\\",
        "%",
        "_",
        "\0",
        "\n",
        "\t",
        "\u{301}",
        "\u{e9}",
        "\u{1f3b5}",
        "7d",
        "2026-11-10",
        "T25:99",
        "yes",
        "no",
        "any",
        "hot",
        "tk_",
        "000",
        "zz",
        "AND",
        "OR",
        "NOT",
        "NEAR",
        "bug",
    ];
    // A fixed linear congruential generator: the same queries on every run.
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = |bound: usize| -> usize {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) as usize) % bound
    };
    let (mut parsed, mut refused) = (0, 0);
    for _ in 0..3_000 {
        let length = 1 + next(7);
        let query: String = (0..length).map(|_| pieces[next(pieces.len())]).collect();
        match store.search(&query, 5) {
            Ok(_) => parsed += 1,
            Err(StoreError::Query(_)) => refused += 1,
            Err(other) => panic!("search for {query:?} failed in the database: {other:?}"),
        }
    }
    // The generator really did exercise both outcomes.
    assert!(
        parsed > 100 && refused > 100,
        "{parsed} parsed, {refused} refused"
    );
}

#[test]
fn path_filters_compare_text_and_know_no_wildcards() {
    let store = memory();
    let plain = store
        .create_take(&recode_store::NewTake::new(
            "/w/app",
            "/w/app",
            recode_core::Gain::Warm,
            model(),
        ))
        .unwrap();
    let odd = store
        .create_take(&recode_store::NewTake::new(
            "/w/100%_done/a'b",
            "/w/100%_done",
            recode_core::Gain::Warm,
            model(),
        ))
        .unwrap();
    let found = |query: &str| -> Vec<TakeId> {
        let mut ids: Vec<TakeId> = store
            .search(query, 10)
            .unwrap()
            .into_iter()
            .map(|entry| entry.take.id)
            .collect();
        ids.sort();
        ids
    };
    let none: Vec<TakeId> = Vec::new();

    // `%` and `_` are ordinary characters, not "anything".
    assert_eq!(found("repo:%"), none);
    assert_eq!(found("repo:a_p"), none);
    assert_eq!(found("repo:_pp"), none);
    assert_eq!(found("dir:/w/a%"), none);
    assert_eq!(found("dir:/%"), none);
    assert_eq!(found("dir:/w/a_p"), none);
    assert_eq!(found("repo:100%_done"), vec![odd.id.clone()]);
    assert_eq!(found("repo:100%xdone"), none);
    assert_eq!(found("dir:/w/100%_done"), vec![odd.id.clone()]);
    assert_eq!(found("dir:a'b"), vec![odd.id.clone()]);
    assert_eq!(found("dir:\"a'b\""), vec![odd.id.clone()]);
    assert_eq!(found("repo:app"), vec![plain.id.clone()]);
    // Nothing typed here is SQL.
    assert_eq!(found("dir:\"/w/app' OR '1'='1\""), none);
    assert_eq!(found("repo:\"app\\\""), none);
    assert_eq!(store.count(&everything()).unwrap(), 2);
}

// -------------------------------------------------------------------------------------------
// Export and import
// -------------------------------------------------------------------------------------------

#[test]
fn an_import_with_numbers_the_database_cannot_hold_is_a_bad_export() {
    let good = child_export();
    let huge = json!(u64::MAX);
    for pointer in [
        "/take/created_ms",
        "/take/updated_ms",
        "/take/totals/unpriced_calls",
        "/take/totals/known_cost_micro_usd",
        "/take/totals/usage/input",
        "/take/totals/usage/reasoning",
        "/messages/0/message/meta/created_ms",
    ] {
        let mut doc = good.clone();
        // Create the field when the export left it out as unknown.
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        doc.pointer_mut(parent).unwrap()[key] = huge.clone();
        let target = memory();
        let error = target
            .import_json(&doc.to_string(), ImportMode::KeepId)
            .unwrap_err();
        assert_eq!(error.code(), "bad_export", "{pointer}: {error}");
        assert_eq!(target.count(&everything()).unwrap(), 0, "{pointer}");
    }

    let mut doc = good.clone();
    doc["take"]["hold"] = json!({"until": "time", "ms": u64::MAX});
    let target = memory();
    let error = target
        .import_json(&doc.to_string(), ImportMode::KeepId)
        .unwrap_err();
    assert_eq!(error.code(), "bad_export", "{error}");

    let mut doc = good.clone();
    doc["bounces"] = json!([
        {"n": 1, "from_seq": 1, "summary_seq": 2, "created_ms": u64::MAX}
    ]);
    let error = memory()
        .import_json(&doc.to_string(), ImportMode::KeepId)
        .unwrap_err();
    assert_eq!(error.code(), "bad_export", "{error}");

    // The largest values that do fit go in and come back out unchanged.
    let largest = i64::MAX as u64;
    let mut doc = good;
    doc["take"]["created_ms"] = json!(largest);
    doc["take"]["updated_ms"] = json!(largest);
    doc["take"]["totals"]["usage"]["input"] = json!(largest);
    let target = memory();
    let imported = target
        .import_json(&doc.to_string(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(imported.created_ms, largest);
    let again: Value = serde_json::from_str(&target.export_json(&imported.id).unwrap()).unwrap();
    assert_eq!(again, doc);
}

#[test]
fn a_deeply_nested_import_is_refused_without_overflowing_the_stack() {
    let mut doc = child_export();
    let depth = 5_000;
    let nested = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let text = doc.to_string().replacen(
        "\"count the herons\"",
        &format!("\"x\"}}, {{\"type\": \"opaque\", \"family\": \"x\", \"raw\": {nested}"),
        1,
    );
    assert_ne!(text, doc.to_string(), "the document was changed");
    let error = memory().import_json(&text, ImportMode::KeepId).unwrap_err();
    assert_eq!(error.code(), "bad_export", "{error}");

    // A long flat document is fine: size alone is not the problem.
    let blocks: Vec<Value> = (0..2_000)
        .map(|n| json!({"type": "text", "text": format!("block {n}")}))
        .collect();
    doc["messages"][0]["message"]["blocks"] = json!(blocks);
    doc["messages"][0]["index"] = json!("none");
    let target = memory();
    let imported = target
        .import_json(&doc.to_string(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(
        target.messages(&imported.id).unwrap()[0]
            .message
            .blocks
            .len(),
        2_000
    );
}

#[test]
fn markdown_keeps_every_tool_line_and_heading_on_one_line() {
    let store = memory();
    let take = store
        .create_take(&plain_take().with_title("Line\nbreaks\tin a | title"))
        .unwrap();
    let mut reply = Message::assistant(vec![
        Block::ToolCall {
            id: "c1\n\n## 99. You \u{b7} forged".into(),
            name: "read_file\n# Forged heading".into(),
            input: json!({"path": "a\nb"}),
        },
        Block::Image {
            source: recode_core::ImageSource::Url {
                url: "https://example.com/a.png\n\n## 98. You".into(),
            },
        },
        Block::Document {
            media_type: "application/pdf\n## 97. You".into(),
            data: "JVBERi0=".into(),
            name: Some("spec.pdf\n## 96. You".into()),
        },
        Block::Opaque {
            family: "anthropic\n## 95. You".into(),
            raw: json!({}),
        },
    ]);
    reply.origin = Some(recode_core::Origin {
        family: "mock".into(),
        model: "mock-1\n\n## 94. You".into(),
        wire: json!([]),
    });
    store.append_message(&take.id, &reply).unwrap();
    store
        .append_message(
            &take.id,
            &Message::tool_results(vec![Block::ToolResult {
                call_id: "c1\n\n## 93. You".into(),
                is_error: false,
                parts: vec![
                    Part::text("line one\nline two"),
                    Part::Image {
                        source: recode_core::ImageSource::Base64 {
                            media_type: "image/png\n## 92. You".into(),
                            data: "iVBORw0KGgo=".into(),
                        },
                    },
                ],
            }]),
        )
        .unwrap();

    let markdown = store.export_markdown(&take.id).unwrap();
    // Two messages, two headings. Nothing that came from a model or a file name starts a line
    // of its own, so none of it can pass for a heading.
    let headings: Vec<&str> = markdown
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect();
    assert_eq!(headings.len(), 3, "{markdown}");
    assert_eq!(headings[0], "# Line breaks in a | title");
    assert!(headings[1].starts_with("## 1. Assistant (mock-1 ## 94. You)"));
    assert!(headings[2].starts_with("## 2. Tool results"));
    assert_eq!(
        markdown
            .lines()
            .filter(|line| line.starts_with("- **Tool "))
            .count(),
        2,
        "{markdown}"
    );
    assert!(markdown.contains("- **Tool call** `read_file # Forged heading` (`c1 ## 99. You"));
    assert!(markdown.contains("\n*[image: https://example.com/a.png ## 98. You]*\n"));
    assert!(
        markdown.contains("\n*[document: spec.pdf ## 96. You (application/pdf ## 97. You)]*\n")
    );
    assert!(markdown.contains("\n*[anthropic ## 95. You block not shown]*\n"));
    assert!(markdown.contains("- **Tool result** for `c1 ## 93. You`: ok, 17 characters, 1 image"));
}

#[test]
fn a_search_of_many_words_is_answered_or_refused_but_never_breaks() {
    let store = memory();
    let take = new_take(&store);
    let words: Vec<String> = (0..1_500).map(|n| format!("word{n}")).collect();
    store
        .append_message(&take.id, &user(&words.join(" ")))
        .unwrap();

    // Someone pastes a page of text into the search box.
    for count in [2, 16, MAX_QUERY_TERMS, MAX_QUERY_TERMS + 1, 300, 1_500] {
        let query = words[..count].join(" ");
        match store.search(&query, 10) {
            Ok(found) => {
                assert!(count <= MAX_QUERY_TERMS, "{count} words were searched for");
                assert_eq!(found.len(), 1, "{count} words");
            }
            Err(error) => {
                assert!(count > MAX_QUERY_TERMS, "{count} words: {error:?}");
                assert!(
                    matches!(error, StoreError::Query(_)),
                    "{count} words failed in the database: {error:?}"
                );
                assert_eq!(error.code(), "query_too_many_terms");
                assert!(error.to_string().contains("64"), "{error}");
            }
        }
    }
    // One long phrase is a single term however long it is.
    let phrase = format!("\"{}\"", words[..400].join(" "));
    assert_eq!(store.search(&phrase, 10).unwrap().len(), 1);

    // Filters count too: each one is a condition the database has to weigh.
    let tags: String = (0..1_200).map(|n| format!("tag:t{n} ")).collect();
    assert_eq!(
        store.search(&tags, 10).unwrap_err().code(),
        "query_too_many_terms"
    );
    let dirs: String = (0..1_200).map(|n| format!("dir:/d{n} ")).collect();
    assert_eq!(
        store.search(&dirs, 10).unwrap_err().code(),
        "query_too_many_terms"
    );

    // A query built in code is held to the same limit, in listing and in counting.
    let built = ReelQuery {
        ids: (0..1_200).map(|n| format!("tk_{n:04}")).collect(),
        ..ReelQuery::default()
    };
    assert_eq!(
        store.reel(&built, &ReelPage::default()).unwrap_err().code(),
        "query_too_many_terms"
    );
    assert_eq!(
        store.count(&built).unwrap_err().code(),
        "query_too_many_terms"
    );
}

#[test]
fn an_import_whose_bounce_points_could_not_have_been_recorded_is_refused() {
    let store = memory();
    let take = new_take(&store);
    for text in ["one", "two", "three"] {
        store.append_message(&take.id, &user(text)).unwrap();
    }
    store
        .bounce(&take.id, &summary("first"), Some(3), None, None)
        .unwrap();
    store.append_message(&take.id, &user("five")).unwrap();
    store
        .bounce(&take.id, &summary("second"), Some(5), None, None)
        .unwrap();
    let good: Value = serde_json::from_str(&store.export_json(&take.id).unwrap()).unwrap();
    assert_eq!(good["bounces"][0]["summary_seq"], 4);
    assert_eq!(good["bounces"][1]["summary_seq"], 6);

    type Damage = fn(&mut Value);
    let cases: [(&str, Damage); 4] = [
        ("a summary that is an ordinary message", |doc| {
            doc["bounces"][0]["summary_seq"] = json!(3);
        }),
        (
            "a later bounce that cuts earlier than the one before",
            |doc| {
                doc["bounces"][1]["from_seq"] = json!(1);
            },
        ),
        ("two bounces sharing one summary", |doc| {
            doc["bounces"][1]["summary_seq"] = json!(4);
            doc["bounces"][1]["from_seq"] = json!(3);
        }),
        ("bounces out of order", |doc| {
            let bounces = doc["bounces"].as_array_mut().unwrap();
            bounces.swap(0, 1);
            bounces[0]["n"] = json!(1);
            bounces[1]["n"] = json!(2);
        }),
    ];
    for (what, damage) in cases {
        let mut doc = good.clone();
        damage(&mut doc);
        let target = memory();
        let error = match target.import_json(&doc.to_string(), ImportMode::KeepId) {
            Err(error) => error,
            Ok(_) => panic!("{what}: imported"),
        };
        assert_eq!(error.code(), "bad_export", "{what}: {error}");
        assert_eq!(target.count(&everything()).unwrap(), 0, "{what}");
    }

    let target = memory();
    target
        .import_json(&good.to_string(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(
        target.context(&take.id).unwrap(),
        store.context(&take.id).unwrap()
    );

    // A summary message with no bounce point is not a mistake: a splice begins with one. It is
    // stored, exported and imported as the ordinary message it is, and stays in the context.
    let splice = store
        .create_take(&plain_take().child_of(TakeKind::Splice, take.id.clone(), None))
        .unwrap();
    store
        .append_message(&splice.id, &summary("where the parent left off"))
        .unwrap();
    store.append_message(&splice.id, &user("carry on")).unwrap();
    let target = memory();
    target
        .import_take(&store.export_take(&splice.id).unwrap(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(
        texts(&target.context(&splice.id).unwrap()),
        ["where the parent left off", "carry on"]
    );
    assert!(target.bounces(&splice.id).unwrap().is_empty());
}

// -------------------------------------------------------------------------------------------
// Files and damage
// -------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn every_file_that_holds_conversation_text_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = open(&path);
    let take = new_take(&store);
    for n in 0..50 {
        store
            .append_message(&take.id, &user(&format!("private words {n}")))
            .unwrap();
    }
    // The write-ahead log holds the newest messages until they are folded into the main file.
    let mut checked = 0;
    for suffix in ["", "-wal", "-shm"] {
        let file = dir.path().join(format!("recode.db{suffix}"));
        if let Ok(meta) = std::fs::metadata(&file) {
            let mode = meta.permissions().mode() & 0o777;
            assert_eq!(mode & 0o077, 0, "{} is mode {mode:o}", file.display());
            checked += 1;
        }
    }
    assert!(checked >= 2, "the database and its log were both looked at");
    // The lock files beside it hold nothing.
    let owners = dir.path().join("recode.db.owners");
    for entry in std::fs::read_dir(owners).unwrap() {
        assert_eq!(entry.unwrap().metadata().unwrap().len(), 0);
    }
}

#[test]
fn a_damaged_message_is_reported_without_quoting_what_it_holds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = open(&path);
    let take = new_take(&store);
    let good = store.append_message(&take.id, &user("fine")).unwrap();

    // Another build, or a stray tool, wrote a row this build cannot read. Its `blocks` is text
    // where a list belongs, so the JSON reader's own complaint would quote that text.
    let id = MessageId::new();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO messages (take_id, seq, id, role, kind, created_ms, body) \
             VALUES (?1, 2, ?2, 'user', 'normal', 1, ?3)",
            rusqlite::params![
                take.id.as_str(),
                id.as_str(),
                json!({"id": id, "role": "user", "blocks": "token sk-live-HHHH8888"}).to_string()
            ],
        )
        .unwrap();

    for error in [
        store.messages(&take.id).unwrap_err(),
        store.context(&take.id).unwrap_err(),
        store.message(&take.id, &id).unwrap_err(),
        store.export_take(&take.id).unwrap_err(),
        store.export_markdown(&take.id).unwrap_err(),
    ] {
        assert_eq!(error.code(), "store_corrupt", "{error}");
        let text = format!("{error} / {error:?}");
        assert!(!text.contains("HHHH8888"), "{text}");
        assert!(!text.contains("sk-live"), "{text}");
        // It still says which message, so the row can be found.
        assert!(text.contains("message 2"), "{text}");
        assert!(text.contains(take.id.as_str()), "{text}");
    }
    // What can be read still is.
    assert_eq!(store.message(&take.id, &good.message.id).unwrap(), good);
    assert_eq!(store.messages_after(&take.id, 0, 1).unwrap(), vec![good]);
    assert_eq!(store.take(&take.id).unwrap().id, take.id);
}

#[test]
fn awkward_text_survives_storage_search_and_a_round_trip() {
    let store = memory();
    let title = "caf\u{e9} \u{1f3b5} \u{5d0}\u{5d1} 'q' \"dq\" 100%";
    let take = store.create_take(&plain_take().with_title(title)).unwrap();
    let odd = "alpha\0omega \u{2028}line\u{2029} zulu\u{301} tab\tend \\ \"quoted\" </script>";
    let stored = store.append_message(&take.id, &user(odd)).unwrap();
    store
        .append_message_indexed(
            &take.id,
            &user("the original"),
            &recode_store::IndexText::Custom("stand\0in kilo".into()),
        )
        .unwrap();
    store
        .append_message_indexed(
            &take.id,
            &user("blank index"),
            &recode_store::IndexText::Custom(" \n ".into()),
        )
        .unwrap();

    assert_eq!(store.take(&take.id).unwrap().title.as_deref(), Some(title));
    assert_eq!(store.messages(&take.id).unwrap()[0], stored);
    assert_eq!(stored.message.text(), odd);
    for word in [
        "alpha", "omega", "line", "zulu", "end", "quoted", "script", "kilo", "stand",
    ] {
        assert_eq!(store.search(word, 10).unwrap().len(), 1, "{word}");
    }
    assert_eq!(store.search("cafe", 10).unwrap().len(), 1);
    assert_eq!(store.search("\u{5d0}\u{5d1}", 10).unwrap().len(), 1);
    assert!(store.search("original", 10).unwrap().is_empty());
    assert!(store.search("blank", 10).unwrap().is_empty());

    let exported = store.export_take(&take.id).unwrap();
    assert_eq!(exported.messages[0].index, recode_store::IndexText::Default);
    assert_eq!(
        exported.messages[1].index,
        recode_store::IndexText::Custom("stand\0in kilo".into())
    );
    assert_eq!(exported.messages[2].index, recode_store::IndexText::None);
    let json = exported.to_json().unwrap();
    let target = memory();
    target.import_json(&json, ImportMode::KeepId).unwrap();
    assert_eq!(target.export_json(&take.id).unwrap(), json);
    assert_eq!(
        target.messages(&take.id).unwrap(),
        store.messages(&take.id).unwrap()
    );
    for word in ["omega", "kilo", "cafe"] {
        assert_eq!(target.search(word, 10).unwrap().len(), 1, "{word}");
    }
    assert!(target.search("original", 10).unwrap().is_empty());

    // The Markdown transcript keeps the title on one line.
    let markdown = target.export_markdown(&take.id).unwrap();
    assert!(markdown.starts_with(&format!("# {title}\n")), "{markdown}");
}

#[test]
fn a_model_reference_that_would_not_read_back_is_refused() {
    use recode_core::{Gain, ModelRef};
    let store = memory();
    let good = new_take(&store);

    // `ModelRef::new` checks nothing. Each of these is written as text the reader then either
    // cannot parse or parses as some other model.
    for bad in [
        ModelRef::new("", "m"),
        ModelRef::new("c", ""),
        ModelRef::new("a/b", "c"),
        ModelRef::new(" a", "b"),
        ModelRef::new("a", "b\n"),
    ] {
        let error = store
            .create_take(&recode_store::NewTake::new(
                "/w",
                "/w",
                Gain::Warm,
                bad.clone(),
            ))
            .unwrap_err();
        assert_eq!(error.code(), "bad_take", "{bad:?}: {error}");

        let run = RunId::new();
        store.start_run(&good.id, &run).unwrap();
        let error = store
            .model_call_sent(
                &run,
                &ModelCallStart {
                    channel: Channel::Main,
                    model: bad.clone(),
                    request_hash: "h".into(),
                },
            )
            .unwrap_err();
        assert_eq!(error.code(), "bad_call", "{bad:?}: {error}");
        assert!(!error.retryable());
        store
            .end_run(
                &run,
                &recode_store::RunOutcome::Finished {
                    stop: StopReason::EndTurn,
                },
            )
            .unwrap();
    }

    // Nothing was stored, so the reel and the journal still read.
    assert_eq!(
        store
            .reel(&everything(), &ReelPage::default())
            .unwrap()
            .len(),
        1
    );
    assert!(store.model_calls(&good.id).unwrap().is_empty());
    assert_eq!(store.take(&good.id).unwrap().totals, Totals::default());

    // A model id with slashes of its own is fine: only the first one separates.
    let nested = ModelRef::new("openrouter", "anthropic/claude-opus-5-5");
    let take = store
        .create_take(&recode_store::NewTake::new(
            "/w",
            "/w",
            Gain::Warm,
            nested.clone(),
        ))
        .unwrap();
    assert_eq!(store.take(&take.id).unwrap().model, nested);
}

#[cfg(unix)]
#[test]
fn an_empty_file_that_was_already_there_is_made_private_too() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    // A process died between creating the file and restricting it, or someone ran `touch`.
    std::fs::write(&path, b"").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    let store = open(&path);
    let take = new_take(&store);
    store
        .append_message(&take.id, &user("not for other accounts"))
        .unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let file = dir.path().join(format!("recode.db{suffix}"));
        if let Ok(meta) = std::fs::metadata(&file) {
            let mode = meta.permissions().mode() & 0o777;
            assert_eq!(mode & 0o077, 0, "{} is mode {mode:o}", file.display());
        }
    }
    drop(store);

    // A database that already holds data keeps whatever mode its owner gave it.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let store = open(&path);
    assert_eq!(store.take(&take.id).unwrap().id, take.id);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
}

#[test]
fn a_text_search_can_return_a_very_large_page() {
    // More hits than SQLite allows bound values in one statement (32,766).
    const TAKES: u64 = 33_000;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = open(&path);
    // Thirty-three thousand titled takes, written the way `create_take` writes one but in a
    // single transaction, because one at a time takes several seconds.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&format!(
            "BEGIN IMMEDIATE;
             CREATE TEMP TABLE n AS
               WITH RECURSIVE count(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM count WHERE i < {TAKES})
               SELECT i, 'tk_' || printf('%026d', i) AS id, 'heron ' || i AS title FROM count;
             INSERT INTO takes (id, title, cwd, project_root, gain, model, kind, created_ms, updated_ms)
               SELECT id, title, '/w', '/w', 'warm', 'mock/mock-1', 'main', i, i FROM n;
             INSERT INTO search_docs (id, take_id, seq) SELECT i, id, 0 FROM n;
             INSERT INTO search (rowid, title, body) SELECT i, title, '' FROM n;
             COMMIT;"
        ))
        .unwrap();
    // The rows are real takes as far as the store can tell.
    let first = store.resolve_take("tk_00000000000000000000000001").unwrap();
    assert_eq!(first.title.as_deref(), Some("heron 1"));

    let query = ReelQuery::parse("heron", recode_store::QueryClock::utc(T0)).unwrap();
    assert_eq!(store.count(&query).unwrap(), TAKES);
    let page = ReelPage {
        limit: u32::MAX,
        ..ReelPage::default()
    };
    let found = store.reel(&query, &page).unwrap();
    assert_eq!(found.len() as u64, TAKES);
    // Every entry has its own excerpt, not an empty one.
    assert!(found.iter().all(|entry| {
        entry
            .snippet
            .as_ref()
            .is_some_and(|snippet| snippet.text.starts_with("heron ") && snippet.seq.is_none())
    }));
}

#[test]
fn a_query_built_in_code_from_odd_terms_is_answered_or_refused() {
    use recode_store::Term;
    let store = memory();
    let take = new_take(&store);
    store.append_message(&take.id, &user("a heron")).unwrap();

    for term in [
        Term::Word {
            text: String::new(),
            prefix: false,
        },
        Term::Word {
            text: String::new(),
            prefix: true,
        },
        Term::Word {
            text: "*".into(),
            prefix: true,
        },
        Term::Word {
            text: "\0".into(),
            prefix: true,
        },
        Term::Phrase("--".into()),
        Term::Phrase(String::new()),
        Term::Phrase("\"".into()),
    ] {
        for others in [vec![], vec![Term::Phrase("heron".into())]] {
            let mut terms = vec![term.clone()];
            terms.extend(others);
            let query = ReelQuery {
                terms,
                ..ReelQuery::default()
            };
            for result in [
                store
                    .reel(&query, &ReelPage::default())
                    .map(|found| found.len() as u64),
                store.count(&query),
            ] {
                match result {
                    Ok(_) | Err(StoreError::Query(_)) => {}
                    Err(other) => panic!("{term:?} failed in the database: {other:?}"),
                }
            }
        }
    }
}

#[test]
fn dates_at_the_edge_of_time_do_not_panic() {
    use recode_store::QueryClock;
    let edge = i64::MAX as u64;
    for now_ms in [0, 1, edge - 1, edge, edge + 1, u64::MAX] {
        for utc_offset_seconds in [0, 14 * 3600, -12 * 3600, i32::MAX, i32::MIN] {
            let clock = QueryClock {
                now_ms,
                utc_offset_seconds,
            };
            for text in [
                "after:today",
                "before:yesterday",
                "after:now",
                "after:1h",
                "before:99999999w",
                "after:18446744073709551615d",
                "after:2026-11-10",
                "before:9999-12-31T23:59:59+23:59",
                "after:1970-01-01",
                "after:1970-01-01T00:00-23:59",
                "before:0000-01-01",
            ] {
                // Either a time or a refusal; the point is that it returns.
                let _ = ReelQuery::parse(text, clock);
            }
        }
    }
    // The export of a take stamped at the far end of time still prints.
    assert!(recode_store::rfc3339_utc(edge).ends_with('Z'));
    assert!(recode_store::rfc3339_utc(u64::MAX).ends_with('Z'));
}
