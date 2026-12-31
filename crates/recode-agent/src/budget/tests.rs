use super::*;
use std::sync::Arc;

#[test]
fn only_limits_checked_before_sending_count_as_stopped_before_sending() {
    for limit in [
        BudgetError::RequestsExhausted(1),
        BudgetError::OutputExhausted,
        BudgetError::CostExhausted,
    ] {
        assert!(BudgetError::stopped_before_sending(limit.code()));
    }
    for other in [BudgetError::Invalid, BudgetError::Unavailable] {
        assert!(!BudgetError::stopped_before_sending(other.code()));
    }
}

#[test]
fn estimated_cost_reservations_are_atomic_and_not_refunded() {
    let budget = Arc::new(
        RunBudget::with_cost_reservation(
            RunLimits {
                max_requests: 20,
                output_per_request: 100,
                max_requested_output: None,
            },
            Some(CostReservation {
                max_micro_usd: 250,
                per_request_micro_usd: 100,
            }),
        )
        .unwrap(),
    );
    let workers: Vec<_> = (0..10)
        .map(|_| {
            let budget = budget.clone();
            std::thread::spawn(move || budget.reserve().is_ok())
        })
        .collect();
    assert_eq!(
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .filter(|success| *success)
            .count(),
        2
    );
    budget.finish(None, None).unwrap();
    assert!(matches!(budget.reserve(), Err(BudgetError::CostExhausted)));
    let usage = budget.usage().unwrap();
    assert_eq!(usage.reserved_micro_usd, Some(200));
    assert_eq!(usage.reservation_limit_micro_usd, Some(250));
}

#[test]
fn concurrent_reservations_cannot_exceed_shared_limits() {
    let budget = Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 3,
            output_per_request: 100,
            max_requested_output: Some(250),
        })
        .unwrap(),
    );
    let workers: Vec<_> = (0..20)
        .map(|_| {
            let budget = budget.clone();
            std::thread::spawn(move || budget.reserve().ok())
        })
        .collect();
    let mut admitted: Vec<_> = workers
        .into_iter()
        .filter_map(|worker| worker.join().unwrap())
        .collect();
    admitted.sort_unstable();
    assert_eq!(admitted, vec![50, 100, 100]);
    let usage = budget.usage().unwrap();
    assert_eq!(usage.admitted_requests, 3);
    assert_eq!(usage.in_flight_requests, 3);
    assert_eq!(usage.requested_output_tokens, 250);
    assert_eq!(usage.input_tokens, None);
}

#[test]
fn reports_unknown_for_missing_or_failed_usage_and_never_refunds() {
    let budget = RunBudget::new(RunLimits {
        max_requests: 3,
        output_per_request: 100,
        max_requested_output: Some(200),
    })
    .unwrap();
    assert_eq!(budget.reserve().unwrap(), 100);
    budget
        .finish(
            Some(&Usage {
                input: Some(12),
                output: Some(4),
                cache_read: Some(3),
                reasoning: Some(2),
                ..Usage::default()
            }),
            None,
        )
        .unwrap();
    assert_eq!(budget.usage().unwrap().input_tokens, Some(12));
    assert_eq!(budget.usage().unwrap().cache_read_tokens, Some(3));
    assert_eq!(budget.usage().unwrap().cache_write_tokens, None);
    assert_eq!(budget.usage().unwrap().reasoning_tokens, Some(2));
    assert_eq!(budget.reserve().unwrap(), 100);
    budget.finish(None, None).unwrap();
    assert!(matches!(
        budget.reserve(),
        Err(BudgetError::OutputExhausted)
    ));
    let usage = budget.usage().unwrap();
    assert_eq!(usage.failed_requests, 1);
    assert_eq!(usage.input_tokens, None);
    assert_eq!(usage.output_tokens, None);

    let missing = RunBudget::new(RunLimits {
        max_requests: 1,
        output_per_request: 1,
        max_requested_output: None,
    })
    .unwrap();
    missing.reserve().unwrap();
    missing
        .finish(
            Some(&Usage {
                input: Some(0),
                ..Usage::default()
            }),
            None,
        )
        .unwrap();
    assert_eq!(missing.usage().unwrap().input_tokens, Some(0));
    assert_eq!(missing.usage().unwrap().output_tokens, None);
}

fn ten_requests() -> RunLimits {
    RunLimits {
        max_requests: 10,
        output_per_request: 100,
        max_requested_output: None,
    }
}

fn reported() -> Usage {
    Usage {
        input: Some(10),
        output: Some(10),
        ..Usage::default()
    }
}

#[test]
fn a_spend_ceiling_refuses_the_next_request_once_the_known_spend_reaches_it() {
    let budget = RunBudget::new(ten_requests())
        .unwrap()
        .with_spend_limit(Some(300))
        .unwrap();

    budget.reserve().unwrap();
    budget.finish(Some(&reported()), Some(200)).unwrap();
    budget.reserve().unwrap();
    budget.finish(Some(&reported()), Some(150)).unwrap();
    let before = budget.usage().unwrap();

    assert!(matches!(
        budget.reserve(),
        Err(BudgetError::SpendExhausted { limit: 300 })
    ));
    assert_eq!(budget.usage().unwrap(), before, "a refusal changes nothing");
}

#[test]
fn an_unknown_cost_stops_a_run_that_has_a_spend_ceiling() {
    for finish in [Some(reported()), None] {
        let budget = RunBudget::new(ten_requests())
            .unwrap()
            .with_spend_limit(Some(1_000))
            .unwrap();
        budget.reserve().unwrap();
        // A reply with no price, or a failed request that may have been billed.
        budget.finish(finish.as_ref(), None).unwrap();

        assert!(matches!(budget.reserve(), Err(BudgetError::SpendUnknown)));
    }
}

#[test]
fn without_a_spend_ceiling_unknown_costs_do_not_stop_the_run() {
    let budget = RunBudget::new(ten_requests()).unwrap();
    budget.reserve().unwrap();
    budget.finish(None, None).unwrap();

    assert!(budget.reserve().is_ok());
}

#[test]
fn spend_from_earlier_in_the_take_counts_toward_the_ceiling() {
    let spent = RunBudget::new(ten_requests())
        .unwrap()
        .with_spend_limit(Some(300))
        .unwrap();
    spent.record_spend(Some(300)).unwrap();
    assert!(matches!(
        spent.reserve(),
        Err(BudgetError::SpendExhausted { .. })
    ));

    let unknown = RunBudget::new(ten_requests())
        .unwrap()
        .with_spend_limit(Some(300))
        .unwrap();
    unknown.record_spend(None).unwrap();
    assert!(matches!(unknown.reserve(), Err(BudgetError::SpendUnknown)));

    let under = RunBudget::new(ten_requests())
        .unwrap()
        .with_spend_limit(Some(300))
        .unwrap();
    under.record_spend(Some(299)).unwrap();
    assert!(under.reserve().is_ok());
}

#[test]
fn what_the_take_spent_before_the_run_is_not_what_the_run_cost() {
    let costs = |before: Option<u64>| {
        let budget = Arc::new(RunBudget::new(ten_requests()).unwrap());
        budget.record_spend(before).unwrap();
        budget.reserve().unwrap();
        budget.finish(Some(&reported()), Some(20)).unwrap();
        budget.record_elsewhere(None, Some(3)).unwrap();
        let usage = budget.usage().unwrap();
        (usage.spent_micro_usd, usage.take_spent_micro_usd)
    };
    assert_eq!(costs(Some(300_000)), (Some(23), Some(Some(300_023))));
    // Nobody knows what the take has cost, and yet everybody knows what this run did.
    assert_eq!(costs(None), (Some(23), Some(None)));

    let fresh = RunBudget::new(ten_requests()).unwrap();
    fresh.reserve().unwrap();
    fresh.finish(Some(&reported()), None).unwrap();
    let usage = fresh.usage().unwrap();
    assert_eq!(usage.spent_micro_usd, None, "a request of unknown cost");
    assert_eq!(usage.take_spent_micro_usd, None, "it is the whole take");
}

#[test]
fn a_failed_request_that_provably_cost_nothing_does_not_stop_a_spend_ceiling() {
    let budget = RunBudget::new(ten_requests())
        .unwrap()
        .with_spend_limit(Some(300))
        .unwrap();
    budget.reserve().unwrap();
    // Rate limited: the provider did no work, so the failure cost nothing.
    budget.finish(None, Some(0)).unwrap();

    assert!(budget.reserve().is_ok());
    assert_eq!(budget.usage().unwrap().failed_requests, 1);
}

#[tokio::test]
async fn a_summary_is_admitted_outside_the_request_limits_while_its_worst_case_fits() {
    let budget = Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 1,
            output_per_request: 8,
            max_requested_output: None,
        })
        .unwrap()
        .with_spend_limit(Some(300))
        .unwrap(),
    );
    budget.reserve().unwrap();
    budget.finish(Some(&reported()), Some(100)).unwrap();

    // The one request is used, and 100 is spent: a summary of at most 200 still fits.
    let summary = budget.admit_summary(Some(200), None).await.unwrap();
    assert!(matches!(
        budget.admit_summary(Some(1), None).await,
        Err(BudgetError::SpendExhausted { limit: 300 })
    ));
    summary.finish(Some(150)).await.unwrap();
    assert!(matches!(
        budget.admit_summary(Some(51), None).await,
        Err(BudgetError::SpendExhausted { limit: 300 })
    ));
    drop(budget.admit_summary(Some(50), None).await.unwrap());
    let usage = budget.usage().unwrap();
    assert_eq!(usage.admitted_requests, 1);
    assert_eq!(
        usage.spent_micro_usd,
        Some(250),
        "an unsent summary costs nothing"
    );
    assert_eq!(usage.in_flight_estimate_micro_usd, 0);
    assert!(matches!(
        budget.admit_summary(None, None).await,
        Err(BudgetError::SpendUnpriced)
    ));

    let open = Arc::new(RunBudget::new(ten_requests()).unwrap());
    open.record_spend(None).unwrap();
    assert!(
        open.admit_summary(None, None).await.is_ok(),
        "no ceiling, nothing to check"
    );
}

/// Not a check: a measurement for the kernel work's before-and-after numbers, one admit and
/// one finish through the lock, 10 million times. Run it with
/// `cargo test --release -p recode-agent --lib budget::tests::step_throughput -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn step_throughput() {
    use std::hint::black_box;
    use std::time::Instant;
    const PAIRS: u32 = 10_000_000;
    let budget = RunBudget::new(RunLimits {
        max_requests: u32::MAX,
        output_per_request: 1024,
        max_requested_output: None,
    })
    .unwrap()
    .with_spend_limit(Some(u64::MAX))
    .unwrap();
    let usage = reported();
    let start = Instant::now();
    for _ in 0..PAIRS {
        black_box(budget.reserve().unwrap());
        budget
            .finish(black_box(Some(&usage)), black_box(Some(1)))
            .unwrap();
    }
    let seconds = start.elapsed().as_secs_f64();
    eprintln!(
        "step throughput: {:.1} million admit+finish pairs/s, {:.1} ns a pair; \
         state {} bytes, whole budget {} bytes",
        f64::from(PAIRS) / seconds / 1e6,
        seconds * 1e9 / f64::from(PAIRS),
        std::mem::size_of::<Budget>(),
        std::mem::size_of::<RunBudget>(),
    );
}

#[test]
fn finishing_a_request_that_was_never_admitted_is_refused_and_counts_nothing() {
    let budget = RunBudget::new(ten_requests()).unwrap();
    let error = budget.finish(Some(&reported()), Some(5)).unwrap_err();
    assert_eq!(error.code(), "nothing_in_flight");
    assert!(!BudgetError::stopped_before_sending(error.code()));
    let usage = budget.usage().unwrap();
    assert_eq!(usage.completed_requests, 0);
    assert_eq!(usage.input_tokens, None);

    budget.reserve().unwrap();
    budget.finish(Some(&reported()), Some(5)).unwrap();
    let after_one = budget.usage().unwrap();
    assert!(
        budget.finish(None, None).is_err(),
        "a second finish for one request"
    );
    assert_eq!(budget.usage().unwrap(), after_one);
}

/// Every step the runtime takes through the lock: the limits and the steps chosen by Hegel
/// (https://hegel.dev). A step that is refused leaves the budget as it was.
#[hegel::test]
fn a_refused_step_changes_nothing(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let maybe = |tc: &hegel::TestCase, max: u64| {
        tc.draw(gs::booleans())
            .then(|| tc.draw(gs::integers::<u64>().min_value(1).max_value(max)))
    };
    let cost = |tc: &hegel::TestCase| {
        tc.draw(gs::booleans())
            .then(|| tc.draw(gs::integers::<u64>().max_value(20)))
    };
    let limits = RunLimits {
        max_requests: tc.draw(gs::integers::<u32>().min_value(1).max_value(5)),
        output_per_request: tc.draw(gs::integers::<u32>().min_value(1).max_value(8)),
        max_requested_output: maybe(&tc, 20),
    };
    let reservation = maybe(&tc, 30).map(|max_micro_usd| CostReservation {
        max_micro_usd,
        per_request_micro_usd: tc.draw(gs::integers::<u64>().min_value(1).max_value(max_micro_usd)),
    });
    let budget = RunBudget::with_cost_reservation(limits, reservation)
        .unwrap()
        .with_spend_limit(maybe(&tc, 40))
        .unwrap();
    let state = || *budget.state.lock().unwrap();
    for _ in 0..tc.draw(gs::integers::<u8>().max_value(30)) {
        let before = state();
        let step = match tc.draw(gs::integers::<u8>().max_value(4)) {
            0 => budget.reserve().map(drop),
            1 => budget.finish(Some(&reported()), cost(&tc)),
            2 => budget.finish(None, cost(&tc)),
            3 => budget.record_spend(Some(0)),
            _ => budget.record_spend(cost(&tc)),
        };
        if let Err(error) = step {
            assert_eq!(state(), before, "{} changed the budget", error.code());
        }
    }
}

#[test]
fn a_spend_ceiling_of_zero_is_refused() {
    assert!(matches!(
        RunBudget::new(ten_requests())
            .unwrap()
            .with_spend_limit(Some(0)),
        Err(BudgetError::Invalid)
    ));
}

#[test]
fn spend_refusals_happen_before_anything_is_sent_and_may_be_resumed() {
    for refusal in [
        BudgetError::SpendExhausted { limit: 1 },
        BudgetError::SpendUnknown,
    ] {
        assert!(BudgetError::stopped_before_sending(refusal.code()));
    }
    assert_eq!(
        BudgetError::SpendExhausted { limit: 1 }.code(),
        "spend_limit"
    );
    assert_eq!(BudgetError::SpendUnknown.code(), "spend_unknown");
}

#[test]
fn write_breakdown_requires_complete_usage_and_survives_overlapping_requests() {
    let budget = RunBudget::new(ten_requests()).unwrap();
    let write = Usage {
        cache_write: Some(5),
        cache_creation: Some(CacheCreation {
            ephemeral_5m_input_tokens: 2,
            ephemeral_1h_input_tokens: 3,
        }),
        ..reported()
    };
    budget.reserve().unwrap();
    budget.reserve().unwrap();
    budget.finish(Some(&write), Some(1)).unwrap();
    assert_eq!(budget.usage().unwrap().cache_creation, None);
    budget.finish(Some(&write), Some(1)).unwrap();
    budget.record_elsewhere(Some(&write), Some(1)).unwrap();
    let usage = budget.usage().unwrap();
    assert_eq!(usage.cache_write_tokens, Some(15));
    assert_eq!(usage.cache_creation.unwrap().ephemeral_1h_input_tokens, 9);
    let older = Usage {
        cache_creation: None,
        ..write
    };
    budget.record_elsewhere(Some(&older), None).unwrap();
    let usage = budget.usage().unwrap();
    assert_eq!(usage.cache_write_tokens, Some(20));
    assert_eq!(usage.cache_creation, None);
    assert_eq!(usage.spent_micro_usd, None);
}

#[test]
fn usage_forwards_measured_spent_micro_usd() {
    let budget = RunBudget::new(ten_requests()).unwrap();
    let _ = budget.reserve().unwrap();
    let usage = Usage {
        input: Some(1_000_000),
        output: Some(100_000),
        cache_read: Some(500_000),
        cache_write: None,
        reasoning: None,
        ..Usage::default()
    };
    let cost =
        recode_llm::caps::cost_micro_usd("claude-opus-5-5", &usage, recode_core::Tempo::Steady);
    budget.finish(Some(&usage), cost).unwrap();
    let reported = budget.usage().unwrap();
    assert_eq!(reported.spent_micro_usd, cost);
    assert!(reported.spent_micro_usd.unwrap() > 0);
}

fn ceiling(limit: u64) -> Arc<RunBudget> {
    Arc::new(
        RunBudget::new(ten_requests())
            .unwrap()
            .with_spend_limit(Some(limit))
            .unwrap(),
    )
}

#[test]
fn helpers_in_flight_together_are_admitted_only_while_their_worst_cases_fit() {
    let budget = ceiling(1_000);
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let budget = budget.clone();
            std::thread::spawn(move || budget.admit(Some(300)).ok())
        })
        .collect();
    let permits: Vec<InFlight> = workers
        .into_iter()
        .filter_map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(
        permits.len(),
        3,
        "three hold 900; a fourth would hold 1,200, past the ceiling"
    );
    assert_eq!(budget.usage().unwrap().in_flight_estimate_micro_usd, 900);
    for permit in permits {
        permit.settle(Some(&reported()), Some(100)).unwrap();
    }
    let usage = budget.usage().unwrap();
    assert_eq!(usage.in_flight_estimate_micro_usd, 0);
    assert_eq!(usage.spent_micro_usd, Some(300));
    assert_eq!(usage.in_flight_requests, 0);
}

#[test]
fn a_permit_dropped_before_sending_costs_nothing_and_after_sending_costs_unknown() {
    let budget = ceiling(1_000);
    drop(budget.admit(Some(300)).unwrap());
    let usage = budget.usage().unwrap();
    assert_eq!(usage.in_flight_requests, 0);
    assert_eq!(usage.in_flight_estimate_micro_usd, 0);
    assert_eq!(usage.spent_micro_usd, Some(0));
    assert!(budget.admit(Some(300)).is_ok_and(|permit| {
        drop(permit);
        true
    }));

    let mut sent = budget.admit(Some(300)).unwrap();
    sent.mark_sent();
    drop(sent);
    let usage = budget.usage().unwrap();
    assert_eq!(usage.in_flight_requests, 0);
    assert_eq!(usage.spent_micro_usd, None, "it may have been billed");
    assert!(matches!(
        budget.admit(Some(1)),
        Err(BudgetError::SpendUnknown)
    ));
}

#[tokio::test]
async fn a_cancelled_turn_settles_its_request() {
    let budget = ceiling(1_000);
    let turn = {
        let budget = budget.clone();
        async move {
            let mut permit = budget.admit(Some(300)).unwrap();
            permit.mark_sent();
            std::future::pending::<()>().await;
            permit.settle(None, Some(0)).unwrap();
        }
    };
    let cancelled = tokio::time::timeout(std::time::Duration::from_millis(10), turn).await;
    assert!(cancelled.is_err());
    let usage = budget.usage().unwrap();
    assert_eq!(usage.in_flight_requests, 0);
    assert_eq!(usage.in_flight_estimate_micro_usd, 0);
    assert_eq!(usage.spent_micro_usd, None);
}

#[test]
fn a_settled_permit_is_counted_once() {
    let budget = ceiling(1_000);
    let permit = budget.admit(Some(300)).unwrap();
    permit.settle(Some(&reported()), Some(400)).unwrap();
    let usage = budget.usage().unwrap();
    assert_eq!(usage.completed_requests, 1);
    assert_eq!(
        usage.failed_requests, 0,
        "the drop after settling counts nothing"
    );
    assert_eq!(
        usage.spent_micro_usd,
        Some(400),
        "measured, above the estimate"
    );
}

fn spent(known: u64, unpriced: u64, input: Option<u64>) -> recode_store::Totals {
    recode_store::Totals {
        usage: Usage {
            input,
            ..Usage::default()
        },
        known_cost_micro_usd: Some(known),
        unpriced_calls: unpriced,
    }
}

#[test]
fn a_resumed_take_counts_its_own_and_its_overdubs_earlier_cost_once_without_tokens() {
    let (usage, cost) = uncounted_spend(
        &spent(400, 0, Some(90)),
        &spent(30, 0, Some(9)),
        &recode_store::SettledSpend::default(),
        None,
    );
    assert_eq!(cost, Some(430));
    assert_eq!(
        usage,
        Some(Usage::default()),
        "earlier tokens are not this process's"
    );

    let (_, cost) = uncounted_spend(
        &spent(400, 0, None),
        &spent(30, 1, None),
        &recode_store::SettledSpend::default(),
        None,
    );
    assert_eq!(cost, None, "an earlier overdub of unknown cost");
}

#[test]
fn a_resumed_take_counts_what_its_helpers_and_summaries_spent_before_on_its_first_look_only() {
    let helpers = recode_store::SettledSpend {
        known_cost_micro_usd: 70,
        unknown_costs: 0,
    };
    let none = spent(0, 0, None);
    assert_eq!(uncounted_spend(&none, &none, &helpers, None).1, Some(70));
    assert_eq!(
        uncounted_spend(&none, &none, &helpers, Some(&none)).1,
        Some(0),
        "after the first look they are this process's, counted as they finish"
    );
    let lost = recode_store::SettledSpend {
        known_cost_micro_usd: 70,
        unknown_costs: 1,
    };
    assert_eq!(
        uncounted_spend(&none, &none, &lost, None).1,
        None,
        "an earlier helper request of unknown cost"
    );
}

#[test]
fn of_a_take_that_is_opened_again_only_what_came_since_is_new() {
    let settled = recode_store::SettledSpend {
        known_cost_micro_usd: 5,
        unknown_costs: 1,
    };
    let before = TakeSpend::of(&spent(400, 1, None), &spent(30, 0, None), &settled);
    assert_eq!(before.since(TakeSpend::default()), None);
    assert_eq!(before.since(before), Some(0), "it was unknown before too");

    let after =
        |unpriced| TakeSpend::of(&spent(420, 1, None), &spent(33, unpriced, None), &settled);
    assert_eq!(after(0).since(before), Some(23));
    assert_eq!(after(1).since(before), None, "one more of unknown cost");
}

#[test]
fn tokens_of_unknown_size_elsewhere_make_the_token_totals_unknown() {
    let budget = RunBudget::new(RunLimits {
        max_requests: 4,
        output_per_request: 100,
        max_requested_output: None,
    })
    .unwrap();
    budget.reserve().unwrap();
    let reply = Usage {
        input: Some(10),
        ..Usage::default()
    };
    budget.finish(Some(&reply), Some(5)).unwrap();
    budget.record_elsewhere(Some(&reply), Some(5)).unwrap();
    assert_eq!(budget.usage().unwrap().input_tokens, Some(20));

    budget.record_elsewhere(None, Some(0)).unwrap();

    assert_eq!(budget.usage().unwrap().input_tokens, None);
}

#[test]
fn later_turns_count_only_what_the_overdubs_added() {
    let before = spent(30, 0, Some(9));
    let (usage, cost) = uncounted_spend(
        &spent(9_999, 0, None),
        &spent(45, 0, Some(12)),
        &recode_store::SettledSpend::default(),
        Some(&before),
    );
    assert_eq!(
        cost,
        Some(15),
        "the take's own requests are counted as they finish"
    );
    assert_eq!(usage.and_then(|usage| usage.input), Some(3));

    let (usage, cost) = uncounted_spend(
        &spent(0, 0, None),
        &spent(45, 1, Some(12)),
        &recode_store::SettledSpend::default(),
        Some(&before),
    );
    assert_eq!(cost, None, "a new overdub request of unknown cost");
    assert_eq!(
        usage, None,
        "a failed or lost request's tokens are unknown too"
    );
    let after = spent(45, 1, None);
    let (_, cost) = uncounted_spend(
        &spent(0, 0, None),
        &spent(45, 1, None),
        &recode_store::SettledSpend::default(),
        Some(&after),
    );
    assert_eq!(
        cost,
        Some(0),
        "the same unknown request is not counted twice"
    );
}

#[test]
fn a_refusal_at_the_ceiling_says_the_request_could_cost_more_than_is_left() {
    let message = BudgetError::SpendExhausted { limit: 500 }.to_string();
    assert!(
        message.contains("could cost more than is left"),
        "{message}"
    );
    assert!(
        message.contains("spend ceiling of 500 micro-dollars"),
        "{message}"
    );
}
