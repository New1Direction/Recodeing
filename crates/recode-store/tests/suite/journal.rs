//! The run journal: intent before effect, totals that keep unknown apart from zero, recovery.

use crate::common::*;
use recode_core::{Channel, Coded, Effect, LlmError, RunId, StopReason, TakeId, Usage};
use recode_store::{
    Hold, ModelCallDone, ModelCallFailure, ModelCallId, ModelCallStart, ModelCallState, Resolution,
    RunOutcome, RunState, Store, StoreError, TakeState, ToolIntent, ToolOutcome, ToolResult,
    Totals,
};
use rusqlite::Connection;
use std::path::Path;
use std::process::{Command, Stdio};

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

fn intent(call_id: &str, tool: &str, effect: Effect) -> ToolIntent {
    ToolIntent {
        call_id: call_id.to_string(),
        tool: tool.to_string(),
        input_hash: format!("sha256:{call_id}"),
        effect,
    }
}

fn finished() -> RunOutcome {
    RunOutcome::Finished {
        stop: StopReason::EndTurn,
    }
}

// -------------------------------------------------------------------------------------------
// Runs
// -------------------------------------------------------------------------------------------

#[test]
fn a_run_is_journaled_from_start_to_end() {
    let (store, clock) = memory_at();
    let take = new_take(&store);
    let run = RunId::new();

    clock.advance(SECOND);
    let started = store.start_run(&take.id, &run).unwrap();
    assert_eq!(started.id, run);
    assert_eq!(started.take, take.id);
    assert_eq!(started.seq, 1);
    assert_eq!(started.owner, store.owner());
    assert_eq!(started.state, RunState::Running);
    assert_eq!(started.started_ms, clock.now());
    assert_eq!(started.ended_ms, None);
    assert_eq!(store.take(&take.id).unwrap().state, TakeState::Running);
    assert_eq!(store.take(&take.id).unwrap().updated_ms, clock.now());

    clock.advance(SECOND);
    let ended = store
        .end_run(
            &run,
            &RunOutcome::Finished {
                stop: StopReason::Cancelled,
            },
        )
        .unwrap();
    assert_eq!(ended.state, RunState::Finished);
    assert_eq!(ended.stop, Some(StopReason::Cancelled));
    assert_eq!(ended.ended_ms, Some(clock.now()));
    assert_eq!(store.run(&run).unwrap(), ended);
    assert_eq!(store.take(&take.id).unwrap().state, TakeState::Idle);

    // The next run of the take is number 2, and a failure puts the take in `error`.
    let second = RunId::new();
    assert_eq!(store.start_run(&take.id, &second).unwrap().seq, 2);
    let failed = store
        .end_run(
            &second,
            &RunOutcome::Failed {
                code: "context_overflow".into(),
                message: "too long".into(),
            },
        )
        .unwrap();
    assert_eq!(failed.state, RunState::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("context_overflow"));
    assert_eq!(failed.error_message.as_deref(), Some("too long"));
    assert_eq!(failed.stop, None);
    assert_eq!(store.take(&take.id).unwrap().state, TakeState::Error);

    assert_eq!(store.runs(&take.id).unwrap(), vec![ended, failed]);
}

#[test]
fn a_take_has_one_running_run_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let tui = open(&path);
    let one_shot = open(&path);
    let take = new_take(&tui);
    let other = new_take(&tui);

    let first = RunId::new();
    tui.start_run(&take.id, &first).unwrap();

    // Another process cannot start driving the same take...
    let error = one_shot.start_run(&take.id, &RunId::new()).unwrap_err();
    assert_eq!(error.code(), "take_busy");
    match error {
        StoreError::TakeBusy { take: t, run } => {
            assert_eq!(t, take.id.as_str());
            assert_eq!(run, first.as_str());
        }
        other => panic!("{other:?}"),
    }
    // ...but it can work on a different take.
    one_shot.start_run(&other.id, &RunId::new()).unwrap();

    // Once the first run ends, the take is free again.
    tui.end_run(&first, &finished()).unwrap();
    assert_eq!(one_shot.start_run(&take.id, &RunId::new()).unwrap().seq, 2);
}

#[test]
fn run_mistakes_are_reported() {
    let store = memory();
    let take = new_take(&store);
    let run = RunId::new();

    assert_eq!(
        store.start_run(&TakeId::new(), &run).unwrap_err().code(),
        "no_such_take"
    );
    assert_eq!(store.run(&run).unwrap_err().code(), "no_such_run");
    assert_eq!(
        store.end_run(&run, &finished()).unwrap_err().code(),
        "no_such_run"
    );

    store.start_run(&take.id, &run).unwrap();
    store.end_run(&run, &finished()).unwrap();
    // A run id is used once, and an ended run stays ended.
    assert_eq!(
        store.start_run(&take.id, &run).unwrap_err().code(),
        "run_exists"
    );
    let error = store.end_run(&run, &finished()).unwrap_err();
    assert_eq!(error.code(), "run_not_running");
    assert!(error.to_string().contains("finished"), "{error}");
    // Nothing can be journaled against it any more.
    assert_eq!(
        store
            .model_call_sent(&run, &request("h"))
            .unwrap_err()
            .code(),
        "run_not_running"
    );
    assert_eq!(
        store
            .tool_intent(&run, &intent("c1", "read_file", Effect::ReadOnly))
            .unwrap_err()
            .code(),
        "run_not_running"
    );
}

// -------------------------------------------------------------------------------------------
// Model calls
// -------------------------------------------------------------------------------------------

#[test]
fn a_model_call_is_sent_before_it_is_completed() {
    let (store, clock) = memory_at();
    let take = new_take(&store);
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();

    clock.advance(SECOND);
    let call = store.model_call_sent(&run, &request("hash-1")).unwrap();
    let sent = store.model_call(call).unwrap();
    assert_eq!(sent.id, call);
    assert_eq!(sent.run, run);
    assert_eq!(sent.take, take.id);
    assert_eq!(sent.step, 1);
    assert_eq!(sent.owner, store.owner());
    assert_eq!(sent.channel, Channel::Main);
    assert_eq!(sent.model, model());
    assert_eq!(sent.request_hash, "hash-1");
    assert_eq!(sent.state, ModelCallState::Sent);
    assert_eq!(sent.sent_ms, clock.now());
    assert_eq!(sent.ended_ms, None);
    assert_eq!(sent.usage, None);
    assert_eq!(sent.cost_micro_usd, None);
    assert_eq!(sent.message, None);
    assert_eq!(sent.error, None);
    // Nothing has been spent as far as anyone knows.
    assert_eq!(store.take(&take.id).unwrap().totals, Totals::default());

    clock.advance(SECOND);
    let usage = Usage {
        input: Some(1_200),
        output: Some(300),
        cache_read: Some(50_000),
        ..Usage::default()
    };
    let reply = assistant("here is the fix");
    let stored = store
        .model_call_completed(
            call,
            &ModelCallDone {
                usage,
                stop: StopReason::ToolUse,
                cost_micro_usd: Some(10_800),
                served_by: Some("mock-1-fallback".into()),
            },
            Some(&reply),
        )
        .unwrap()
        .unwrap();

    // The reply was stored with the call, in the same transaction.
    assert_eq!(stored.seq, 1);
    assert_eq!(stored.message.id, reply.id);
    assert_eq!(store.messages(&take.id).unwrap(), vec![stored.clone()]);

    let completed = store.model_call(call).unwrap();
    assert_eq!(completed.state, ModelCallState::Completed);
    assert_eq!(completed.ended_ms, Some(clock.now()));
    assert_eq!(completed.usage, Some(usage));
    assert_eq!(completed.stop, Some(StopReason::ToolUse));
    assert_eq!(completed.cost_micro_usd, Some(10_800));
    assert_eq!(completed.served_by.as_deref(), Some("mock-1-fallback"));
    assert_eq!(completed.message, Some(reply.id.clone()));

    let totals = store.take(&take.id).unwrap().totals;
    assert_eq!(totals.usage, usage);
    assert_eq!(totals.cost_micro_usd(), Some(10_800));

    // An outcome is recorded once.
    let again = store
        .model_call_completed(call, &done(Usage::default(), None), None)
        .unwrap_err();
    assert_eq!(again.code(), "call_not_open");
    assert!(again.to_string().contains("completed"), "{again}");
    assert_eq!(
        store
            .model_call_failed(call, &ModelCallFailure::from_error(&LlmError::Incomplete))
            .unwrap_err()
            .code(),
        "call_not_open"
    );
    assert_eq!(store.take(&take.id).unwrap().totals, totals);
    assert_eq!(
        store.model_call(ModelCallId(9_999)).unwrap_err().code(),
        "no_such_call"
    );
}

#[test]
fn steps_count_up_within_a_run_and_calls_can_be_found_by_hash() {
    let store = memory();
    let take = new_take(&store);
    let first_run = RunId::new();
    store.start_run(&take.id, &first_run).unwrap();
    let a = store.model_call_sent(&first_run, &request("same")).unwrap();
    store
        .model_call_completed(a, &done(Usage::default(), Some(1)), None)
        .unwrap();
    let b = store
        .model_call_sent(&first_run, &request("other"))
        .unwrap();
    store
        .model_call_failed(
            b,
            &ModelCallFailure::from_error(&LlmError::Overloaded {
                connection: "mock".into(),
                status: 529,
            }),
        )
        .unwrap();
    let c = store
        .model_call_sent(
            &first_run,
            &ModelCallStart {
                channel: Channel::Bounce,
                ..request("same")
            },
        )
        .unwrap();
    store.end_run(&first_run, &finished()).unwrap();

    let second_run = RunId::new();
    store.start_run(&take.id, &second_run).unwrap();
    let d = store
        .model_call_sent(&second_run, &request("same"))
        .unwrap();

    let all = store.model_calls(&take.id).unwrap();
    assert_eq!(
        all.iter().map(|call| call.id).collect::<Vec<_>>(),
        vec![a, b, c, d]
    );
    assert_eq!(
        all.iter().map(|call| call.step).collect::<Vec<_>>(),
        vec![1, 2, 3, 1]
    );
    assert_eq!(all[2].channel, Channel::Bounce);

    let failed = &all[1];
    assert_eq!(failed.state, ModelCallState::Failed);
    let error = failed.error.as_ref().unwrap();
    assert_eq!(error.code, "overloaded");
    assert!(error.retryable);
    assert!(error.message.contains("529"));
    assert_eq!(failed.usage, None);

    let same = store.model_calls_with_hash(&take.id, "same").unwrap();
    assert_eq!(
        same.iter().map(|call| call.id).collect::<Vec<_>>(),
        vec![a, c, d]
    );
    assert_eq!(same[0].state, ModelCallState::Completed);
    assert!(
        store
            .model_calls_with_hash(&take.id, "never sent")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn ending_a_run_closes_the_requests_it_left_open() {
    let store = memory();
    let take = new_take(&store);
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    let answered = store.model_call_sent(&run, &request("a")).unwrap();
    store
        .model_call_completed(answered, &done(Usage::default(), Some(500)), None)
        .unwrap();
    let dangling = store.model_call_sent(&run, &request("b")).unwrap();

    store.end_run(&run, &finished()).unwrap();

    // A run that has ended has no request in flight. The one nobody closed is lost, and its
    // cost is unknown, so the take's cost is unknown too.
    let lost = store.model_call(dangling).unwrap();
    assert_eq!(lost.state, ModelCallState::Lost);
    assert!(lost.ended_ms.is_some());
    assert_eq!(
        store.model_call(answered).unwrap().state,
        ModelCallState::Completed
    );
    let totals = store.take(&take.id).unwrap().totals;
    assert_eq!(totals.known_cost_micro_usd, Some(500));
    assert_eq!(totals.unpriced_calls, 1);
    assert_eq!(totals.cost_micro_usd(), None);
}

// -------------------------------------------------------------------------------------------
// Unknown is not zero
// -------------------------------------------------------------------------------------------

/// Read one totals column straight from the file, to see what is really stored.
fn raw_total(path: &Path, take: &TakeId, column: &str) -> Option<i64> {
    Connection::open(path)
        .unwrap()
        .query_row(
            &format!("SELECT {column} FROM takes WHERE id = ?1"),
            [take.as_str()],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn totals_keep_unknown_apart_from_zero() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = open(&path);
    let take = new_take(&store);
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();

    // Before anything is known, every figure is unknown: stored as NULL, never as 0.
    for column in [
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "reasoning_tokens",
        "known_cost_micro_usd",
    ] {
        assert_eq!(raw_total(&path, &take.id, column), None, "{column}");
    }
    assert_eq!(raw_total(&path, &take.id, "unpriced_calls"), Some(0));
    let totals = store.take(&take.id).unwrap().totals;
    assert_eq!(totals.usage, Usage::default());
    assert_eq!(totals.known_cost_micro_usd, None);
    assert_eq!(totals.cost_micro_usd(), None);

    // A provider that reports zero output tokens and a request that cost nothing: real zeros.
    let call = store.model_call_sent(&run, &request("a")).unwrap();
    store
        .model_call_completed(
            call,
            &done(
                Usage {
                    input: Some(10),
                    output: Some(0),
                    ..Usage::default()
                },
                Some(0),
            ),
            None,
        )
        .unwrap();
    let totals = store.take(&take.id).unwrap().totals;
    assert_eq!(totals.usage.input, Some(10));
    assert_eq!(totals.usage.output, Some(0), "a reported zero is a zero");
    assert_eq!(
        totals.usage.cache_read, None,
        "never reported stays unknown"
    );
    assert_eq!(totals.usage.reasoning, None);
    assert_eq!(totals.known_cost_micro_usd, Some(0));
    assert_eq!(totals.cost_micro_usd(), Some(0), "a known cost of zero");
    assert_eq!(raw_total(&path, &take.id, "output_tokens"), Some(0));
    assert_eq!(raw_total(&path, &take.id, "cache_read_tokens"), None);
    assert_eq!(raw_total(&path, &take.id, "known_cost_micro_usd"), Some(0));

    // A second request reports a cache read for the first time and adds to the rest.
    let call = store.model_call_sent(&run, &request("b")).unwrap();
    store
        .model_call_completed(
            call,
            &done(
                Usage {
                    input: Some(5),
                    cache_read: Some(700),
                    ..Usage::default()
                },
                Some(1_250),
            ),
            None,
        )
        .unwrap();
    let totals = store.take(&take.id).unwrap().totals;
    assert_eq!(totals.usage.input, Some(15));
    assert_eq!(totals.usage.output, Some(0));
    assert_eq!(totals.usage.cache_read, Some(700));
    assert_eq!(totals.usage.cache_write, None);
    assert_eq!(totals.cost_micro_usd(), Some(1_250));

    // A request on a model with no known price: the total is no longer known. What was known
    // stays on record as a lower bound; it is not thrown away and not shown as the total.
    let call = store.model_call_sent(&run, &request("c")).unwrap();
    store
        .model_call_completed(call, &done(Usage::default(), None), None)
        .unwrap();
    let totals = store.take(&take.id).unwrap().totals;
    assert_eq!(totals.cost_micro_usd(), None);
    assert_eq!(totals.known_cost_micro_usd, Some(1_250));
    assert_eq!(totals.unpriced_calls, 1);
    assert_eq!(
        totals.usage.input,
        Some(15),
        "no usage reported, nothing added"
    );
    assert_eq!(store.model_call(call).unwrap().cost_micro_usd, None);
    assert_eq!(
        store.model_call(call).unwrap().usage,
        Some(Usage::default()),
        "the call completed; its counts are simply all unknown"
    );
}

#[test]
fn a_failed_request_costs_nothing_only_when_that_is_certain() {
    let store = memory();

    // Rate limited: the provider did no work. Known to be free.
    let free = new_take(&store);
    let run = RunId::new();
    store.start_run(&free.id, &run).unwrap();
    let call = store.model_call_sent(&run, &request("a")).unwrap();
    store
        .model_call_failed(
            call,
            &ModelCallFailure::from_error(&LlmError::RateLimited {
                connection: "mock".into(),
                retry_after_ms: Some(100),
            }),
        )
        .unwrap();
    let totals = store.take(&free.id).unwrap().totals;
    assert_eq!(totals.cost_micro_usd(), Some(0));
    assert_eq!(totals.unpriced_calls, 0);
    assert_eq!(totals.usage, Usage::default());

    // The stream died half-way: it may have been billed. Unknown.
    let unsure = new_take(&store);
    let run = RunId::new();
    store.start_run(&unsure.id, &run).unwrap();
    let call = store.model_call_sent(&run, &request("a")).unwrap();
    store
        .model_call_failed(call, &ModelCallFailure::from_error(&LlmError::Incomplete))
        .unwrap();
    let totals = store.take(&unsure.id).unwrap().totals;
    assert_eq!(totals.cost_micro_usd(), None);
    assert_eq!(totals.known_cost_micro_usd, None);
    assert_eq!(totals.unpriced_calls, 1);
    let record = store.model_call(call).unwrap();
    assert_eq!(record.state, ModelCallState::Failed);
    assert_eq!(record.cost_micro_usd, None);
    assert_eq!(record.error.unwrap().code, "outcome_unknown");
}

// -------------------------------------------------------------------------------------------
// Tool calls
// -------------------------------------------------------------------------------------------

#[test]
fn a_tool_call_is_an_intent_first_and_a_result_after() {
    let (store, clock) = memory_at();
    let take = new_take(&store);
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();

    clock.advance(SECOND);
    let read = store
        .tool_intent(&run, &intent("c1", "read_file", Effect::ReadOnly))
        .unwrap();
    let edit = store
        .tool_intent(&run, &intent("c2", "edit_file", Effect::IdempotentEffect))
        .unwrap();
    let push = store
        .tool_intent(
            &run,
            &intent("c3", "execute_command", Effect::NonIdempotentEffect),
        )
        .unwrap();
    assert_eq!((read.seq, edit.seq, push.seq), (1, 2, 3));
    assert_eq!(read.run, run);
    assert_eq!(read.take, take.id);
    assert_eq!(read.tool, "read_file");
    assert_eq!(read.input_hash, "sha256:c1");
    assert_eq!(read.effect, Effect::ReadOnly);
    assert_eq!(read.intent_ms, clock.now());
    assert_eq!(read.end, None);

    // All three have an intent and no result.
    assert_eq!(
        store.open_tool_calls(Some(&take.id)).unwrap(),
        vec![read.clone(), edit.clone(), push.clone()]
    );

    clock.advance(SECOND);
    store
        .tool_result(
            &run,
            "c1",
            &ToolResult {
                is_error: false,
                output_hash: Some("sha256:out".into()),
                duration_ms: Some(12),
            },
        )
        .unwrap();
    store
        .tool_result(
            &run,
            "c2",
            &ToolResult {
                is_error: true,
                ..ToolResult::default()
            },
        )
        .unwrap();

    let calls = store.tool_calls(&run).unwrap();
    assert_eq!(calls.len(), 3);
    let ended = calls[0].end.as_ref().unwrap();
    assert_eq!(ended.outcome, ToolOutcome::Ok);
    assert_eq!(ended.output_hash.as_deref(), Some("sha256:out"));
    assert_eq!(ended.duration_ms, Some(12));
    assert_eq!(ended.ended_ms, clock.now());
    assert_eq!(calls[1].end.as_ref().unwrap().outcome, ToolOutcome::Error);
    assert_eq!(calls[1].end.as_ref().unwrap().duration_ms, None);
    assert_eq!(calls[1].effect, Effect::IdempotentEffect);
    assert_eq!(calls[2].end, None);

    // Only the one without a result is still open, in this take and over all takes.
    assert_eq!(
        store.open_tool_calls(Some(&take.id)).unwrap(),
        vec![push.clone()]
    );
    assert_eq!(store.open_tool_calls(None).unwrap(), vec![push]);
    assert!(
        store
            .open_tool_calls(Some(&new_take(&store).id))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn tool_call_mistakes_are_reported() {
    let store = memory();
    let take = new_take(&store);
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    store
        .tool_intent(&run, &intent("c1", "read_file", Effect::ReadOnly))
        .unwrap();

    // The same call id twice in one run.
    let error = store
        .tool_intent(&run, &intent("c1", "read_file", Effect::ReadOnly))
        .unwrap_err();
    assert_eq!(error.code(), "duplicate_tool_call");

    // A result for a call that has no intent.
    let error = store
        .tool_result(&run, "never", &ToolResult::default())
        .unwrap_err();
    assert_eq!(error.code(), "no_such_call");

    // A second result, or a resolution after a result.
    store
        .tool_result(&run, "c1", &ToolResult::default())
        .unwrap();
    let error = store
        .tool_result(&run, "c1", &ToolResult::default())
        .unwrap_err();
    assert_eq!(error.code(), "call_not_open");
    assert!(error.to_string().contains("ok"), "{error}");
    assert_eq!(
        store
            .resolve_tool_call(&run, "c1", Resolution::Retry)
            .unwrap_err()
            .code(),
        "call_not_open"
    );
    assert_eq!(
        store.tool_calls(&RunId::new()).unwrap_err().code(),
        "no_such_run"
    );
    assert_eq!(
        store
            .open_tool_calls(Some(&TakeId::new()))
            .unwrap_err()
            .code(),
        "no_such_take"
    );

    // The same call id in another run is a different call.
    store.end_run(&run, &finished()).unwrap();
    let next = RunId::new();
    store.start_run(&take.id, &next).unwrap();
    assert_eq!(
        store
            .tool_intent(&next, &intent("c1", "read_file", Effect::ReadOnly))
            .unwrap()
            .seq,
        1
    );
}

// -------------------------------------------------------------------------------------------
// Recovery
// -------------------------------------------------------------------------------------------

/// What a process was in the middle of when it died: one answered request, one request still
/// out, one finished tool call and two that had only been announced.
struct Wreck {
    take: TakeId,
    run: RunId,
    answered: ModelCallId,
    in_flight: ModelCallId,
}

fn leave_work_unfinished(store: &Store) -> Wreck {
    let take = new_take(store);
    store.set_hold(&take.id, Some(Hold::Activity)).unwrap();
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    let answered = store.model_call_sent(&run, &request("first")).unwrap();
    store
        .model_call_completed(
            answered,
            &done(
                Usage {
                    input: Some(100),
                    output: Some(20),
                    ..Usage::default()
                },
                Some(900),
            ),
            Some(&assistant("let me look")),
        )
        .unwrap();
    store
        .tool_intent(&run, &intent("c1", "read_file", Effect::ReadOnly))
        .unwrap();
    store
        .tool_result(&run, "c1", &ToolResult::default())
        .unwrap();
    store
        .tool_intent(&run, &intent("c2", "search_code", Effect::ReadOnly))
        .unwrap();
    store
        .tool_intent(
            &run,
            &intent("c3", "execute_command", Effect::NonIdempotentEffect),
        )
        .unwrap();
    let in_flight = store.model_call_sent(&run, &request("second")).unwrap();
    Wreck {
        take: take.id,
        run,
        answered,
        in_flight,
    }
}

fn assert_recovered(store: &Store, wreck: &Wreck) {
    let recovery = store.recover().unwrap();
    assert!(!recovery.is_clean());

    // The request that was out when the process died is lost, and reported.
    assert_eq!(recovery.lost_calls.len(), 1);
    let lost = &recovery.lost_calls[0];
    assert_eq!(lost.id, wreck.in_flight);
    assert_eq!(lost.state, ModelCallState::Lost);
    assert_eq!(lost.request_hash, "second");
    assert_eq!(lost.run, wreck.run);
    assert!(lost.ended_ms.is_some());
    assert_eq!(lost.usage, None);
    assert_eq!(lost.cost_micro_usd, None);
    assert_eq!(&store.model_call(wreck.in_flight).unwrap(), lost);
    // The request that had been answered is untouched.
    assert_eq!(
        store.model_call(wreck.answered).unwrap().state,
        ModelCallState::Completed
    );

    // The run is interrupted and the take shows an error and comes off hold.
    assert_eq!(recovery.interrupted_runs.len(), 1);
    assert_eq!(recovery.interrupted_runs[0].id, wreck.run);
    assert_eq!(recovery.interrupted_runs[0].state, RunState::Interrupted);
    assert_eq!(store.run(&wreck.run).unwrap(), recovery.interrupted_runs[0]);
    let take = store.take(&wreck.take).unwrap();
    assert_eq!(take.state, TakeState::Error);
    assert_eq!(take.hold, None);

    // The cost of the lost request is unknown, so the take's total is too.
    assert_eq!(take.totals.known_cost_micro_usd, Some(900));
    assert_eq!(take.totals.unpriced_calls, 1);
    assert_eq!(take.totals.cost_micro_usd(), None);
    assert_eq!(take.totals.usage.input, Some(100));

    // The tool calls that had an intent and no result are reported with their effect class,
    // and stay open until someone decides what to do about each.
    let open: Vec<(&str, Effect)> = recovery
        .open_tool_calls
        .iter()
        .map(|call| (call.call_id.as_str(), call.effect))
        .collect();
    assert_eq!(
        open,
        [
            ("c2", Effect::ReadOnly),
            ("c3", Effect::NonIdempotentEffect)
        ]
    );
    assert_eq!(
        store.open_tool_calls(Some(&wreck.take)).unwrap(),
        recovery.open_tool_calls
    );

    // The dead process cannot report an outcome any more; lost stays lost.
    let late = store
        .model_call_completed(wreck.in_flight, &done(Usage::default(), Some(1)), None)
        .unwrap_err();
    assert_eq!(late.code(), "call_not_open");
    assert!(late.to_string().contains("lost"), "{late}");

    // Recovering again finds nothing new.
    assert!(store.recover().unwrap().is_clean());

    // The take can be driven again, and the open calls resolved by effect class: the read is
    // simply run again; the command is a person's call.
    let next = RunId::new();
    assert_eq!(store.start_run(&wreck.take, &next).unwrap().seq, 2);
    store
        .resolve_tool_call(&wreck.run, "c2", Resolution::Retry)
        .unwrap();
    store
        .resolve_tool_call(&wreck.run, "c3", Resolution::Applied)
        .unwrap();
    assert!(store.open_tool_calls(Some(&wreck.take)).unwrap().is_empty());
    let calls = store.tool_calls(&wreck.run).unwrap();
    assert_eq!(calls[1].end.as_ref().unwrap().outcome, ToolOutcome::Retry);
    assert_eq!(calls[2].end.as_ref().unwrap().outcome, ToolOutcome::Applied);
    assert_eq!(
        store
            .resolve_tool_call(&wreck.run, "c3", Resolution::Failed)
            .unwrap_err()
            .code(),
        "call_not_open"
    );
}

#[test]
fn work_left_by_a_closed_store_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let wreck = {
        let doomed = open(&path);
        leave_work_unfinished(&doomed)
        // `doomed` is dropped here without ending its run: the process "exits".
    };
    let survivor = open(&path);
    assert_recovered(&survivor, &wreck);
}

#[test]
fn a_lock_file_left_behind_by_a_crash_does_not_fool_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let (wreck, stale_lock) = {
        let doomed = open(&path);
        let lock = dir
            .path()
            .join("recode.db.owners")
            .join(format!("{}.lock", doomed.owner()));
        (leave_work_unfinished(&doomed), lock)
    };
    // A crash does not tidy up: the file is still there, but nobody holds its lock.
    std::fs::write(&stale_lock, b"").unwrap();

    let survivor = open(&path);
    assert_recovered(&survivor, &wreck);
    assert!(!stale_lock.exists(), "the stale lock file is cleaned up");
}

#[test]
fn work_in_a_store_that_is_still_open_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let busy = open(&path);
    let wreck = leave_work_unfinished(&busy);

    // Another process starts up and recovers while the first is mid-request.
    let newcomer = open(&path);
    let recovery = newcomer.recover().unwrap();
    assert!(recovery.is_clean(), "{recovery:?}");
    assert!(busy.recover().unwrap().is_clean());

    assert_eq!(
        newcomer.model_call(wreck.in_flight).unwrap().state,
        ModelCallState::Sent
    );
    assert_eq!(newcomer.run(&wreck.run).unwrap().state, RunState::Running);
    assert_eq!(
        newcomer.take(&wreck.take).unwrap().state,
        TakeState::Running
    );
    assert_eq!(
        newcomer.take(&wreck.take).unwrap().hold,
        Some(Hold::Activity)
    );

    // The busy process finishes normally.
    busy.model_call_completed(wreck.in_flight, &done(Usage::default(), Some(100)), None)
        .unwrap();
    busy.end_run(&wreck.run, &finished()).unwrap();
    let take = newcomer.take(&wreck.take).unwrap();
    assert_eq!(take.state, TakeState::Idle);
    assert_eq!(take.totals.cost_micro_usd(), Some(1_000));

    // Its two announced tool calls never got results. They are still there to be found.
    assert_eq!(newcomer.open_tool_calls(None).unwrap().len(), 2);
}

#[test]
fn recovery_sorts_the_dead_from_the_living() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let alive = open(&path);
    let alive_work = leave_work_unfinished(&alive);
    let dead_work = {
        let doomed = open(&path);
        leave_work_unfinished(&doomed)
    };

    let recovery = alive.recover().unwrap();
    assert_eq!(recovery.lost_calls.len(), 1);
    assert_eq!(recovery.lost_calls[0].id, dead_work.in_flight);
    assert_eq!(recovery.interrupted_runs.len(), 1);
    assert_eq!(recovery.interrupted_runs[0].id, dead_work.run);
    assert_eq!(recovery.open_tool_calls.len(), 2);
    assert!(
        recovery
            .open_tool_calls
            .iter()
            .all(|call| call.run == dead_work.run)
    );

    assert_eq!(alive.take(&dead_work.take).unwrap().state, TakeState::Error);
    assert_eq!(
        alive.take(&alive_work.take).unwrap().state,
        TakeState::Running
    );
    assert_eq!(
        alive.model_call(alive_work.in_flight).unwrap().state,
        ModelCallState::Sent
    );
}

#[test]
fn an_in_memory_store_has_nothing_to_recover() {
    let store = memory();
    let wreck = leave_work_unfinished(&store);
    assert!(store.recover().unwrap().is_clean());
    assert_eq!(
        store.model_call(wreck.in_flight).unwrap().state,
        ModelCallState::Sent
    );
}

/// Not a test of its own: the body of the child process in the test below. When the variable is
/// not set (every normal run) it does nothing.
#[test]
fn crash_child_writes_and_dies() {
    let Ok(path) = std::env::var("RECODE_STORE_TEST_CRASH_DB") else {
        return;
    };
    let store = Store::open(path).unwrap();
    let wreck = leave_work_unfinished(&store);
    store.kv_set("test.take", wreck.take.as_str()).unwrap();
    store.kv_set("test.run", wreck.run.as_str()).unwrap();
    store.kv_set_json("test.answered", &wreck.answered).unwrap();
    store
        .kv_set_json("test.in_flight", &wreck.in_flight)
        .unwrap();
    // Die without unwinding: no destructor runs, nothing is tidied up.
    std::process::abort();
}

#[test]
fn work_left_by_a_killed_process_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    drop(open(&path));

    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "journal::crash_child_writes_and_dies",
            "--test-threads=1",
        ])
        .env("RECODE_STORE_TEST_CRASH_DB", &path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "the child should have aborted: {status}");

    let survivor = open(&path);
    let wreck = Wreck {
        take: survivor
            .kv_get("test.take")
            .unwrap()
            .expect("the child got as far as writing its notes")
            .parse()
            .unwrap(),
        run: survivor
            .kv_get("test.run")
            .unwrap()
            .unwrap()
            .parse()
            .unwrap(),
        answered: survivor.kv_get_json("test.answered").unwrap().unwrap(),
        in_flight: survivor.kv_get_json("test.in_flight").unwrap().unwrap(),
    };
    // The child never removed its lock file. The lock on it died with the child.
    let owner = survivor.run(&wreck.run).unwrap().owner;
    let lock = dir
        .path()
        .join("recode.db.owners")
        .join(format!("{owner}.lock"));
    assert!(lock.is_file());

    assert_recovered(&survivor, &wreck);
    assert!(!lock.exists());
}

/// One completed call on `take` in a run of its own, with this usage and cost.
fn spend_on(store: &Store, take: &TakeId, usage: Usage, cost_micro_usd: Option<u64>) {
    let run = RunId::new();
    store.start_run(take, &run).unwrap();
    let call = store.model_call_sent(&run, &request("side")).unwrap();
    store
        .model_call_completed(call, &done(usage, cost_micro_usd), None)
        .unwrap();
    store.end_run(&run, &finished()).unwrap();
}

fn child(store: &Store, parent: &TakeId, kind: recode_store::TakeKind) -> TakeId {
    store
        .create_take(&plain_take().child_of(kind, parent.clone(), None))
        .unwrap()
        .id
}

#[test]
fn overdub_totals_add_up_the_direct_overdubs_and_nothing_else() {
    let store = memory();
    let parent = new_take(&store).id;
    assert_eq!(store.overdub_totals(&parent).unwrap(), Totals::default());

    let first = child(&store, &parent, recode_store::TakeKind::Overdub);
    let second = child(&store, &parent, recode_store::TakeKind::Overdub);
    let splice = child(&store, &parent, recode_store::TakeKind::Splice);
    let grandchild = child(&store, &first, recode_store::TakeKind::Overdub);
    let input = |n| Usage {
        input: Some(n),
        ..Usage::default()
    };
    spend_on(&store, &first, input(10), Some(100));
    spend_on(&store, &second, input(5), Some(50));
    spend_on(&store, &splice, input(1_000), Some(9_000));
    spend_on(&store, &grandchild, input(2_000), Some(8_000));
    spend_on(&store, &parent, input(7), Some(70));

    let totals = store.overdub_totals(&parent).unwrap();
    assert_eq!(totals.usage.input, Some(15));
    assert_eq!(totals.usage.output, None, "never reported stays unknown");
    assert_eq!(totals.known_cost_micro_usd, Some(150));
    assert_eq!(totals.unpriced_calls, 0);
}

#[test]
fn an_overdub_with_an_unknown_cost_makes_the_overdub_total_unknown() {
    let store = memory();
    let parent = new_take(&store).id;
    let priced = child(&store, &parent, recode_store::TakeKind::Overdub);
    let unpriced = child(&store, &parent, recode_store::TakeKind::Overdub);
    spend_on(&store, &priced, Usage::default(), Some(40));
    spend_on(&store, &unpriced, Usage::default(), None);

    let totals = store.overdub_totals(&parent).unwrap();
    assert_eq!(totals.known_cost_micro_usd, Some(40));
    assert_eq!(totals.unpriced_calls, 1);
    assert_eq!(totals.cost_micro_usd(), None);
}

#[test]
fn an_overdub_can_run_while_its_parent_has_a_run_open() {
    let store = memory();
    let parent = new_take(&store).id;
    let busy = RunId::new();
    store.start_run(&parent, &busy).unwrap();
    let overdub = child(&store, &parent, recode_store::TakeKind::Overdub);

    spend_on(&store, &overdub, Usage::default(), Some(25));

    assert_eq!(
        store.overdub_totals(&parent).unwrap().known_cost_micro_usd,
        Some(25)
    );
    assert_eq!(store.take(&parent).unwrap().state, TakeState::Running);
}
