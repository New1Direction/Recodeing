//! The spend ceiling across a saved take: what counts against it, from this process and others,
//! and what a resumed take counts.

use recode_agent::Agent;
use recode_llm::{MockError, MockProvider, MockScript, MockStep};
use recode_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;

mod common;
use common::{ceiling, costs_200, priced, up_to};

fn last_error(store: &Store, take: &recode_core::TakeId) -> Option<String> {
    store.runs(take).unwrap().last().unwrap().error_code.clone()
}

#[tokio::test]
async fn a_spend_ceiling_stops_the_take_and_counts_its_earlier_spend_when_resumed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.txt"), "hello\n").unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let read = || costs_200(MockStep::tool("read_file", json!({"path":"note.txt"})));
    let provider = priced(vec![read(), read(), costs_200(MockStep::text("Not sent."))]);
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(ceiling(500));
    let take = agent.attach_store(store.clone(), None).await.unwrap();

    assert!(agent.turn("Read the note twice", |_| {}).await.is_err());

    // A worst case of 200 fits in 500 with 0 or 200 spent; with 400 it does not, so the third
    // request is never sent.
    assert_eq!(provider.request_count(), 2);
    assert_eq!(last_error(&store, &take).as_deref(), Some("spend_limit"));
    assert_eq!(
        store.take(&take).unwrap().totals.cost_micro_usd(),
        Some(400)
    );

    // A new process resuming the take counts the 400 already spent.
    let next = priced(vec![costs_200(MockStep::text("Not sent either."))]);
    let mut resumed = Agent::new(next.clone(), "model", dir.path(), dir.path()).unwrap();
    resumed.set_budget(ceiling(500));
    resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    assert!(resumed.turn("Go on", |_| {}).await.is_err());
    assert_eq!(next.request_count(), 0);
    assert_eq!(last_error(&store, &take).as_deref(), Some("spend_limit"));

    // A higher ceiling lets the take go on.
    let more = priced(vec![costs_200(MockStep::text("Continuing."))]);
    let mut raised = Agent::new(more.clone(), "model", dir.path(), dir.path()).unwrap();
    raised.set_budget(ceiling(1_000));
    raised
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    raised.turn("Go on", |_| {}).await.unwrap();
    assert_eq!(more.request_count(), 1);
}

#[tokio::test]
async fn a_request_with_no_price_is_not_sent_under_a_spend_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.txt"), "hello\n").unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    // No caps, so no price: the most the first request could cost is unknown.
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            costs_200(MockStep::tool("read_file", json!({"path":"note.txt"}))),
            costs_200(MockStep::text("Not sent.")),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(ceiling(1_000_000));
    let take = agent.attach_store(store.clone(), None).await.unwrap();

    assert!(agent.turn("Read the note", |_| {}).await.is_err());

    assert_eq!(provider.request_count(), 0);
    assert_eq!(last_error(&store, &take).as_deref(), Some("spend_unpriced"));
}

#[tokio::test]
async fn a_request_claimed_for_the_take_by_another_process_counts_against_the_next_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let provider = priced(vec![
        costs_200(MockStep::text("First.")),
        costs_200(MockStep::text("Not sent.")),
        costs_200(MockStep::text("Sent once the Oracle is done.")),
    ]);
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(ceiling(1_000));
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Hi", |_| {}).await.unwrap();

    // The dashboard, in another process, asks the Oracle about the take: its request may cost 700.
    let dashboard = Store::open(&path).unwrap();
    let oracle = dashboard
        .claim_spend(&recode_store::SpendClaim {
            take: take.clone(),
            ceiling_micro_usd: 1_000,
            worst_case_micro_usd: 700,
            journaled: true,
        })
        .unwrap()
        .unwrap();

    // 200 spent and 700 claimed leave 100: a request that may cost 200 waits.
    assert!(agent.turn("Go on", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 1);
    assert_eq!(last_error(&store, &take).as_deref(), Some("spend_limit"));

    // The Oracle's request ends with nothing journaled for it: the room comes back.
    dashboard.release_claim(oracle).unwrap();
    let mut resumed = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    resumed.set_budget(ceiling(1_000));
    resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    resumed.turn("Go on", |_| {}).await.unwrap();
    assert_eq!(provider.request_count(), 2);
}

#[tokio::test]
async fn a_resumed_take_with_an_unpriced_request_stops_under_a_spend_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    // No caps, so no price: the saved request's cost is unknown.
    let unpriced = Arc::new(MockProvider::with_steps(
        "mock",
        vec![costs_200(MockStep::text("Hello."))],
    ));
    let mut first = Agent::new(unpriced, "model", dir.path(), dir.path()).unwrap();
    let take = first.attach_store(store.clone(), None).await.unwrap();
    first.turn("Hi", |_| {}).await.unwrap();

    let next = priced(vec![costs_200(MockStep::text("Not sent."))]);
    let mut resumed = Agent::new(next.clone(), "model", dir.path(), dir.path()).unwrap();
    resumed.set_budget(ceiling(1_000_000));
    resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();

    assert!(resumed.turn("Go on", |_| {}).await.is_err());
    assert_eq!(next.request_count(), 0);
    assert_eq!(last_error(&store, &take).as_deref(), Some("spend_unknown"));
}

/// A request made for `take` by another process, such as the dashboard's Oracle, journaled the
/// way it journals one: in an overdub take of its own.
fn spend_elsewhere(
    store: &Store,
    take: &recode_core::TakeId,
    usage: recode_core::Usage,
    cost_micro_usd: Option<u64>,
) {
    let model = recode_core::ModelRef::new("mock", "oracle");
    let overdub = store
        .create_take(
            &recode_store::NewTake::new("/w", "/w", recode_core::Gain::Warm, model.clone())
                .child_of(recode_store::TakeKind::Overdub, take.clone(), None),
        )
        .unwrap();
    let run = recode_core::RunId::new();
    store.start_run(&overdub.id, &run).unwrap();
    let start = recode_store::ModelCallStart {
        channel: recode_core::Channel::Main,
        model,
        request_hash: "side".into(),
    };
    let call = store.model_call_sent(&run, &start).unwrap();
    store
        .model_call_completed(
            call,
            &recode_store::ModelCallDone {
                usage,
                stop: recode_core::StopReason::EndTurn,
                cost_micro_usd,
                served_by: None,
            },
            None,
        )
        .unwrap();
    store
        .end_run(
            &run,
            &recode_store::RunOutcome::Finished {
                stop: recode_core::StopReason::EndTurn,
            },
        )
        .unwrap();
}

#[tokio::test]
async fn spend_made_for_the_take_elsewhere_counts_against_its_ceiling_on_the_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = priced(vec![
        costs_200(MockStep::text("First.")),
        costs_200(MockStep::text("Not sent.")),
    ]);
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(ceiling(450));
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Hi", |_| {}).await.unwrap();

    // 200 from the first turn and 300 asked of the Oracle while the session waited.
    spend_elsewhere(&store, &take, recode_core::Usage::default(), Some(300));

    assert!(agent.turn("Go on", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 1);
    assert_eq!(last_error(&store, &take).as_deref(), Some("spend_limit"));
}

#[tokio::test]
async fn spend_of_unknown_cost_made_elsewhere_stops_a_take_with_a_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = priced(vec![
        costs_200(MockStep::text("First.")),
        costs_200(MockStep::text("Not sent.")),
    ]);
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(ceiling(1_000_000));
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Hi", |_| {}).await.unwrap();

    spend_elsewhere(&store, &take, recode_core::Usage::default(), None);

    assert!(agent.turn("Go on", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 1);
    assert_eq!(last_error(&store, &take).as_deref(), Some("spend_unknown"));
}

#[tokio::test]
async fn spend_made_elsewhere_is_counted_once_in_the_usage_totals() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = priced(vec![
        costs_200(MockStep::text("First.")),
        costs_200(MockStep::text("Second.")),
        costs_200(MockStep::text("Third.")),
    ]);
    let budget = ceiling(1_000_000);
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(budget.clone());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    // Made before the session's first turn: counted with the take's earlier spend.
    let side = recode_core::Usage {
        input: Some(7),
        output: Some(3),
        ..recode_core::Usage::default()
    };
    spend_elsewhere(&store, &take, side, Some(10));
    agent.turn("Hi", |_| {}).await.unwrap();
    spend_elsewhere(&store, &take, side, Some(10));
    agent.turn("Again", |_| {}).await.unwrap();
    agent.turn("Once more", |_| {}).await.unwrap();

    let usage = budget.usage().unwrap();
    assert_eq!(
        usage.spent_micro_usd,
        Some(620),
        "3 x 200 here, 2 x 10 elsewhere"
    );
    assert_eq!(usage.input_tokens, Some(314));
    assert_eq!(usage.output_tokens, Some(306));
}

#[tokio::test]
async fn a_rate_limited_request_does_not_stop_others_sharing_the_spend_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let shared = ceiling(1_000);
    // A 429 is refused before the provider does any work, so it cost nothing.
    let limited = priced(vec![MockStep::fail(MockError::code("rate_limited"))]);
    let mut first = Agent::new(limited, "model", dir.path(), dir.path()).unwrap();
    first.set_budget(shared.clone());
    assert!(first.turn("Hi", |_| {}).await.is_err());

    let other = priced(vec![costs_200(MockStep::text("Still going."))]);
    let mut second = Agent::new(other.clone(), "model", dir.path(), dir.path()).unwrap();
    second.set_budget(shared);

    second.turn("Hi", |_| {}).await.unwrap();
    assert_eq!(other.request_count(), 1);
}

#[tokio::test]
async fn a_turn_cancelled_while_its_reply_is_journaled_keeps_the_take_spend_known() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let provider = priced(vec![costs_200(MockStep::text("Done.")).after_ms(300)]);
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(ceiling(1_000));
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let mut turn = Box::pin(agent.turn("Hi", |_| {}));

    // Once the request is sent, another connection holds the write lock, so the reply's journal
    // write waits for it.
    let lock = tokio::select! {
        _ = &mut turn => panic!("the turn ended before its reply"),
        lock = async {
            while provider.request_count() == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let lock = rusqlite::Connection::open(&path).unwrap();
            lock.execute_batch("BEGIN IMMEDIATE").unwrap();
            lock
        } => lock,
    };
    let waiting = tokio::time::timeout(std::time::Duration::from_millis(1_000), &mut turn).await;
    assert!(waiting.is_err(), "the turn waits on its journal write");
    drop(turn);
    lock.execute_batch("COMMIT").unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while store.ceiling_spend(&take).unwrap().claimed_micro_usd != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the claim never ended"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        store.ceiling_spend(&take).unwrap().spent_micro_usd,
        Some(200),
        "the reply is journaled with its cost, so the claim is released, not settled unknown"
    );
}

/// A lead that costs nothing, on a model with no table price, and a project folder to write in.
fn free_lead(dir: &std::path::Path) -> (Arc<MockProvider>, std::path::PathBuf) {
    let free = |step: MockStep| {
        step.with_usage(recode_core::Usage {
            input: Some(10),
            output: Some(10),
            ..recode_core::Usage::default()
        })
    };
    let mut script = MockScript::new().with_caps(recode_core::ModelCaps {
        price: Some(recode_core::model::Price {
            input: 0,
            output: 0,
            cache_read: 0,
            cache_write: 0,
        }),
        ..recode_core::ModelCaps::default()
    });
    script.steps = vec![
        free(MockStep::tool(
            "write_file",
            json!({"path": "lib.rs", "content": "pub fn ok() -> i32 { 1 }"}),
        )),
        free(MockStep::text("Added ok().")),
    ];
    let root = dir.join("project");
    fs::create_dir_all(&root).unwrap();
    (
        Arc::new(MockProvider::new("lead", script)),
        root.canonicalize().unwrap(),
    )
}

/// A Second Ear at a micro-dollar an output token: its worst case is 1,500, its output cap.
fn ear(reply: MockStep) -> Arc<MockProvider> {
    let mut script = MockScript::new().with_caps(recode_core::ModelCaps {
        price: Some(recode_core::model::Price {
            input: 0,
            output: 1_000_000,
            cache_read: 0,
            cache_write: 0,
        }),
        ..recode_core::ModelCaps::default()
    });
    script.steps = vec![reply];
    Arc::new(MockProvider::new("ear", script))
}

const READY: &str = "Verdict: READY\nRisk: low\nConfidence: high\nFindings:\n- None";

#[tokio::test]
async fn a_second_ear_review_that_could_pass_the_spend_ceiling_is_not_sent() {
    let dir = tempfile::tempdir().unwrap();
    let (lead, root) = free_lead(dir.path());
    let ear = ear(MockStep::text(READY));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, dir.path()).unwrap();
    agent.set_second_ear_backend(ear.clone(), "ear-model");
    agent.set_budget(ceiling(1_000));

    let error = agent.turn("Add ok()", |_| {}).await.unwrap_err();

    assert_eq!(recode_core::Coded::code(&error), "spend_limit");
    assert_eq!(lead.request_count(), 2);
    assert_eq!(ear.request_count(), 0);
}

#[tokio::test]
async fn a_second_ear_review_counts_its_cost_toward_the_spend_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let (lead, root) = free_lead(dir.path());
    let ear = ear(MockStep::text(READY).with_usage(recode_core::Usage {
        input: Some(50),
        output: Some(200),
        ..recode_core::Usage::default()
    }));
    let store = Arc::new(Store::open_in_memory().unwrap());
    let budget = ceiling(100_000);
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, dir.path()).unwrap();
    agent.set_second_ear_backend(ear.clone(), "ear-model");
    agent.set_budget(budget.clone());
    let take = agent.attach_store(store.clone(), None).await.unwrap();

    agent.turn("Add ok()", |_| {}).await.unwrap();

    assert_eq!(ear.request_count(), 1);
    assert_eq!(budget.usage().unwrap().spent_micro_usd, Some(200));
    let shared = store.ceiling_spend(&take).unwrap();
    assert_eq!(shared.claimed_micro_usd, 0);
    assert_eq!(shared.spent_micro_usd, Some(200), "settled with the take");
}

#[tokio::test]
async fn after_a_handoff_what_the_oracle_spent_for_either_take_is_counted_in_full() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = priced(vec![
        costs_200(MockStep::text("First.")),
        costs_200(MockStep::text("Second.")),
        costs_200(MockStep::text("The summary.")),
        costs_200(MockStep::text("Third.")),
        costs_200(MockStep::text("Fourth.")),
    ]);
    let budget = ceiling(1_000_000);
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(budget.clone());
    let parent = agent.attach_store(store.clone(), None).await.unwrap();
    let asked = || recode_core::Usage {
        input: Some(10),
        output: Some(10),
        ..recode_core::Usage::default()
    };
    agent.turn("Hi", |_| {}).await.unwrap();
    spend_elsewhere(&store, &parent, asked(), Some(300));
    agent.turn("Go on", |_| {}).await.unwrap();

    // The Oracle answers about the parent once more before the handoff, and about the child after.
    spend_elsewhere(&store, &parent, asked(), Some(50));
    let child = agent
        .handoff(None, &recode_core::CancellationToken::new())
        .await
        .unwrap()
        .take
        .unwrap()
        .id;
    spend_elsewhere(&store, &child, asked(), Some(300));
    agent.turn("Go on", |_| {}).await.unwrap();

    // Three turns and the summary at 200 each, and the 650 the Oracle spent.
    assert_eq!(provider.request_count(), 4);
    assert_eq!(budget.usage().unwrap().spent_micro_usd, Some(1_450));

    // Back in the parent, only what came since is new.
    spend_elsewhere(&store, &parent, asked(), Some(70));
    agent.resume_saved_take(parent.as_str()).await.unwrap();
    agent.turn("Go on", |_| {}).await.unwrap();
    let usage = budget.usage().unwrap();
    assert_eq!(usage.take_spent_micro_usd, Some(Some(1_720)));
}

#[tokio::test]
async fn a_resumed_take_counts_what_its_second_ear_spent_before_with_or_without_a_ceiling() {
    for limit in [None, Some(1_000_000)] {
        let dir = tempfile::tempdir().unwrap();
        let (lead, root) = free_lead(dir.path());
        let ear = ear(MockStep::text(READY).with_usage(recode_core::Usage {
            input: Some(50),
            output: Some(200),
            ..recode_core::Usage::default()
        }));
        let store = Arc::new(Store::open_in_memory().unwrap());
        let mut agent = Agent::new(lead, "lead-model", &root, dir.path()).unwrap();
        agent.set_second_ear_backend(ear.clone(), "ear-model");
        agent.set_budget(up_to(limit));
        let take = agent.attach_store(store.clone(), None).await.unwrap();
        agent.turn("Add ok()", |_| {}).await.unwrap();
        assert_eq!(ear.request_count(), 1, "{limit:?}");
        drop(agent);

        // A new process resumes the take; its lead costs nothing.
        let (next, _) = free_lead(dir.path());
        let budget = up_to(limit);
        let mut resumed = Agent::new(next, "lead-model", &root, dir.path()).unwrap();
        resumed.set_budget(budget.clone());
        resumed
            .attach_store(store.clone(), Some(take.to_string()))
            .await
            .unwrap();
        resumed.turn("Add ok() again", |_| {}).await.unwrap();

        // The first process's review cost 200; the resumed turn's lead is free and has no
        // Second Ear.
        let usage = budget.usage().unwrap();
        assert_eq!(usage.take_spent_micro_usd, Some(Some(200)), "{limit:?}");
        assert_eq!(usage.spent_micro_usd, Some(0), "{limit:?}");
    }
}

#[tokio::test]
async fn going_back_to_a_conversation_counts_what_it_had_cost_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let says = |text: &str| costs_200(MockStep::text(text));
    let mut agent = Agent::new(
        priced(vec![says("Other.")]),
        "model",
        dir.path(),
        dir.path(),
    )
    .unwrap();
    let other = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Something else", |_| {}).await.unwrap();
    drop(agent);

    let provider = priced(vec![
        says("One."),
        says("Two."),
        says("Three."),
        says("Four."),
    ]);
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    let budget = ceiling(10_000);
    agent.set_budget(budget.clone());
    let first = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Begin", |_| {}).await.unwrap();
    // Nothing has looked at this before the agent goes away.
    spend_elsewhere(&store, &first, recode_core::Usage::default(), Some(3));

    agent.resume_saved_take(other.as_str()).await.unwrap();
    agent.turn("Go on", |_| {}).await.unwrap();
    let usage = budget.usage().unwrap();
    assert_eq!(usage.spent_micro_usd, Some(403));
    assert_eq!(usage.take_spent_micro_usd, Some(Some(603)));

    spend_elsewhere(&store, &first, recode_core::Usage::default(), Some(5));
    agent.resume_saved_take(first.as_str()).await.unwrap();
    agent.turn("Go on", |_| {}).await.unwrap();
    let usage = budget.usage().unwrap();
    assert_eq!(usage.take_spent_micro_usd, Some(Some(808)));

    // Once more to each, with nothing new in them.
    agent.resume_saved_take(other.as_str()).await.unwrap();
    agent.turn("Go on", |_| {}).await.unwrap();
    let usage = budget.usage().unwrap();
    assert_eq!(usage.take_spent_micro_usd, Some(Some(1_008)));
}

#[tokio::test]
async fn a_resumed_run_costs_what_it_cost_and_not_what_its_take_had_cost_before() {
    for limit in [None, Some(1_000)] {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let first = priced(vec![costs_200(MockStep::text("First."))]);
        let mut agent = Agent::new(first, "model", dir.path(), dir.path()).unwrap();
        let before = up_to(limit);
        agent.set_budget(before.clone());
        let take = agent.attach_store(store.clone(), None).await.unwrap();
        agent.turn("Hi", |_| {}).await.unwrap();
        let usage = before.usage().unwrap();
        assert_eq!(usage.spent_micro_usd, Some(200), "{limit:?}");
        assert_eq!(usage.take_spent_micro_usd, None, "{limit:?}: a new take");
        drop(agent);

        let costs_20 = |text: &str| {
            MockStep::text(text).with_usage(recode_core::Usage {
                input: Some(1),
                output: Some(10),
                ..recode_core::Usage::default()
            })
        };
        let next = priced(vec![costs_20("Second."), costs_20("Third.")]);
        let budget = up_to(limit);
        let mut resumed = Agent::new(next, "model", dir.path(), dir.path()).unwrap();
        resumed.set_budget(budget.clone());
        resumed
            .attach_store(store.clone(), Some(take.to_string()))
            .await
            .unwrap();
        resumed.turn("Go on", |_| {}).await.unwrap();

        let usage = budget.usage().unwrap();
        assert_eq!(usage.output_tokens, Some(10), "{limit:?}");
        assert_eq!(usage.spent_micro_usd, Some(20), "{limit:?}");
        assert_eq!(usage.take_spent_micro_usd, Some(Some(220)), "{limit:?}");

        // What the dashboard's Oracle asks for the take while the run lasts is in both.
        spend_elsewhere(&store, &take, recode_core::Usage::default(), Some(5));
        resumed.turn("Go on", |_| {}).await.unwrap();
        let usage = budget.usage().unwrap();
        assert_eq!(usage.spent_micro_usd, Some(45), "{limit:?}");
        assert_eq!(usage.take_spent_micro_usd, Some(Some(245)), "{limit:?}");
    }
}
