//! Kani model-checking harnesses for [`crate::budget`].

use super::*;

/// One step of a run.
#[derive(kani::Arbitrary)]
enum Step {
    Admit,
    AdmitEstimated(Option<u64>),
    Finish(Reply),
    FinishEstimated(Reply, Option<u64>),
    Spend(Option<u64>),
    BumpCeiling(u64),
}

/// Any valid limits.
fn any_limits() -> Limits {
    let limits = Limits::new(kani::any(), kani::any())
        .and_then(|limits| limits.with_requested_output(kani::any()))
        .and_then(|limits| limits.with_reservation(kani::any()))
        .and_then(|limits| limits.with_spend_ceiling(kani::any()));
    kani::assume(limits.is_ok());
    match limits {
        Ok(limits) => limits,
        Err(_) => unreachable!("assumed valid"),
    }
}

/// Any budget within its limits: every budget the steps can reach, and more.
fn any_budget() -> Budget {
    let budget = Budget {
        limits: any_limits(),
        admitted: kani::any(),
        completed: kani::any(),
        failed: kani::any(),
        requested_output: kani::any(),
        reserved_micro_usd: kani::any(),
        input: kani::any(),
        output: kani::any(),
        cache_read: kani::any(),
        cache_write: kani::any(),
        reasoning: kani::any(),
        spent: kani::any(),
        in_flight_estimate: kani::any(),
    };
    kani::assume(budget.within_limits());
    budget
}

/// What an admission must hold: one more request, between one token and the per-request cap,
/// admitted only while the measured spend and the estimates already held are known and below
/// the ceiling, and, under a ceiling, only with an estimate that still fits, so what is held
/// never passes it; holding its own estimate, or nothing more when it has none.
fn check_admission(budget: &Budget, next: &Budget, output: u32, estimate: Option<u64>) {
    assert!(output >= 1 && output <= budget.limits.output_per_request);
    assert!(next.admitted == budget.admitted + 1);
    match estimate {
        Some(estimate) => {
            assert!(next.in_flight_estimate == budget.in_flight_estimate + estimate)
        }
        None => assert!(next.in_flight_estimate == budget.in_flight_estimate),
    }
    if let Some(ceiling) = budget.limits.spend_ceiling {
        let spent = budget.spent.known();
        assert!(estimate.is_some());
        assert!(matches!(spent, Some(spent) if spent < ceiling));
        assert!(
            matches!(spent, Some(spent) if (spent as u128) + (budget.in_flight_estimate as u128) < ceiling as u128)
        );
        assert!(
            matches!(spent, Some(spent) if (spent as u128) + (next.in_flight_estimate as u128) <= ceiling as u128)
        );
    }
}

/// From any budget within its limits, any step keeps it within its limits, and no step can
/// panic or overflow (Kani checks every arithmetic operation). Admissions hold what
/// `check_admission` says. A finish never takes back more estimate than is held, and releases
/// all of it with the last request in flight. Spend is never forgotten: its sum only grows,
/// and once unknown it stays unknown. Limits never change except through a strictly higher
/// monotonic `BumpCeiling`.
#[kani::proof]
fn every_step_keeps_the_limits() {
    let budget = any_budget();
    let step = kani::any::<Step>();
    let was_bump = matches!(step, Step::BumpCeiling(_));
    let next = match step {
        Step::Admit => match budget.admit() {
            Ok((next, output)) => {
                check_admission(&budget, &next, output, None);
                next
            }
            Err(_) => return,
        },
        Step::AdmitEstimated(estimate) => match budget.admit_estimated(estimate) {
            Ok((next, output)) => {
                check_admission(&budget, &next, output, estimate);
                next
            }
            Err(_) => return,
        },
        Step::Finish(reply) => match budget.finish(reply) {
            Ok(next) => {
                assert!(next.in_flight_estimate == budget.in_flight_estimate);
                next
            }
            Err(NothingInFlight) => {
                assert!(budget.in_flight() == 0 || budget.in_flight_estimate != 0);
                return;
            }
        },
        Step::FinishEstimated(reply, estimate) => match budget.finish_estimated(reply, estimate) {
            Ok(next) => {
                let released = estimate.unwrap_or(0);
                assert!(released <= budget.in_flight_estimate);
                assert!(next.in_flight_estimate == budget.in_flight_estimate - released);
                next
            }
            Err(FinishRefusal::NothingInFlight) => {
                assert!(budget.in_flight() == 0);
                return;
            }
            Err(FinishRefusal::EstimateNotHeld) => return,
        },
        Step::Spend(cost) => budget.record_spend(cost),
        Step::BumpCeiling(new_ceiling) => match budget.bump_spend_ceiling(new_ceiling) {
            Ok(next) => {
                assert!(new_ceiling > 0);
                assert!(next.limits.spend_ceiling() == Some(new_ceiling));
                if let Some(prev) = budget.limits.spend_ceiling() {
                    assert!(new_ceiling > prev);
                }
                let spent = budget.spent.known();
                assert!(matches!(
                    spent,
                    Some(spent) if (spent as u128) + (budget.in_flight_estimate as u128) < new_ceiling as u128
                ));
                assert!(matches!(next.fuse_status(), FuseStatus::Armed { .. }));
                next
            }
            Err(_) => return,
        },
    };
    assert!(next.within_limits());
    if !was_bump {
        assert!(next.limits == budget.limits);
    } else {
        assert!(next.limits.max_requests() == budget.limits.max_requests());
        assert!(next.limits.output_per_request() == budget.limits.output_per_request());
        assert!(next.limits.max_requested_output() == budget.limits.max_requested_output());
        assert!(next.limits.reservation() == budget.limits.reservation());
    }
    assert!(next.spent.sum >= budget.spent.sum);
    assert!(!budget.spent.unknown || next.spent.unknown);
}

/// Cap bumps are strictly monotonic: they never shrink or remove a spend ceiling, never lose
/// measured spend, never allow bumping when spend is unknown, and always re-arm the fuse
/// strictly above committed spend.
#[kani::proof]
fn bump_spend_ceiling_is_monotonic_and_preserves_spend() {
    let budget = any_budget();
    let new_ceiling: u64 = kani::any();
    match budget.bump_spend_ceiling(new_ceiling) {
        Ok(next) => {
            assert!(next.within_limits());
            assert!(next.spent == budget.spent);
            assert!(next.in_flight_estimate == budget.in_flight_estimate);
            assert!(next.admitted == budget.admitted);
            assert!(next.completed == budget.completed);
            assert!(next.failed == budget.failed);
            assert!(next.limits.spend_ceiling() == Some(new_ceiling));
            if let Some(old) = budget.limits.spend_ceiling() {
                assert!(new_ceiling > old);
            }
            assert!(next.check_spend().is_ok());
            assert!(
                matches!(next.fuse_status(), FuseStatus::Armed { remaining_micro_usd, .. } if remaining_micro_usd >= 1)
            );
        }
        Err(BumpRefusal::ZeroCeiling) => assert!(new_ceiling == 0),
        Err(BumpRefusal::NotHigher { current, requested }) => {
            assert!(budget.limits.spend_ceiling() == Some(current));
            assert!(requested == new_ceiling && requested <= current);
        }
        Err(BumpRefusal::SpendUnknown) => assert!(budget.spent.known().is_none()),
        Err(BumpRefusal::BelowCommittedSpend { requested, .. }) => {
            assert!(requested == new_ceiling);
        }
    }
}

/// Checkpointing a settled budget and restoring it preserves spend, limits, and fuse status,
/// and never admits an inconsistent checkpoint.
#[kani::proof]
fn checkpoint_roundtrip_preserves_spend_and_limits() {
    let budget = any_budget();
    match budget.checkpoint() {
        Ok(cp) => {
            assert!(budget.in_flight() == 0);
            assert!(budget.in_flight_estimate == 0);
            let restored = Budget::restore_checkpoint(cp);
            assert!(restored.is_ok());
            if let Ok(restored) = restored {
                assert!(restored.within_limits());
                assert!(restored.in_flight() == 0);
                assert!(restored.limits() == budget.limits());
                assert!(restored.usage().spent_micro_usd == budget.usage().spent_micro_usd);
                assert!(restored.fuse_status() == budget.fuse_status());
            }
        }
        Err(CheckpointError::RequestsInFlight) => {
            assert!(budget.in_flight() > 0 || budget.in_flight_estimate > 0);
        }
        Err(CheckpointError::InvalidState) => unreachable!("valid budget cannot be invalid"),
    }
}
