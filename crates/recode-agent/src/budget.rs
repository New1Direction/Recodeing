//! Shared admission limits and truthful usage accounting for model requests.
//!
//! The output budget is the sum of the maximum outputs requested from the provider. Reservations
//! are never refunded: even a failed or interrupted request may have reached the provider. This is
//! not a dollar limit, an input-token limit, or a guarantee about a provider's actual billing.

use recode_core::{Coded, Usage};
use serde::Serialize;
use std::sync::Mutex;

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
    #[error("request and output limits must be greater than zero")]
    Invalid,
    #[error("the run's model request limit of {0} has been reached")]
    RequestsExhausted(u32),
    #[error("the run's requested output token limit has been reached")]
    OutputExhausted,
    #[error("the run's user-declared estimated cost reservation has been reached")]
    CostExhausted,
    #[error("the run's model usage meter is unavailable")]
    Unavailable,
}

impl Coded for BudgetError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid => "invalid_run_limit",
            Self::RequestsExhausted(_) => "request_limit",
            Self::OutputExhausted => "output_limit",
            Self::CostExhausted => "cost_reservation_limit",
            Self::Unavailable => "meter_unavailable",
        }
    }
}

impl BudgetError {
    /// Whether `code` names a limit that refused a request before it was recorded or sent
    /// (see [`RunBudget::reserve`]). A turn that ended this way left nothing unknown.
    pub(crate) fn stopped_before_sending(code: &str) -> bool {
        matches!(
            code,
            "request_limit" | "output_limit" | "cost_reservation_limit"
        )
    }
}

/// Counts admitted calls, including calls whose effects are unknown.
pub struct RunBudget {
    limits: RunLimits,
    cost: Option<CostReservation>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    admitted: u32,
    completed: u32,
    failed: u32,
    reserved_output: u64,
    reserved_micro_usd: u64,
    input: Count,
    output: Count,
    cache_read: Count,
    cache_write: Count,
    reasoning: Count,
}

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
}

impl RunBudget {
    pub fn new(limits: RunLimits) -> Result<Self, BudgetError> {
        Self::with_cost_reservation(limits, None)
    }

    pub fn with_cost_reservation(
        limits: RunLimits,
        cost: Option<CostReservation>,
    ) -> Result<Self, BudgetError> {
        if limits.max_requests == 0
            || limits.output_per_request == 0
            || limits.max_requested_output == Some(0)
            || cost.is_some_and(|c| {
                c.max_micro_usd == 0
                    || c.per_request_micro_usd == 0
                    || c.per_request_micro_usd > c.max_micro_usd
            })
        {
            return Err(BudgetError::Invalid);
        }
        Ok(Self {
            limits,
            cost,
            state: Mutex::new(State::default()),
        })
    }

    /// Atomically reserve a request and its output cap before it can reach a provider.
    pub(crate) fn reserve(&self) -> Result<u32, BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        if state.admitted >= self.limits.max_requests {
            return Err(BudgetError::RequestsExhausted(self.limits.max_requests));
        }
        let remaining = self
            .limits
            .max_requested_output
            .map(|total| total.saturating_sub(state.reserved_output))
            .unwrap_or(u64::MAX);
        if remaining == 0 {
            return Err(BudgetError::OutputExhausted);
        }
        if let Some(cost) = self.cost {
            if cost.per_request_micro_usd
                > cost.max_micro_usd.saturating_sub(state.reserved_micro_usd)
            {
                return Err(BudgetError::CostExhausted);
            }
            state.reserved_micro_usd += cost.per_request_micro_usd;
        }
        let output = u64::from(self.limits.output_per_request).min(remaining) as u32;
        state.admitted += 1;
        state.reserved_output += u64::from(output);
        Ok(output)
    }

    /// Record a response or a failed request. Failures may have incurred unreported usage.
    pub(crate) fn finish(&self, usage: Option<&Usage>) -> Result<(), BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        if let Some(usage) = usage {
            state.completed += 1;
            state.input.observe(usage.input);
            state.output.observe(usage.output);
            state.cache_read.observe(usage.cache_read);
            state.cache_write.observe(usage.cache_write);
            state.reasoning.observe(usage.reasoning);
        } else {
            state.failed += 1;
        }
        Ok(())
    }

    pub fn usage(&self) -> Result<RunUsage, BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let in_flight = state
            .admitted
            .saturating_sub(state.completed + state.failed);
        let complete = state.admitted > 0 && state.failed == 0 && in_flight == 0;
        Ok(RunUsage {
            admitted_requests: state.admitted,
            completed_requests: state.completed,
            failed_requests: state.failed,
            in_flight_requests: in_flight,
            requested_output_tokens: state.reserved_output,
            reserved_micro_usd: self.cost.map(|_| state.reserved_micro_usd),
            reservation_limit_micro_usd: self.cost.map(|cost| cost.max_micro_usd),
            input_tokens: state.input.reported(complete),
            output_tokens: state.output.reported(complete),
            cache_read_tokens: state.cache_read.reported(complete),
            cache_write_tokens: state.cache_write.reported(complete),
            reasoning_tokens: state.reasoning.reported(complete),
        })
    }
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
        budget.finish(None).unwrap();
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
            .finish(Some(&Usage {
                input: Some(12),
                output: Some(4),
                cache_read: Some(3),
                reasoning: Some(2),
                ..Usage::default()
            }))
            .unwrap();
        assert_eq!(budget.usage().unwrap().input_tokens, Some(12));
        assert_eq!(budget.usage().unwrap().cache_read_tokens, Some(3));
        assert_eq!(budget.usage().unwrap().cache_write_tokens, None);
        assert_eq!(budget.usage().unwrap().reasoning_tokens, Some(2));
        assert_eq!(budget.reserve().unwrap(), 100);
        budget.finish(None).unwrap();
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
            .finish(Some(&Usage {
                input: Some(0),
                ..Usage::default()
            }))
            .unwrap();
        assert_eq!(missing.usage().unwrap().input_tokens, Some(0));
        assert_eq!(missing.usage().unwrap().output_tokens, None);
    }
}
