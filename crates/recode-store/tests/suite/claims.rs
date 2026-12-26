//! Spend claims: the worst case of each request in flight, counted against a take's ceiling by
//! every process that sends requests for it.

use crate::common::{memory, model, new_take, open, plain_take};
use recode_core::{Channel, Coded, RunId, StopReason, TakeId, Usage};
use recode_store::{
    ClaimRefused, ModelCallDone, ModelCallStart, NewTake, SpendClaim, Store, TakeKind,
};
use std::sync::{Arc, Barrier};

const CEILING: u64 = 1_000;

fn claim(take: &TakeId, worst_case: u64) -> SpendClaim {
    SpendClaim {
        take: take.clone(),
        ceiling_micro_usd: CEILING,
        worst_case_micro_usd: worst_case,
        journaled: false,
    }
}

/// Journal one finished request of `take`, at `cost` (`None`: unknown).
fn spend(store: &Store, take: &TakeId, cost: Option<u64>) {
    let run = RunId::new();
    store.start_run(take, &run).unwrap();
    let start = ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: "hash".into(),
    };
    let call = store.model_call_sent(&run, &start).unwrap();
    let done = ModelCallDone {
        usage: Usage::default(),
        stop: StopReason::EndTurn,
        cost_micro_usd: cost,
        served_by: None,
    };
    store.model_call_completed(call, &done, None).unwrap();
}

#[test]
fn a_claim_is_granted_only_while_its_worst_case_still_fits_under_the_ceiling() {
    let store = memory();
    let take = new_take(&store).id;

    assert!(store.claim_spend(&claim(&take, 400)).unwrap().is_ok());
    assert!(store.claim_spend(&claim(&take, 400)).unwrap().is_ok());
    assert_eq!(
        store.claim_spend(&claim(&take, 300)).unwrap(),
        Err(ClaimRefused::Reached {
            ceiling_micro_usd: CEILING,
            spent_micro_usd: 0,
            claimed_micro_usd: 800,
        })
    );
    assert!(store.claim_spend(&claim(&take, 200)).unwrap().is_ok());
    assert_eq!(store.ceiling_spend(&take).unwrap().claimed_micro_usd, 1_000);
}

#[test]
fn fifty_claims_from_separate_processes_never_pass_the_ceiling_together() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let take = new_take(&open(&path)).id;
    let start = Arc::new(Barrier::new(50));
    let granted: usize = (0..50)
        .map(|_| {
            let (path, take, start) = (path.clone(), take.clone(), start.clone());
            std::thread::spawn(move || {
                let store = Store::open(&path).unwrap();
                start.wait();
                store.claim_spend(&claim(&take, 30)).unwrap().is_ok()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| usize::from(thread.join().unwrap()))
        .sum();

    // 50 requests of 30 would claim 1,500; only 33 fit under 1,000.
    assert_eq!(granted, 33);
    let spend = open(&path).ceiling_spend(&take).unwrap();
    assert!(spend.claimed_micro_usd <= CEILING, "{spend:?}");
}

#[test]
fn a_released_claim_frees_its_room_and_a_settled_one_counts_its_cost() {
    let store = memory();
    let take = new_take(&store).id;

    let first = store.claim_spend(&claim(&take, 600)).unwrap().unwrap();
    assert!(store.claim_spend(&claim(&take, 600)).unwrap().is_err());
    store.release_claim(first).unwrap();
    let second = store.claim_spend(&claim(&take, 600)).unwrap().unwrap();
    store.settle_claim(second, Some(250)).unwrap();

    let spend = store.ceiling_spend(&take).unwrap();
    assert_eq!(
        (spend.spent_micro_usd, spend.claimed_micro_usd),
        (Some(250), 0)
    );
    assert!(store.claim_spend(&claim(&take, 800)).unwrap().is_err());
    assert!(store.claim_spend(&claim(&take, 750)).unwrap().is_ok());
    assert_eq!(
        store.release_claim(first).unwrap_err().code(),
        "claim_not_open"
    );
    assert_eq!(
        store.settle_claim(second, None).unwrap_err().code(),
        "claim_not_open"
    );
}

#[test]
fn the_take_and_its_overdubs_count_toward_its_ceiling() {
    let store = memory();
    let take = new_take(&store).id;
    let overdub = store
        .create_take(&plain_take().child_of(TakeKind::Overdub, take.clone(), None))
        .unwrap()
        .id;
    spend(&store, &take, Some(300));
    spend(&store, &overdub, Some(400));

    assert_eq!(
        store.ceiling_spend(&take).unwrap().spent_micro_usd,
        Some(700)
    );
    assert!(store.claim_spend(&claim(&take, 301)).unwrap().is_err());
    assert!(store.claim_spend(&claim(&take, 300)).unwrap().is_ok());
}

#[test]
fn an_unknown_cost_anywhere_refuses_every_claim() {
    let store = memory();
    let settled_unknown = new_take(&store).id;
    let id = store
        .claim_spend(&claim(&settled_unknown, 10))
        .unwrap()
        .unwrap();
    store.settle_claim(id, None).unwrap();
    assert_eq!(
        store.claim_spend(&claim(&settled_unknown, 10)).unwrap(),
        Err(ClaimRefused::Unknown)
    );

    let unpriced_overdub = new_take(&store).id;
    let overdub = store
        .create_take(
            &NewTake::new("/w/app", "/w/app", recode_core::Gain::Warm, model()).child_of(
                TakeKind::Overdub,
                unpriced_overdub.clone(),
                None,
            ),
        )
        .unwrap()
        .id;
    spend(&store, &overdub, None);
    assert_eq!(
        store.claim_spend(&claim(&unpriced_overdub, 10)).unwrap(),
        Err(ClaimRefused::Unknown)
    );
    assert_eq!(
        store
            .ceiling_spend(&unpriced_overdub)
            .unwrap()
            .spent_micro_usd,
        None
    );
}

#[test]
fn recovery_releases_a_dead_processes_journaled_claims_and_settles_the_rest_as_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let survivor = open(&path);
    let (journaled_take, helper_take) = (new_take(&survivor).id, new_take(&survivor).id);
    {
        let doomed = open(&path);
        let journaled = SpendClaim {
            journaled: true,
            ..claim(&journaled_take, 500)
        };
        doomed.claim_spend(&journaled).unwrap().unwrap();
        doomed
            .claim_spend(&claim(&helper_take, 500))
            .unwrap()
            .unwrap();
        // `doomed` is dropped with both claims open: the process "exits".
    }

    let recovery = survivor.recover().unwrap();

    assert_eq!(recovery.unsettled_claims, 1);
    let journaled = survivor.ceiling_spend(&journaled_take).unwrap();
    assert_eq!(
        (journaled.spent_micro_usd, journaled.claimed_micro_usd),
        (Some(0), 0)
    );
    assert_eq!(
        survivor.claim_spend(&claim(&helper_take, 10)).unwrap(),
        Err(ClaimRefused::Unknown)
    );
}

#[test]
fn a_claim_on_a_take_that_does_not_exist_is_refused() {
    let store = memory();
    let missing = crate::common::take_id(9);
    assert_eq!(
        store.claim_spend(&claim(&missing, 10)).unwrap_err().code(),
        "no_such_take"
    );
}

#[test]
fn a_request_sent_with_no_ceiling_keeps_its_cost_with_the_take_once_settled() {
    let store = memory();
    let take = new_take(&store).id;

    let tracked = store.track_spend(&take).unwrap();
    assert_eq!(
        store.ceiling_spend(&take).unwrap().claimed_micro_usd,
        0,
        "it holds no room"
    );
    store.settle_claim(tracked, Some(120)).unwrap();
    let unknown = store.track_spend(&take).unwrap();
    assert_eq!(store.settled_spend(&take).unwrap().unknown_costs, 0);
    store.settle_claim(unknown, None).unwrap();

    let settled = store.settled_spend(&take).unwrap();
    assert_eq!(
        (settled.known_cost_micro_usd, settled.unknown_costs),
        (120, 1)
    );
    assert_eq!(store.ceiling_spend(&take).unwrap().spent_micro_usd, None);
    assert_eq!(
        store
            .track_spend(&crate::common::take_id(9))
            .unwrap_err()
            .code(),
        "no_such_take"
    );
}

/// Going back does not give the money back, however often, and what the first take spends later or
/// has in flight counts as well. A helper's take is no such line: its own ceiling is its own.
#[test]
fn a_take_made_by_going_back_counts_what_the_one_before_it_spent() {
    let store = memory();
    let first = new_take(&store);
    let message = recode_core::Message::user("go");
    store.append_message(&first.id, &message).unwrap();
    spend(&store, &first.id, Some(400));
    let second = store.take_before(&first.id, &message.id).unwrap();
    store.append_message(&second.id, &message).unwrap();
    spend(&store, &second.id, Some(300));
    let third = store.take_before(&second.id, &message.id).unwrap();
    let spent = |take: &TakeId| store.ceiling_spend(take).unwrap().spent_micro_usd;
    assert_eq!(
        (spent(&first.id), spent(&second.id)),
        (Some(400), Some(700))
    );
    assert_eq!(spent(&third.id), Some(700));

    assert!(store.claim_spend(&claim(&third.id, 300)).unwrap().is_ok());
    assert!(
        store.claim_spend(&claim(&third.id, 1)).unwrap().is_err(),
        "400 + 300 + 300 is all there is"
    );
    // One request of unknown cost makes the whole line unknown.
    let lost = store.track_spend(&first.id).unwrap();
    store.settle_claim(lost, None).unwrap();
    assert_eq!(spent(&third.id), None);

    let helper = plain_take();
    let helper = helper.child_of(TakeKind::Overdub, first.id.clone(), None);
    let helper = store.create_take(&helper).unwrap();
    assert_eq!(spent(&helper.id), Some(0));
}
