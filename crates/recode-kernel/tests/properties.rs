//! Properties of the run budget, with the limits and the events chosen by Hegel
//! (https://hegel.dev).

mod oracle;

use hegel::TestCase;
use hegel::generators as gs;
use oracle::{OldBudget, OldError, OldReport, OldUsage};
use recode_kernel::budget::{
    Budget, FinishRefusal, Limits, NothingInFlight, Refusal, Reply, Report, Reservation,
};

#[derive(Clone, Copy, Debug)]
enum Event {
    Admit,
    Finish(Reply),
    Spend(Option<u64>),
    CheckSpend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Admitted(u32),
    Refused(Refusal),
    Finished,
    NothingInFlight,
    Spent,
    Checked(Result<(), Refusal>),
}

/// Small limits and small values, so that runs land exactly on a limit often.
#[derive(Clone, Copy, Debug)]
struct Drawn {
    max_requests: u32,
    output_per_request: u32,
    max_requested_output: Option<u64>,
    reservation: Option<Reservation>,
    spend_ceiling: Option<u64>,
}

impl Drawn {
    fn kernel(&self) -> Budget {
        let limits = Limits::new(self.max_requests, self.output_per_request)
            .and_then(|limits| limits.with_requested_output(self.max_requested_output))
            .and_then(|limits| limits.with_reservation(self.reservation))
            .and_then(|limits| limits.with_spend_ceiling(self.spend_ceiling))
            .unwrap();
        Budget::new(limits)
    }

    fn oracle(&self) -> OldBudget {
        OldBudget::new(
            self.max_requests,
            self.output_per_request,
            self.max_requested_output,
            self.reservation
                .map(|r| (r.max_micro_usd, r.per_request_micro_usd)),
            self.spend_ceiling,
        )
    }
}

fn draw_limit(tc: &TestCase, max: u64) -> Option<u64> {
    tc.draw(gs::booleans())
        .then(|| tc.draw(gs::integers::<u64>().min_value(1).max_value(max)))
}

fn draw_limits(tc: &TestCase) -> Drawn {
    let reservation = tc.draw(gs::booleans()).then(|| {
        let max_micro_usd = tc.draw(gs::integers::<u64>().min_value(1).max_value(12));
        Reservation {
            max_micro_usd,
            per_request_micro_usd: tc
                .draw(gs::integers::<u64>().min_value(1).max_value(max_micro_usd)),
        }
    });
    Drawn {
        max_requests: tc.draw(gs::integers::<u32>().min_value(1).max_value(6)),
        output_per_request: tc.draw(gs::integers::<u32>().min_value(1).max_value(4)),
        max_requested_output: draw_limit(tc, 12),
        reservation,
        spend_ceiling: draw_limit(tc, 12),
    }
}

/// A count or cost: usually small, sometimes unknown, sometimes near the largest value, so that a
/// sum overflows.
fn draw_value(tc: &TestCase) -> Option<u64> {
    match tc.draw(gs::integers::<u8>().max_value(19)) {
        0 => None,
        1 => Some(u64::MAX - tc.draw(gs::integers::<u64>().max_value(3))),
        _ => Some(tc.draw(gs::integers::<u64>().max_value(4))),
    }
}

fn draw_events(tc: &TestCase) -> Vec<Event> {
    let count = tc.draw(gs::integers::<usize>().max_value(30));
    (0..count)
        .map(|_| match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => Event::Admit,
            1 if tc.draw(gs::booleans()) => Event::Finish(Reply::Completed(Report {
                input: draw_value(tc),
                output: draw_value(tc),
                cache_read: draw_value(tc),
                cache_write: draw_value(tc),
                reasoning: draw_value(tc),
                cost_micro_usd: draw_value(tc),
            })),
            1 => Event::Finish(Reply::Failed {
                cost_micro_usd: draw_value(tc),
            }),
            2 => Event::Spend(draw_value(tc)),
            _ => Event::CheckSpend,
        })
        .collect()
}

/// One event: the budget after it, and what it said.
fn step(budget: &Budget, event: Event) -> (Budget, Outcome) {
    match event {
        Event::Admit => match budget.admit() {
            Ok((next, output)) => (next, Outcome::Admitted(output)),
            Err(refusal) => (*budget, Outcome::Refused(refusal)),
        },
        Event::Finish(reply) => match budget.finish(reply) {
            Ok(next) => (next, Outcome::Finished),
            Err(NothingInFlight) => (*budget, Outcome::NothingInFlight),
        },
        Event::Spend(cost) => (budget.record_spend(cost), Outcome::Spent),
        Event::CheckSpend => (*budget, Outcome::Checked(budget.check_spend())),
    }
}

#[hegel::test(test_cases = 1000)]
fn no_run_goes_over_a_limit(tc: TestCase) {
    let mut budget = draw_limits(&tc).kernel();
    for event in draw_events(&tc) {
        let (next, outcome) = step(&budget, event);
        let (limits, usage) = (next.limits(), next.usage());
        assert!(
            next.within_limits(),
            "{event:?} took {budget:?} to {next:?}"
        );
        assert!(usage.admitted_requests <= limits.max_requests());
        assert!(usage.completed_requests + usage.failed_requests <= usage.admitted_requests);
        if let Some(cap) = limits.max_requested_output() {
            assert!(usage.requested_output_tokens <= cap);
        }
        if let (Some(reserved), Some(max)) =
            (usage.reserved_micro_usd, usage.reservation_limit_micro_usd)
        {
            assert!(reserved <= max);
        }
        if let Outcome::Admitted(output) = outcome {
            assert!((1..=limits.output_per_request()).contains(&output));
            if let Some(ceiling) = limits.spend_ceiling() {
                let spent = budget.usage().spent_micro_usd;
                assert!(
                    spent.is_some_and(|spent| spent < ceiling),
                    "admitted at a spend of {spent:?}, ceiling {ceiling}"
                );
            }
        }
        budget = next;
    }
}

#[hegel::test]
fn the_same_events_give_the_same_results(tc: TestCase) {
    let drawn = draw_limits(&tc);
    let events = draw_events(&tc);
    let run = || {
        let mut budget = drawn.kernel();
        let outcomes: Vec<Outcome> = events
            .iter()
            .map(|&event| {
                let (next, outcome) = step(&budget, event);
                budget = next;
                outcome
            })
            .collect();
        (budget, outcomes)
    };
    assert_eq!(run(), run());
}

fn refusal(error: OldError) -> Refusal {
    match error {
        OldError::RequestsExhausted(limit) => Refusal::Requests { limit },
        OldError::OutputExhausted => Refusal::Output,
        OldError::CostExhausted => Refusal::Reservation,
        OldError::SpendExhausted { limit } => Refusal::SpendReached { ceiling: limit },
        OldError::SpendUnknown => Refusal::SpendUnknown,
    }
}

fn as_old(budget: &Budget) -> OldUsage {
    let usage = budget.usage();
    OldUsage {
        admitted_requests: usage.admitted_requests,
        completed_requests: usage.completed_requests,
        failed_requests: usage.failed_requests,
        in_flight_requests: usage.in_flight_requests,
        requested_output_tokens: usage.requested_output_tokens,
        reserved_micro_usd: usage.reserved_micro_usd,
        reservation_limit_micro_usd: usage.reservation_limit_micro_usd,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        spent_micro_usd: usage.spent_micro_usd,
    }
}

/// The kernel decides exactly as the budget it replaced, event for event, with two deliberate
/// changes: finishing a request when none is in flight is refused, where the old budget counted
/// it; and under a spend ceiling a request with no worst case is refused (`Unpriced`), once the
/// request, output and spend limits the old budget checked first have let it through.
#[hegel::test(test_cases = 1000)]
fn decides_exactly_as_the_budget_it_replaced(tc: TestCase) {
    let drawn = draw_limits(&tc);
    let (mut new, mut old) = (drawn.kernel(), drawn.oracle());
    for event in draw_events(&tc) {
        let (next, outcome) = step(&new, event);
        let expected = match event {
            Event::Admit if drawn.spend_ceiling.is_some() => match old.clone().reserve() {
                Err(
                    error @ (OldError::RequestsExhausted(_)
                    | OldError::OutputExhausted
                    | OldError::SpendExhausted { .. }
                    | OldError::SpendUnknown),
                ) => Outcome::Refused(refusal(error)),
                _ => Outcome::Refused(Refusal::Unpriced),
            },
            Event::Admit => match old.reserve() {
                Ok(output) => Outcome::Admitted(output),
                Err(error) => Outcome::Refused(refusal(error)),
            },
            Event::Finish(_) if old.in_flight() == 0 => Outcome::NothingInFlight,
            Event::Finish(Reply::Completed(report)) => {
                let counts = OldReport {
                    input: report.input,
                    output: report.output,
                    cache_read: report.cache_read,
                    cache_write: report.cache_write,
                    reasoning: report.reasoning,
                };
                old.finish(Some(&counts), report.cost_micro_usd);
                Outcome::Finished
            }
            Event::Finish(Reply::Failed { cost_micro_usd }) => {
                old.finish(None, cost_micro_usd);
                Outcome::Finished
            }
            Event::Spend(cost) => {
                old.record_spend(cost);
                Outcome::Spent
            }
            Event::CheckSpend => Outcome::Checked(old.check_spend().map_err(refusal)),
        };
        assert_eq!(outcome, expected, "{event:?}");
        assert_eq!(as_old(&next), old.usage(), "after {event:?}");
        new = next;
    }
}

/// Requests admitted with worst cases and finished in any order, with any measured cost: a
/// request is admitted only while the measured spend and the worst cases of the requests already
/// in flight are below the ceiling and its own still fits, so what is held never passes the
/// ceiling; every finish gives back the estimate its own request was admitted with, and nothing
/// is held once nothing is in flight.
#[hegel::test(test_cases = 1000)]
fn estimated_requests_are_admitted_only_while_the_estimates_in_flight_fit(tc: TestCase) {
    let drawn = draw_limits(&tc);
    let mut budget = drawn.kernel();
    let mut in_flight: Vec<u64> = Vec::new();
    let count = tc.draw(gs::integers::<usize>().max_value(40));
    for _ in 0..count {
        if tc.draw(gs::booleans()) {
            let estimate = tc.draw(gs::integers::<u64>().max_value(6));
            if let Ok((next, _)) = budget.admit_estimated(Some(estimate)) {
                if let Some(ceiling) = drawn.spend_ceiling {
                    let before = budget.usage();
                    let spent = before.spent_micro_usd.expect("admitted with a known spend");
                    assert!(
                        u128::from(spent) + u128::from(before.in_flight_estimate_micro_usd)
                            < u128::from(ceiling),
                        "{budget:?}"
                    );
                    assert!(
                        u128::from(spent) + u128::from(next.usage().in_flight_estimate_micro_usd)
                            <= u128::from(ceiling),
                        "{next:?}"
                    );
                }
                budget = next;
                in_flight.push(estimate);
            }
        } else if !in_flight.is_empty() {
            let index = tc.draw(gs::integers::<usize>().max_value(in_flight.len() - 1));
            let estimate = in_flight.swap_remove(index);
            let reply = if tc.draw(gs::booleans()) {
                Reply::Completed(Report {
                    cost_micro_usd: draw_value(&tc),
                    ..Report::default()
                })
            } else {
                Reply::Failed {
                    cost_micro_usd: draw_value(&tc),
                }
            };
            budget = budget.finish_estimated(reply, Some(estimate)).unwrap();
        } else {
            assert_eq!(
                budget.finish_estimated(
                    Reply::Failed {
                        cost_micro_usd: Some(0)
                    },
                    Some(0)
                ),
                Err(FinishRefusal::NothingInFlight)
            );
        }
        assert!(budget.within_limits(), "{budget:?}");
        assert_eq!(
            budget.usage().in_flight_estimate_micro_usd,
            in_flight.iter().sum::<u64>()
        );
    }
}

#[hegel::test(test_cases = 1000)]
fn cap_bumps_are_monotonic_and_checkpoints_preserve_spend(tc: TestCase) {
    use recode_kernel::budget::{CheckpointError, FuseStatus};

    let drawn = draw_limits(&tc);
    let mut budget = drawn.kernel();
    let count = tc.draw(gs::integers::<usize>().max_value(25));
    for _ in 0..count {
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => {
                let est = tc.draw(gs::integers::<u64>().max_value(6));
                if let Ok((next, _)) = budget.admit_estimated(Some(est)) {
                    let cost = draw_value(&tc);
                    budget = next
                        .finish_estimated(
                            Reply::Completed(Report {
                                cost_micro_usd: cost,
                                ..Report::default()
                            }),
                            Some(est),
                        )
                        .unwrap();
                }
            }
            1 => {
                let requested = tc.draw(gs::integers::<u64>().max_value(40));
                let before_spent = budget.usage().spent_micro_usd;
                let before_ceiling = budget.limits().spend_ceiling();
                if let Ok(next) = budget.bump_spend_ceiling(requested) {
                    assert!(next.within_limits());
                    assert_eq!(next.usage().spent_micro_usd, before_spent);
                    assert_eq!(next.limits().spend_ceiling(), Some(requested));
                    if let Some(prev) = before_ceiling {
                        assert!(requested > prev);
                    }
                    assert!(matches!(next.fuse_status(), FuseStatus::Armed { .. }));
                    budget = next;
                }
            }
            2 => {
                let cp = budget.checkpoint().expect("settled budget checkpoints");
                let restored = Budget::restore_checkpoint(cp).expect("checkpoint restores");
                assert_eq!(restored.limits(), budget.limits());
                assert_eq!(
                    restored.usage().spent_micro_usd,
                    budget.usage().spent_micro_usd
                );
                assert_eq!(restored.fuse_status(), budget.fuse_status());
                budget = restored;
            }
            _ => {
                // In-flight requests must refuse checkpointing.
                let est = tc.draw(gs::integers::<u64>().max_value(4));
                if let Ok((inflight, _)) = budget.admit_estimated(Some(est)) {
                    assert_eq!(
                        inflight.checkpoint(),
                        Err(CheckpointError::RequestsInFlight)
                    );
                    budget = inflight
                        .finish_estimated(
                            Reply::Failed {
                                cost_micro_usd: Some(0),
                            },
                            Some(est),
                        )
                        .unwrap();
                }
            }
        }
    }
}
