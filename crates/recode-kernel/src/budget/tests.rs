use super::*;

fn limits(max_requests: u32, output_per_request: u32) -> Limits {
    Limits::new(max_requests, output_per_request).unwrap()
}

#[test]
fn zero_limits_and_an_oversized_reservation_are_refused() {
    assert_eq!(Limits::new(0, 1), Err(InvalidLimits));
    assert_eq!(Limits::new(1, 0), Err(InvalidLimits));
    let ok = limits(1, 1);
    assert_eq!(ok.with_requested_output(Some(0)), Err(InvalidLimits));
    assert_eq!(ok.with_spend_ceiling(Some(0)), Err(InvalidLimits));
    for (max_micro_usd, per_request_micro_usd) in [(0, 1), (1, 0), (1, 2)] {
        let reservation = Reservation {
            max_micro_usd,
            per_request_micro_usd,
        };
        assert_eq!(ok.with_reservation(Some(reservation)), Err(InvalidLimits));
    }
}

#[test]
fn admission_grants_the_smaller_of_the_per_request_cap_and_what_is_left() {
    let budget = Budget::new(limits(5, 10).with_requested_output(Some(15)).unwrap());
    let (budget, first) = budget.admit().unwrap();
    let (budget, second) = budget.admit().unwrap();
    assert_eq!((first, second), (10, 5));
    assert_eq!(budget.admit(), Err(Refusal::Output));
}

#[test]
fn the_spend_ceiling_refuses_at_the_ceiling_not_after_it() {
    let ceiling = limits(5, 10).with_spend_ceiling(Some(300)).unwrap();
    let below = Budget::new(ceiling).record_spend(Some(299));
    assert!(below.admit_estimated(Some(1)).is_ok());
    let at = below.record_spend(Some(1));
    assert_eq!(
        at.admit_estimated(Some(0)),
        Err(Refusal::SpendReached { ceiling: 300 })
    );
    assert_eq!(
        at.check_spend(),
        Err(Refusal::SpendReached { ceiling: 300 })
    );
    let unknown = below.record_spend(None);
    assert_eq!(unknown.admit_estimated(Some(0)), Err(Refusal::SpendUnknown));
    let overflow = below.record_spend(Some(u64::MAX));
    assert_eq!(
        overflow.admit_estimated(Some(0)),
        Err(Refusal::SpendUnknown)
    );
}

#[test]
fn finishing_with_nothing_in_flight_is_refused() {
    let budget = Budget::new(limits(5, 10));
    let reply = Reply::Completed(Report::default());
    assert_eq!(budget.finish(reply), Err(NothingInFlight));
    let (admitted, _) = budget.admit().unwrap();
    let done = admitted.finish(reply).unwrap();
    assert_eq!(done.finish(reply), Err(NothingInFlight));
}

#[test]
fn token_totals_are_unknown_until_every_request_has_reported_them() {
    let reply = Reply::Completed(Report {
        input: Some(3),
        output: None,
        ..Report::default()
    });
    let (budget, _) = Budget::new(limits(5, 10)).admit().unwrap();
    assert_eq!(budget.usage().input_tokens, None, "a request is in flight");
    let budget = budget.finish(reply).unwrap();
    assert_eq!(budget.usage().input_tokens, Some(3));
    assert_eq!(budget.usage().output_tokens, None, "never reported");
    let (budget, _) = budget.admit().unwrap();
    let budget = budget
        .finish(Reply::Failed {
            cost_micro_usd: Some(0),
        })
        .unwrap();
    assert_eq!(budget.usage().input_tokens, None, "a request failed");
    assert_eq!(
        budget.usage().spent_micro_usd,
        None,
        "the reply had no cost"
    );
}

fn ceiling(max_requests: u32, ceiling: u64) -> Budget {
    Budget::new(
        limits(max_requests, 10)
            .with_spend_ceiling(Some(ceiling))
            .unwrap(),
    )
}

fn cost(cost_micro_usd: u64) -> Reply {
    Reply::Completed(Report {
        cost_micro_usd: Some(cost_micro_usd),
        ..Report::default()
    })
}

#[test]
fn a_request_is_admitted_only_when_its_own_worst_case_fits_under_the_ceiling() {
    let budget = ceiling(5, 300).record_spend(Some(100));
    assert_eq!(
        budget.admit_estimated(Some(201)),
        Err(Refusal::SpendReached { ceiling: 300 })
    );
    let (full, _) = budget.admit_estimated(Some(200)).unwrap();
    assert_eq!(
        full.admit_estimated(Some(0)),
        Err(Refusal::SpendReached { ceiling: 300 })
    );
}

#[test]
fn room_is_checked_against_the_spend_and_what_requests_in_flight_hold() {
    let (budget, _) = ceiling(5, 300)
        .record_spend(Some(100))
        .admit_estimated(Some(50))
        .unwrap();
    assert_eq!(budget.check_room(Some(150)), Ok(()));
    assert_eq!(
        budget.check_room(Some(151)),
        Err(Refusal::SpendReached { ceiling: 300 })
    );
    assert_eq!(budget.check_room(None), Err(Refusal::Unpriced));
    assert_eq!(
        budget.record_spend(None).check_room(Some(1)),
        Err(Refusal::SpendUnknown)
    );
    assert_eq!(
        budget.check_room(Some(u64::MAX)),
        Err(Refusal::SpendReached { ceiling: 300 })
    );
    assert_eq!(Budget::new(limits(5, 10)).check_room(None), Ok(()));
    assert_eq!(budget.usage(), budget.usage(), "a check changes nothing");
}

#[test]
fn under_a_ceiling_a_request_with_no_worst_case_is_refused() {
    assert_eq!(ceiling(5, 300).admit(), Err(Refusal::Unpriced));
    assert_eq!(
        ceiling(5, 300).admit_estimated(None),
        Err(Refusal::Unpriced)
    );
    assert!(Budget::new(limits(5, 10)).admit().is_ok());
}

#[test]
fn requests_in_flight_together_cannot_pass_the_ceiling_on_their_estimates() {
    // Eight helpers at once, each at most 40, under a ceiling of 100: two fit, as a third
    // would hold 120, so the rest wait.
    let mut budget = ceiling(20, 100);
    let mut admitted = 0;
    for _ in 0..8 {
        if let Ok((next, _)) = budget.admit_estimated(Some(40)) {
            budget = next;
            admitted += 1;
        }
    }
    assert_eq!(admitted, 2);
    assert_eq!(budget.usage().in_flight_estimate_micro_usd, 80);
    assert_eq!(
        budget.admit_estimated(Some(40)),
        Err(Refusal::SpendReached { ceiling: 100 })
    );
    assert!(budget.admit_estimated(Some(20)).is_ok());
    assert!(budget.check_spend().is_ok());
}

#[test]
fn a_finish_releases_its_estimate_and_counts_the_measured_cost_even_above_it() {
    let (budget, _) = ceiling(5, 100).admit_estimated(Some(30)).unwrap();
    let (budget, _) = budget.admit_estimated(Some(30)).unwrap();
    let budget = budget.finish_estimated(cost(75), Some(30)).unwrap();
    let usage = budget.usage();
    assert_eq!(usage.in_flight_estimate_micro_usd, 30);
    assert_eq!(usage.spent_micro_usd, Some(75));
    // 75 spent and 30 held reach 100: the next request waits for the one in flight.
    assert_eq!(
        budget.admit_estimated(Some(30)),
        Err(Refusal::SpendReached { ceiling: 100 })
    );
    let budget = budget.finish_estimated(cost(10), Some(30)).unwrap();
    assert_eq!(budget.usage().in_flight_estimate_micro_usd, 0);
    assert_eq!(budget.usage().spent_micro_usd, Some(85));
    // 85 is spent, so only a request of at most 15 still fits.
    assert_eq!(
        budget.admit_estimated(Some(16)),
        Err(Refusal::SpendReached { ceiling: 100 })
    );
    assert!(budget.admit_estimated(Some(15)).is_ok());
}

#[test]
fn an_unbilled_failure_releases_its_estimate_and_an_ambiguous_one_makes_spend_unknown() {
    let (budget, _) = ceiling(5, 100).admit_estimated(Some(30)).unwrap();
    let unbilled = budget
        .finish_estimated(
            Reply::Failed {
                cost_micro_usd: Some(0),
            },
            Some(30),
        )
        .unwrap();
    assert_eq!(unbilled.usage().spent_micro_usd, Some(0));
    assert_eq!(unbilled.usage().in_flight_estimate_micro_usd, 0);
    let ambiguous = budget
        .finish_estimated(
            Reply::Failed {
                cost_micro_usd: None,
            },
            Some(30),
        )
        .unwrap();
    assert_eq!(ambiguous.usage().spent_micro_usd, None);
    assert_eq!(
        ambiguous.admit_estimated(Some(1)),
        Err(Refusal::SpendUnknown)
    );
}

#[test]
fn a_finish_cannot_take_back_more_than_is_held() {
    let budget = ceiling(5, 100);
    assert_eq!(
        budget.finish_estimated(cost(1), Some(1)),
        Err(FinishRefusal::NothingInFlight)
    );
    let (one, _) = budget.admit_estimated(Some(10)).unwrap();
    assert_eq!(
        one.finish_estimated(cost(1), Some(11)),
        Err(FinishRefusal::EstimateNotHeld)
    );
    // The last request in flight must give back everything still held.
    assert_eq!(
        one.finish_estimated(cost(1), Some(9)),
        Err(FinishRefusal::EstimateNotHeld)
    );
    assert_eq!(one.finish(cost(1)), Err(NothingInFlight));
    assert_eq!(
        one.admit_estimated(Some(u64::MAX)),
        Err(Refusal::EstimateOverflow)
    );
    // Without a ceiling, an unestimated request finishes while an estimated one is in flight.
    let (one, _) = Budget::new(limits(5, 10))
        .admit_estimated(Some(10))
        .unwrap();
    let (two, _) = one.admit().unwrap();
    assert!(two.finish(cost(1)).is_ok());
}

#[test]
fn without_a_ceiling_requests_need_no_estimate() {
    let budget = Budget::new(limits(5, 10)).record_spend(Some(99));
    let (budget, _) = budget.admit().unwrap();
    let (budget, _) = budget.admit().unwrap();
    assert_eq!(budget.usage().in_flight_estimate_micro_usd, 0);
    assert!(budget.within_limits());
    assert_eq!(budget.fuse_status(), FuseStatus::Uncapped);
}

#[test]
fn fuse_trips_at_ceiling_and_monotonic_cap_bump_rearms_preserving_spend() {
    let budget = ceiling(5, 100_000);
    assert_eq!(
        budget.fuse_status(),
        FuseStatus::Armed {
            spent_micro_usd: 0,
            ceiling_micro_usd: 100_000,
            in_flight_estimate_micro_usd: 0,
            remaining_micro_usd: 100_000,
        }
    );

    let (inflight, _) = budget.admit_estimated(Some(60_000)).unwrap();
    let settled = inflight
        .finish_estimated(cost(100_000), Some(60_000))
        .unwrap();
    assert_eq!(
        settled.fuse_status(),
        FuseStatus::Tripped {
            reason: FuseTripReason::CeilingReached,
            spent_micro_usd: Some(100_000),
            ceiling_micro_usd: 100_000,
            in_flight_estimate_micro_usd: 0,
        }
    );
    assert_eq!(
        settled.admit_estimated(Some(1)),
        Err(Refusal::SpendReached { ceiling: 100_000 })
    );

    // Lower or equal cap bumps are refused.
    assert_eq!(settled.bump_spend_ceiling(0), Err(BumpRefusal::ZeroCeiling));
    assert_eq!(
        settled.bump_spend_ceiling(100_000),
        Err(BumpRefusal::NotHigher {
            current: 100_000,
            requested: 100_000,
        })
    );
    assert_eq!(
        settled.bump_spend_ceiling(50_000),
        Err(BumpRefusal::NotHigher {
            current: 100_000,
            requested: 50_000,
        })
    );

    // Bumping to $0.25 re-arms the fuse while preserving exact spent_micro_usd.
    let bumped = settled.bump_spend_ceiling(250_000).unwrap();
    assert_eq!(bumped.limits().spend_ceiling(), Some(250_000));
    assert_eq!(bumped.usage().spent_micro_usd, Some(100_000));
    assert_eq!(
        bumped.fuse_status(),
        FuseStatus::Armed {
            spent_micro_usd: 100_000,
            ceiling_micro_usd: 250_000,
            in_flight_estimate_micro_usd: 0,
            remaining_micro_usd: 150_000,
        }
    );
    assert!(bumped.admit_estimated(Some(50_000)).is_ok());

    // Unknown spend trips the fuse and refuses cap bumps.
    let unknown = bumped.record_spend(None);
    assert_eq!(
        unknown.fuse_status(),
        FuseStatus::Tripped {
            reason: FuseTripReason::SpendUnknown,
            spent_micro_usd: None,
            ceiling_micro_usd: 250_000,
            in_flight_estimate_micro_usd: 0,
        }
    );
    assert_eq!(
        unknown.bump_spend_ceiling(500_000),
        Err(BumpRefusal::SpendUnknown)
    );
}

#[test]
fn checkpoint_requires_settled_budget_and_roundtrips_cleanly() {
    let budget = ceiling(5, 100_000);
    let (inflight, _) = budget.admit_estimated(Some(40_000)).unwrap();
    assert_eq!(
        inflight.checkpoint(),
        Err(CheckpointError::RequestsInFlight)
    );

    let settled = inflight
        .finish_estimated(cost(100_000), Some(40_000))
        .unwrap();
    let cp = settled.checkpoint().unwrap();
    let restored = Budget::restore_checkpoint(cp).unwrap();
    assert_eq!(restored.usage().spent_micro_usd, Some(100_000));
    assert_eq!(restored.limits(), settled.limits());
    assert_eq!(restored.fuse_status(), settled.fuse_status());

    // Bumping after restoring from checkpoint works seamlessly.
    let resumed = restored.bump_spend_ceiling(250_000).unwrap();
    assert_eq!(resumed.usage().spent_micro_usd, Some(100_000));
    assert!(resumed.admit_estimated(Some(50_000)).is_ok());

    // Corrupt checkpoint exceeding max_requests is rejected.
    let mut bad = cp;
    bad.completed = 10;
    assert_eq!(
        Budget::restore_checkpoint(bad),
        Err(CheckpointError::InvalidState)
    );
}
