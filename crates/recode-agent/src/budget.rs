//! Shared admission limits and truthful usage accounting for model requests.
//!
//! The rules live in [`recode_kernel::budget`]; this module keeps the kernel's state behind a
//! lock shared by every agent in a run, and maps its refusals to coded errors.
//!
//! The output budget is the sum of the maximum outputs requested from the provider. Reservations
//! are never refunded: even a failed or interrupted request may have reached the provider.
//!
//! The spend ceiling (`limits.max_cost_micro_usd`) is checked against the measured cost of the
//! take's earlier requests, priced from the model's list price, plus an estimate held for each
//! request still in flight ([`estimate_request_cost`]). When any of those costs is unknown (no
//! price, a failed request that may have been billed), the ceiling cannot be checked and the next
//! request is refused. A request in flight counts as if it will cost its estimate, so helpers
//! sent at once are admitted only while the spend and the estimates of those already in flight
//! are below the ceiling. A single request is admitted as before, on the measured spend alone.
//! An estimate is a guess, not a bound: a request can cost more than its estimate, the last
//! request admitted can take the total past the ceiling, and a request to a model with no price
//! is admitted with no estimate. Summaries written for compaction and handoff are checked and
//! counted too ([`RunBudget::check_spend`]), outside the request and output limits. It is not a
//! guarantee about a provider's actual billing.
//!
//! A request is admitted as an [`InFlight`] permit, which can be settled once only. Dropped
//! unsettled, because the turn returned early, failed or was cancelled, it settles itself: as
//! costing nothing while it was never sent, and at an unknown cost once it may have been.

use recode_core::model::Price;
use recode_core::{Coded, ModelRequest, Tempo, Usage};
use recode_kernel::budget::{
    Budget, FinishRefusal, Limits, NothingInFlight, Refusal, Reply, Report, Reservation,
};
use serde::Serialize;
use std::sync::{Arc, Mutex};

/// Limits shared by every agent in a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunLimits {
    pub max_requests: u32,
    pub output_per_request: u32,
    /// Maximum sum of requested output caps; `None` means no aggregate cap.
    pub max_requested_output: Option<u64>,
}

/// User-declared reservation per call. This is an estimate, not a provider billing limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CostReservation {
    pub max_micro_usd: u64,
    pub per_request_micro_usd: u64,
}

/// An admission or accounting failure. Requests are refused when the meter is unavailable.
#[derive(Debug, thiserror::Error)]
pub enum BudgetError {
    #[error("request and output limits and the spend ceiling must be greater than zero")]
    Invalid,
    #[error("the run's model request limit of {0} has been reached")]
    RequestsExhausted(u32),
    #[error("the run's requested output token limit has been reached")]
    OutputExhausted,
    #[error("the run's user-declared estimated cost reservation has been reached")]
    CostExhausted,
    #[error("the run's model usage meter is unavailable")]
    Unavailable,
    #[error(
        "this take has reached its spend ceiling of {limit} micro-dollars (limits.max_cost_micro_usd)"
    )]
    SpendExhausted { limit: u64 },
    #[error(
        "the cost of an earlier request in this take is unknown, so its spend ceiling \
         (limits.max_cost_micro_usd) cannot be checked. If the model has no price in \
         Recodeing's table, as a local model has not, declare one on its connection in your \
         settings file: for a model on this machine, routing.connections.local.price = \
         {{\"input\": 0, \"output\": 0}}. Otherwise remove the ceiling to go on"
    )]
    SpendUnknown,
    #[error("a model request finished that the run's meter never admitted")]
    NothingInFlight,
    #[error("a model request finished with a cost estimate the run's meter does not hold")]
    EstimateNotHeld,
}

impl Coded for BudgetError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid => "invalid_run_limit",
            Self::RequestsExhausted(_) => "request_limit",
            Self::OutputExhausted => "output_limit",
            Self::CostExhausted => "cost_reservation_limit",
            Self::Unavailable => "meter_unavailable",
            Self::SpendExhausted { .. } => "spend_limit",
            Self::SpendUnknown => "spend_unknown",
            Self::NothingInFlight => "nothing_in_flight",
            Self::EstimateNotHeld => "estimate_not_held",
        }
    }
}

impl From<Refusal> for BudgetError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Requests { limit } => Self::RequestsExhausted(limit),
            Refusal::Output => Self::OutputExhausted,
            Refusal::SpendReached { ceiling } => Self::SpendExhausted { limit: ceiling },
            Refusal::SpendUnknown => Self::SpendUnknown,
            Refusal::Reservation => Self::CostExhausted,
            Refusal::EstimateOverflow => Self::Unavailable,
        }
    }
}

impl From<FinishRefusal> for BudgetError {
    fn from(refusal: FinishRefusal) -> Self {
        match refusal {
            FinishRefusal::NothingInFlight => Self::NothingInFlight,
            FinishRefusal::EstimateNotHeld => Self::EstimateNotHeld,
        }
    }
}

impl From<NothingInFlight> for BudgetError {
    fn from(_: NothingInFlight) -> Self {
        Self::NothingInFlight
    }
}

impl BudgetError {
    /// Whether `code` names a limit that refused a request before it was recorded or sent
    /// (see [`RunBudget::reserve`]). A turn that ended this way left nothing unknown.
    pub(crate) fn stopped_before_sending(code: &str) -> bool {
        matches!(
            code,
            "request_limit"
                | "output_limit"
                | "cost_reservation_limit"
                | "spend_limit"
                | "spend_unknown"
        )
    }
}

/// Counts admitted calls, including calls whose effects are unknown.
pub struct RunBudget {
    state: Mutex<Budget>,
    /// Tokens of requests made for the take outside this budget, from
    /// [`RunBudget::record_elsewhere`]. The kernel counts only the requests it admitted. `None`
    /// once some of them are of unknown size.
    elsewhere: Mutex<Option<Usage>>,
}

/// A running token total for the swarm's report: unknown once any value is missing.
#[derive(Default)]
pub(crate) struct Count {
    total: Option<u64>,
    missing: bool,
}

impl Count {
    pub(crate) fn observe(&mut self, value: Option<u64>) {
        match value.and_then(|value| self.total.unwrap_or(0).checked_add(value)) {
            Some(total) => self.total = Some(total),
            None => self.missing = true,
        }
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        if other.missing {
            self.missing = true;
        } else if let Some(value) = other.total {
            self.observe(Some(value));
        }
    }

    pub(crate) fn reported(&self, all_complete: bool) -> Option<u64> {
        (all_complete && !self.missing)
            .then_some(self.total)
            .flatten()
    }
}

/// Observed usage. Totals are unknown if any admitted request is incomplete or lacks that count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunUsage {
    pub admitted_requests: u32,
    pub completed_requests: u32,
    pub failed_requests: u32,
    pub in_flight_requests: u32,
    pub requested_output_tokens: u64,
    /// Sum of user-declared reservations, not provider charges.
    pub reserved_micro_usd: Option<u64>,
    pub reservation_limit_micro_usd: Option<u64>,
    /// Fresh input, excluding cache reads and writes.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    /// Reported reasoning tokens may already be included in output tokens.
    pub reasoning_tokens: Option<u64>,
    /// Measured provider spend in micro-dollars when every counted request cost is known.
    pub spent_micro_usd: Option<u64>,
    /// Estimates held against the spend ceiling for requests in flight: guesses, not charges.
    pub in_flight_estimate_micro_usd: u64,
}

impl RunBudget {
    pub fn new(limits: RunLimits) -> Result<Self, BudgetError> {
        Self::with_cost_reservation(limits, None)
    }

    pub fn with_cost_reservation(
        limits: RunLimits,
        cost: Option<CostReservation>,
    ) -> Result<Self, BudgetError> {
        let reservation = cost.map(|cost| Reservation {
            max_micro_usd: cost.max_micro_usd,
            per_request_micro_usd: cost.per_request_micro_usd,
        });
        let limits = Limits::new(limits.max_requests, limits.output_per_request)
            .and_then(|kernel| kernel.with_requested_output(limits.max_requested_output))
            .and_then(|kernel| kernel.with_reservation(reservation))
            .map_err(|_| BudgetError::Invalid)?;
        Ok(Self {
            state: Mutex::new(Budget::new(limits)),
            elsewhere: Mutex::new(Some(Usage::default())),
        })
    }

    /// Refuse requests once the take's measured spend reaches `limit` micro-dollars, or once it
    /// cannot be known. `None` sets no ceiling.
    pub fn with_spend_limit(self, limit: Option<u64>) -> Result<Self, BudgetError> {
        let budget = self
            .state
            .into_inner()
            .map_err(|_| BudgetError::Unavailable)?
            .with_spend_ceiling(limit)
            .map_err(|_| BudgetError::Invalid)?;
        Ok(Self {
            state: Mutex::new(budget),
            elsewhere: Mutex::new(Some(Usage::default())),
        })
    }

    /// Count spend that did not go through [`RunBudget::reserve`]: what the take spent before this
    /// process, or a summary request. `None` when that cost is not known.
    pub fn record_spend(&self, cost_micro_usd: Option<u64>) -> Result<(), BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        *state = state.record_spend(cost_micro_usd);
        Ok(())
    }

    /// Count requests made for the take outside this budget, such as the dashboard's Oracle
    /// asking a model for it: their cost against the ceiling (`None` when unknown) and their
    /// tokens in [`RunBudget::usage`] (`None` when some are unknown, which makes the token totals
    /// unknown from then on). Tokens are added only to totals that are known.
    pub fn record_elsewhere(
        &self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
    ) -> Result<(), BudgetError> {
        self.record_spend(cost_micro_usd)?;
        let mut elsewhere = self
            .elsewhere
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        *elsewhere = match (*elsewhere, usage) {
            (Some(total), Some(usage)) => Some(Usage {
                input: add_reported(total.input, usage.input),
                output: add_reported(total.output, usage.output),
                cache_read: add_reported(total.cache_read, usage.cache_read),
                cache_write: add_reported(total.cache_write, usage.cache_write),
                reasoning: add_reported(total.reasoning, usage.reasoning),
            }),
            _ => None,
        };
        Ok(())
    }

    /// Refuse when the spend ceiling has been reached or cannot be checked, the same way
    /// [`RunBudget::reserve`] does, without counting a request. For requests outside the request
    /// and output limits, such as summaries; record their cost with [`RunBudget::record_spend`].
    pub(crate) fn check_spend(&self) -> Result<(), BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        Ok(state.check_spend()?)
    }

    /// The spend ceiling in micro-dollars, when one is set.
    pub fn spend_ceiling(&self) -> Result<Option<u64>, BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        Ok(state.limits().spend_ceiling())
    }

    /// The most output tokens one request may ask for, before what is left of the run's output
    /// limit is taken into account.
    pub(crate) fn output_per_request(&self) -> Result<u32, BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        Ok(state.limits().output_per_request())
    }

    /// Atomically admit a request, its output cap and `estimate`, a guess at its cost held against
    /// the spend ceiling until it finishes, before it can reach a provider. The permit settles it:
    /// see [`InFlight`].
    pub(crate) fn admit(self: &Arc<Self>, estimate: Option<u64>) -> Result<InFlight, BudgetError> {
        let output = {
            let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
            let (next, output) = state.admit_estimated(estimate)?;
            *state = next;
            output
        };
        Ok(InFlight {
            budget: Arc::clone(self),
            output,
            estimate,
            sent: false,
            settled: false,
        })
    }

    /// Count one finished request admitted with `estimate`, releasing the estimate.
    fn settle(
        &self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
        estimate: Option<u64>,
    ) -> Result<(), BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        *state = state.finish_estimated(reply(usage, cost_micro_usd), estimate)?;
        Ok(())
    }

    /// Atomically reserve a request and its output cap before it can reach a provider.
    #[cfg(test)]
    pub(crate) fn reserve(&self) -> Result<u32, BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let (next, output) = state.admit()?;
        *state = next;
        Ok(output)
    }

    /// Record a response, or a failed request (`usage` is `None`), and what it cost: `None` when
    /// unknown. A failure costs zero only when the provider provably did no work
    /// ([`recode_core::LlmError::failure_cost_micro_usd`]); otherwise it may have been billed.
    /// Refused, counting nothing, when no request is in flight.
    #[cfg(test)]
    pub(crate) fn finish(
        &self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
    ) -> Result<(), BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        *state = state.finish(reply(usage, cost_micro_usd))?;
        Ok(())
    }

    pub fn usage(&self) -> Result<RunUsage, BudgetError> {
        let usage = self
            .state
            .lock()
            .map_err(|_| BudgetError::Unavailable)?
            .usage();
        let elsewhere = *self
            .elsewhere
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        let with = |own: Option<u64>, field: fn(&Usage) -> Option<u64>| {
            let other = elsewhere.as_ref()?;
            own.map(|own| own.saturating_add(field(other).unwrap_or(0)))
        };
        Ok(RunUsage {
            admitted_requests: usage.admitted_requests,
            completed_requests: usage.completed_requests,
            failed_requests: usage.failed_requests,
            in_flight_requests: usage.in_flight_requests,
            requested_output_tokens: usage.requested_output_tokens,
            reserved_micro_usd: usage.reserved_micro_usd,
            reservation_limit_micro_usd: usage.reservation_limit_micro_usd,
            input_tokens: with(usage.input_tokens, |other| other.input),
            output_tokens: with(usage.output_tokens, |other| other.output),
            cache_read_tokens: with(usage.cache_read_tokens, |other| other.cache_read),
            cache_write_tokens: with(usage.cache_write_tokens, |other| other.cache_write),
            reasoning_tokens: with(usage.reasoning_tokens, |other| other.reasoning),
            spent_micro_usd: usage.spent_micro_usd,
            in_flight_estimate_micro_usd: usage.in_flight_estimate_micro_usd,
        })
    }
}

/// A running token count plus one more report. A figure never reported stays `None`.
fn add_reported(total: Option<u64>, more: Option<u64>) -> Option<u64> {
    match more {
        Some(more) => Some(total.unwrap_or(0).saturating_add(more)),
        None => total,
    }
}

/// What the take spent that the budget has not counted yet, given the take's own totals, its
/// overdubs' totals, and the overdub totals counted last time (`None` on a resumed take's first
/// turn). Returns the tokens to add and the cost, each `None` when some of it is unknown.
///
/// On a resumed take's first turn this is everything spent before this process, cost only, as
/// the budget's token totals cover this process's requests. After that it is what the overdubs
/// added since the last look: the take's own requests are this process's, counted as they finish.
pub(crate) fn uncounted_spend(
    own: &recode_store::Totals,
    overdubs: &recode_store::Totals,
    counted: Option<&recode_store::Totals>,
) -> (Option<Usage>, Option<u64>) {
    let Some(counted) = counted else {
        let known = own.unpriced_calls == 0 && overdubs.unpriced_calls == 0;
        let cost = known.then(|| {
            own.known_cost_micro_usd
                .unwrap_or(0)
                .saturating_add(overdubs.known_cost_micro_usd.unwrap_or(0))
        });
        return (Some(Usage::default()), cost);
    };
    let since =
        |now: Option<u64>, then: Option<u64>| now.map(|now| now.saturating_sub(then.unwrap_or(0)));
    let usage = Usage {
        input: since(overdubs.usage.input, counted.usage.input),
        output: since(overdubs.usage.output, counted.usage.output),
        cache_read: since(overdubs.usage.cache_read, counted.usage.cache_read),
        cache_write: since(overdubs.usage.cache_write, counted.usage.cache_write),
        reasoning: since(overdubs.usage.reasoning, counted.usage.reasoning),
    };
    // A request of unknown cost may have failed or been lost, so its tokens are unknown too.
    let known = overdubs.unpriced_calls <= counted.unpriced_calls;
    let cost = known.then(|| {
        overdubs
            .known_cost_micro_usd
            .unwrap_or(0)
            .saturating_sub(counted.known_cost_micro_usd.unwrap_or(0))
    });
    (known.then_some(usage), cost)
}

/// The kernel's reply for a response (`usage` is `Some`) or a failure, and what it cost.
fn reply(usage: Option<&Usage>, cost_micro_usd: Option<u64>) -> Reply {
    match usage {
        Some(usage) => Reply::Completed(Report {
            input: usage.input,
            output: usage.output,
            cache_read: usage.cache_read,
            cache_write: usage.cache_write,
            reasoning: usage.reasoning,
            cost_micro_usd,
        }),
        None => Reply::Failed { cost_micro_usd },
    }
}

/// One admitted model request, from admission until its reply or failure is counted. It cannot be
/// copied and is settled once: [`InFlight::settle`] consumes it, so a request cannot be counted
/// twice or count against another request's estimate. Dropped unsettled (an early return, a
/// panic, or a cancelled turn), it counts as a failed request: costing nothing while it was never
/// marked sent, and at an unknown cost once it was, because the provider may have done the work.
#[must_use = "an admitted request that is dropped counts as a failed request"]
pub(crate) struct InFlight {
    budget: Arc<RunBudget>,
    output: u32,
    estimate: Option<u64>,
    sent: bool,
    settled: bool,
}

impl InFlight {
    /// The most output tokens this request may ask for.
    pub(crate) fn output(&self) -> u32 {
        self.output
    }

    /// Call just before the request is handed to the provider. From here on a request that is
    /// dropped unsettled may have been billed.
    pub(crate) fn mark_sent(&mut self) {
        self.sent = true;
    }

    /// Count the reply (`usage` is `Some`) or the failure, and what it cost: `None` when unknown.
    /// A failure costs zero only when the provider provably did no work
    /// ([`recode_core::LlmError::failure_cost_micro_usd`]).
    pub(crate) fn settle(
        mut self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
    ) -> Result<(), BudgetError> {
        self.settled = true;
        self.budget.settle(usage, cost_micro_usd, self.estimate)
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let cost_micro_usd = if self.sent { None } else { Some(0) };
        // Nothing to report to from a drop; a poisoned lock already makes every later step fail.
        let _ = self.budget.settle(None, cost_micro_usd, self.estimate);
    }
}

/// A guess at what `request` to `model` will cost, in micro-dollars, held against the spend
/// ceiling while it is in flight: its input as [`recode_llm::estimate_tokens`] counts it, doubled
/// because that count can be off by half, priced as fresh input or as a cache write, whichever
/// costs more, plus `output` output tokens. `None` when the model has no price. A guess, not a
/// bound: a reply can cost more.
pub(crate) fn estimate_request_cost(
    model: &str,
    provider_price: Option<Price>,
    request: &ModelRequest,
    output: u32,
    tempo: Tempo,
) -> Option<u64> {
    let input = recode_llm::estimate_tokens(request).checked_mul(2)?;
    let output = Some(u64::from(output));
    let fresh = Usage {
        input: Some(input),
        output,
        ..Usage::default()
    };
    let written = Usage {
        input: Some(0),
        output,
        cache_write: Some(input),
        ..Usage::default()
    };
    let price = |usage: &Usage| {
        recode_llm::caps::request_cost_micro_usd(model, provider_price, usage, tempo)
    };
    Some(price(&fresh)?.max(price(&written)?))
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn spend_outside_the_request_limits_is_checked_and_counted() {
        let budget = RunBudget::new(ten_requests())
            .unwrap()
            .with_spend_limit(Some(300))
            .unwrap();
        budget.check_spend().unwrap();
        budget.record_spend(Some(300)).unwrap();

        assert!(matches!(
            budget.check_spend(),
            Err(BudgetError::SpendExhausted { limit: 300 })
        ));
        assert!(matches!(
            budget.reserve(),
            Err(BudgetError::SpendExhausted { .. })
        ));
        assert_eq!(budget.usage().unwrap().admitted_requests, 0);

        let open = RunBudget::new(ten_requests()).unwrap();
        open.record_spend(None).unwrap();
        assert!(open.check_spend().is_ok(), "no ceiling, nothing to check");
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
            per_request_micro_usd: tc
                .draw(gs::integers::<u64>().min_value(1).max_value(max_micro_usd)),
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
                3 => budget.check_spend(),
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
    fn usage_forwards_measured_spent_micro_usd() {
        let budget = RunBudget::new(ten_requests()).unwrap();
        let _ = budget.reserve().unwrap();
        let usage = Usage {
            input: Some(1_000_000),
            output: Some(100_000),
            cache_read: Some(500_000),
            cache_write: None,
            reasoning: None,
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
    fn helpers_in_flight_together_are_admitted_only_while_their_estimates_fit() {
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
            4,
            "the fourth starts at 900 held; the fifth would at 1,200"
        );
        assert_eq!(budget.usage().unwrap().in_flight_estimate_micro_usd, 1_200);
        for permit in permits {
            permit.settle(Some(&reported()), Some(100)).unwrap();
        }
        let usage = budget.usage().unwrap();
        assert_eq!(usage.in_flight_estimate_micro_usd, 0);
        assert_eq!(usage.spent_micro_usd, Some(400));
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

    #[test]
    fn a_request_to_a_model_with_no_price_has_no_estimate() {
        let request = ModelRequest::simple(
            "no-such-model",
            recode_core::Channel::Main,
            "x".repeat(4_000),
            Vec::new(),
        );
        assert_eq!(
            estimate_request_cost("no-such-model", None, &request, 100, Tempo::Steady),
            None
        );
        // Micro-dollars per million tokens: $1 input, $10 output, $2 cache writes.
        let price = Price {
            input: 1_000_000,
            output: 10_000_000,
            cache_read: 100_000,
            cache_write: 2_000_000,
        };
        let estimate =
            estimate_request_cost("no-such-model", Some(price), &request, 100, Tempo::Steady)
                .unwrap();
        // About 1,000 input tokens, doubled, at the cache-write rate: 4,000; 100 output: 1,000.
        assert!((4_000..=5_100).contains(&estimate), "{estimate}");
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
        let (usage, cost) = uncounted_spend(&spent(400, 0, Some(90)), &spent(30, 0, Some(9)), None);
        assert_eq!(cost, Some(430));
        assert_eq!(
            usage,
            Some(Usage::default()),
            "earlier tokens are not this process's"
        );

        let (_, cost) = uncounted_spend(&spent(400, 0, None), &spent(30, 1, None), None);
        assert_eq!(cost, None, "an earlier overdub of unknown cost");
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
            Some(&before),
        );
        assert_eq!(
            cost,
            Some(15),
            "the take's own requests are counted as they finish"
        );
        assert_eq!(usage.and_then(|usage| usage.input), Some(3));

        let (usage, cost) =
            uncounted_spend(&spent(0, 0, None), &spent(45, 1, Some(12)), Some(&before));
        assert_eq!(cost, None, "a new overdub request of unknown cost");
        assert_eq!(
            usage, None,
            "a failed or lost request's tokens are unknown too"
        );
        let after = spent(45, 1, None);
        let (_, cost) = uncounted_spend(&spent(0, 0, None), &spent(45, 1, None), Some(&after));
        assert_eq!(
            cost,
            Some(0),
            "the same unknown request is not counted twice"
        );
    }
}
