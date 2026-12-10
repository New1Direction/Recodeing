//! Requests counted against a take's spend ceiling by every agent and process at once.

use super::*;
use recode_core::{Gain, ModelRef, TakeId};
use recode_store::{NewTake, SpendClaim, Store};
use std::sync::Arc;
use std::time::Duration;

fn ceiling(limit: u64) -> Arc<RunBudget> {
    Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 100,
            output_per_request: 1024,
            max_requested_output: None,
        })
        .unwrap()
        .with_spend_limit(Some(limit))
        .unwrap(),
    )
}

fn take_in(store: &Store) -> TakeId {
    store
        .create_take(&NewTake::new(
            "/project",
            "/project",
            Gain::Hot,
            ModelRef::new("mock", "model"),
        ))
        .unwrap()
        .id
}

fn target(store: &Arc<Store>, take: &TakeId) -> SpendTarget {
    SpendTarget {
        store: store.clone(),
        take: take.clone(),
    }
}

fn reported(output: u64) -> Usage {
    Usage {
        input: Some(0),
        output: Some(output),
        cache_read: Some(0),
        cache_write: Some(0),
        reasoning: None,
        web_searches: None,
    }
}

/// Wait for a claim ended by a drop, which goes to the store on a blocking thread.
async fn until(store: &Store, take: &TakeId, done: impl Fn(&recode_store::CeilingSpend) -> bool) {
    for _ in 0..200 {
        if done(&store.ceiling_spend(take).unwrap()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{:?}", store.ceiling_spend(take).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn fifty_requests_sent_at_once_never_claim_more_than_the_ceiling() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = ceiling(1_000);
    let barrier = Arc::new(tokio::sync::Barrier::new(50));
    // Each request may cost 30, so 50 of them would claim 1,500 together. 33 fit in 1,000.
    let requests: Vec<_> = (0..50)
        .map(|_| {
            let (budget, barrier, target) =
                (budget.clone(), barrier.clone(), target(&store, &take));
            tokio::spawn(async move {
                let permit = budget.admit_claimed(Some(30), Some(&target), false).await;
                barrier.wait().await;
                let Ok(mut permit) = permit else {
                    return permit.err().map(|error| error.code());
                };
                permit.mark_sent();
                let claim = permit.settle(Some(&reported(10)), Some(10)).unwrap();
                end_claim(claim, false, Some(10)).await.unwrap();
                None
            })
        })
        .collect();
    let mut refused = Vec::new();
    for request in requests {
        refused.extend(request.await.unwrap());
    }

    assert_eq!(refused.len(), 17, "{refused:?}");
    assert!(refused.iter().all(|code| *code == "spend_limit"));
    let shared = store.ceiling_spend(&take).unwrap();
    assert_eq!(shared.spent_micro_usd, Some(330), "33 replies of 10 each");
    assert_eq!(shared.claimed_micro_usd, 0);
    let usage = budget.usage().unwrap();
    assert_eq!(usage.spent_micro_usd, Some(330));
    assert_eq!(usage.in_flight_estimate_micro_usd, 0);
}

#[tokio::test]
async fn a_claim_made_by_another_process_counts_against_a_request_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let here = Arc::new(Store::open(&path).unwrap());
    let elsewhere = Store::open(&path).unwrap();
    let take = take_in(&here);
    elsewhere
        .claim_spend(&SpendClaim {
            take: take.clone(),
            ceiling_micro_usd: 1_000,
            worst_case_micro_usd: 900,
            journaled: true,
        })
        .unwrap()
        .unwrap();
    let budget = ceiling(1_000);

    let refused = budget
        .admit_claimed(Some(200), Some(&target(&here, &take)), true)
        .await
        .err()
        .unwrap();
    assert_eq!(refused.code(), "spend_limit");
    assert_eq!(
        budget.usage().unwrap().admitted_requests,
        0,
        "the refusal counts nothing"
    );
    assert!(
        budget
            .admit_claimed(Some(100), Some(&target(&here, &take)), true)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn under_a_ceiling_a_request_to_a_model_with_no_price_is_refused_before_it_claims() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = ceiling(1_000);

    let refused = budget
        .admit_claimed(None, Some(&target(&store, &take)), true)
        .await
        .err()
        .unwrap();

    assert_eq!(refused.code(), "spend_unpriced");
    assert!(BudgetError::stopped_before_sending(refused.code()));
    assert_eq!(store.ceiling_spend(&take).unwrap().claimed_micro_usd, 0);
    assert_eq!(budget.usage().unwrap().admitted_requests, 0);
}

#[tokio::test]
async fn a_journaled_claim_is_released_and_an_unjournaled_one_keeps_its_cost() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = ceiling(1_000);
    let here = target(&store, &take);

    let mut journaled = budget
        .admit_claimed(Some(300), Some(&here), true)
        .await
        .unwrap();
    let mut helper = budget
        .admit_claimed(Some(300), Some(&here), false)
        .await
        .unwrap();
    assert_eq!(store.ceiling_spend(&take).unwrap().claimed_micro_usd, 600);
    journaled.mark_sent();
    helper.mark_sent();
    let claim = journaled.settle(Some(&reported(40)), Some(40)).unwrap();
    end_claim(claim, true, Some(40)).await.unwrap();
    let claim = helper.settle(Some(&reported(70)), Some(70)).unwrap();
    end_claim(claim, false, Some(70)).await.unwrap();

    let shared = store.ceiling_spend(&take).unwrap();
    // The journaled request's 40 reaches the take's totals with its model call, not here.
    assert_eq!(shared.spent_micro_usd, Some(70));
    assert_eq!(shared.claimed_micro_usd, 0);
}

#[tokio::test]
async fn a_dropped_request_releases_its_claim_before_sending_and_makes_spend_unknown_after() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = ceiling(1_000);
    let here = target(&store, &take);

    drop(
        budget
            .admit_claimed(Some(300), Some(&here), false)
            .await
            .unwrap(),
    );
    until(&store, &take, |spend| spend.claimed_micro_usd == 0).await;
    assert_eq!(store.ceiling_spend(&take).unwrap().spent_micro_usd, Some(0));

    let mut sent = budget
        .admit_claimed(Some(300), Some(&here), false)
        .await
        .unwrap();
    sent.mark_sent();
    drop(sent);
    until(&store, &take, |spend| spend.claimed_micro_usd == 0).await;
    assert_eq!(
        store.ceiling_spend(&take).unwrap().spent_micro_usd,
        None,
        "it may have been billed"
    );
    let refused = budget
        .admit_claimed(Some(1), Some(&here), false)
        .await
        .err()
        .unwrap();
    assert_eq!(refused.code(), "spend_unknown");
}

#[tokio::test]
async fn a_summary_and_the_requests_in_flight_count_against_each_other() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = ceiling(1_000);
    let here = target(&store, &take);

    let request = budget
        .admit_claimed(Some(600), Some(&here), false)
        .await
        .unwrap();
    let refused = budget
        .admit_summary(Some(500), Some(&here))
        .await
        .err()
        .unwrap();
    assert_eq!(refused.code(), "spend_limit");
    let mut summary = budget.admit_summary(Some(400), Some(&here)).await.unwrap();
    assert_eq!(store.ceiling_spend(&take).unwrap().claimed_micro_usd, 1_000);
    assert_eq!(
        budget.admit(Some(1)).err().map(|error| error.code()),
        Some("spend_limit"),
        "the summary's 400 is counted in memory too"
    );

    summary.mark_sent();
    summary.finish(Some(100)).await.unwrap();
    drop(request);
    until(&store, &take, |spend| spend.claimed_micro_usd == 0).await;
    assert_eq!(
        store.ceiling_spend(&take).unwrap().spent_micro_usd,
        Some(100)
    );
    assert_eq!(budget.usage().unwrap().spent_micro_usd, Some(100));
    assert!(budget.admit(Some(900)).is_ok());
}

#[tokio::test]
async fn without_a_ceiling_nothing_is_claimed_and_a_request_needs_no_price() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 10,
            output_per_request: 1024,
            max_requested_output: None,
        })
        .unwrap(),
    );
    let here = target(&store, &take);

    let permit = budget.admit_claimed(None, Some(&here), true).await.unwrap();
    let summary = budget.admit_summary(None, Some(&here)).await.unwrap();

    assert_eq!(store.ceiling_spend(&take).unwrap().claimed_micro_usd, 0);
    drop((permit, summary));
}

#[tokio::test]
async fn a_journaled_claim_ends_with_the_write_that_journals_its_request() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = ceiling(1_000);
    let here = target(&store, &take);
    let ended = |journaled: bool| {
        let budget = budget.clone();
        let here = here.clone();
        async move {
            let mut permit = budget
                .admit_claimed(Some(300), Some(&here), true)
                .await
                .unwrap();
            permit.mark_sent();
            let claim = permit.settle(None, Some(10)).unwrap().unwrap();
            // Called on the blocking thread that writes the journal, so a turn dropped while it
            // waits for that write cannot end the claim any other way.
            tokio::task::spawn_blocking(move || claim.end_journaled(journaled))
                .await
                .unwrap()
                .unwrap();
        }
    };

    ended(true).await;
    let spend = store.ceiling_spend(&take).unwrap();
    assert_eq!(spend.claimed_micro_usd, 0);
    assert_eq!(
        spend.spent_micro_usd,
        Some(0),
        "its cost is in the journal, not here"
    );

    ended(false).await;
    let spend = store.ceiling_spend(&take).unwrap();
    assert_eq!(spend.claimed_micro_usd, 0);
    assert_eq!(
        spend.spent_micro_usd, None,
        "not journaled, so it may have been billed"
    );
}

#[tokio::test]
async fn a_request_refused_here_after_claiming_leaves_nothing_claimed() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = take_in(&store);
    let budget = Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 1,
            output_per_request: 1024,
            max_requested_output: None,
        })
        .unwrap()
        .with_spend_limit(Some(1_000))
        .unwrap(),
    );
    budget.reserve().unwrap();

    let refused = budget
        .admit_claimed(Some(300), Some(&target(&store, &take)), false)
        .await
        .err()
        .unwrap();

    assert_eq!(refused.code(), "request_limit");
    assert_eq!(
        store.ceiling_spend(&take).unwrap().claimed_micro_usd,
        0,
        "released before the refusal comes back"
    );
}

/// Takes the store's busy timeout, ten seconds: another connection holds the write lock that long.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claim_whose_end_cannot_be_written_is_ended_again_when_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let take = take_in(&store);
    let budget = ceiling(1_000);
    let mut permit = budget
        .admit_claimed(Some(300), Some(&target(&store, &take)), false)
        .await
        .unwrap();
    permit.mark_sent();
    let claim = permit.settle(None, Some(40)).unwrap().unwrap();
    let lock = rusqlite::Connection::open(&path).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();

    let failed = claim.settle(Some(40)).await.err().unwrap();
    assert_eq!(failed.code(), "spend_meter_unavailable");
    lock.execute_batch("COMMIT").unwrap();

    until(&store, &take, |spend| spend.claimed_micro_usd == 0).await;
    assert_eq!(
        store.ceiling_spend(&take).unwrap().spent_micro_usd,
        Some(40),
        "ended again as it was meant to end"
    );
}
