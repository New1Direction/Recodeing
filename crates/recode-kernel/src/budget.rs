//! Admission and accounting for a run's model requests.
//!
//! A request is admitted ([`Budget::admit`]) before it is recorded or sent, and finished
//! ([`Budget::finish`]) once its reply, or its failure, is known. Admission refuses a request that
//! would pass any limit, checked in this order:
//!
//! 1. the number of requests;
//! 2. the sum of the output tokens requested;
//! 3. the spend ceiling: the measured cost of earlier requests, which must be known;
//! 4. the user-declared cost reservation, an estimate per request.
//!
//! Reservations are never refunded: a failed request may have reached the provider. Token counts
//! and costs are added with checked arithmetic. A missing or overflowing value makes its total
//! unknown, never zero.

/// The user-declared reservation per request: an estimate, not a provider's bill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Reservation {
    /// The most the run may reserve, in micro-dollars.
    pub max_micro_usd: u64,
    /// What each admitted request reserves, in micro-dollars.
    pub per_request_micro_usd: u64,
}

/// A limit that cannot work: zero, or a per-request reservation larger than its maximum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidLimits;

/// The limits of one run. Every limit is greater than zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    max_requests: u32,
    output_per_request: u32,
    max_requested_output: Option<u64>,
    reservation: Option<Reservation>,
    spend_ceiling: Option<u64>,
}

impl Limits {
    /// At most `max_requests` requests, each asking for at most `output_per_request` output
    /// tokens, and no other limit.
    pub const fn new(max_requests: u32, output_per_request: u32) -> Result<Self, InvalidLimits> {
        if max_requests == 0 || output_per_request == 0 {
            return Err(InvalidLimits);
        }
        Ok(Self {
            max_requests,
            output_per_request,
            max_requested_output: None,
            reservation: None,
            spend_ceiling: None,
        })
    }

    /// Cap the sum of the output tokens requested across the run. `None` sets no cap.
    pub const fn with_requested_output(self, cap: Option<u64>) -> Result<Self, InvalidLimits> {
        if let Some(0) = cap {
            return Err(InvalidLimits);
        }
        Ok(Self {
            max_requested_output: cap,
            ..self
        })
    }

    /// Reserve an estimate for each request, up to a maximum. `None` reserves nothing.
    pub const fn with_reservation(
        self,
        reservation: Option<Reservation>,
    ) -> Result<Self, InvalidLimits> {
        if let Some(r) = reservation
            && (r.max_micro_usd == 0
                || r.per_request_micro_usd == 0
                || r.per_request_micro_usd > r.max_micro_usd)
        {
            return Err(InvalidLimits);
        }
        Ok(Self {
            reservation,
            ..self
        })
    }

    /// Refuse requests once the measured spend reaches `ceiling` micro-dollars, or once it cannot
    /// be known. `None` sets no ceiling.
    pub const fn with_spend_ceiling(self, ceiling: Option<u64>) -> Result<Self, InvalidLimits> {
        if let Some(0) = ceiling {
            return Err(InvalidLimits);
        }
        Ok(Self {
            spend_ceiling: ceiling,
            ..self
        })
    }

    pub const fn max_requests(&self) -> u32 {
        self.max_requests
    }

    pub const fn output_per_request(&self) -> u32 {
        self.output_per_request
    }

    pub const fn max_requested_output(&self) -> Option<u64> {
        self.max_requested_output
    }

    pub const fn reservation(&self) -> Option<Reservation> {
        self.reservation
    }

    pub const fn spend_ceiling(&self) -> Option<u64> {
        self.spend_ceiling
    }
}

/// Why a request was not admitted. Nothing was counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `limit` requests have been admitted.
    Requests { limit: u32 },
    /// The sum of the output tokens requested has reached its cap.
    Output,
    /// The measured spend has reached the spend ceiling.
    SpendReached { ceiling: u64 },
    /// An earlier cost is unknown, so the spend ceiling cannot be checked.
    SpendUnknown,
    /// The next reservation would pass the reservation maximum.
    Reservation,
}

/// [`Budget::finish`] was called with no request in flight. Nothing was counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NothingInFlight;

/// What a completed request reported. `None` means the provider did not report that count, or
/// the cost cannot be known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Report {
    /// Fresh input tokens, excluding cache reads and writes.
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    /// Reasoning tokens, which a provider may already count in `output`.
    pub reasoning: Option<u64>,
    pub cost_micro_usd: Option<u64>,
}

/// How a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Reply {
    /// The provider answered, and reported these counts.
    Completed(Report),
    /// The request failed. Its cost is `Some(0)` only when the provider provably did no work.
    Failed { cost_micro_usd: Option<u64> },
}

/// What the run has used. Token totals are unknown while a request is in flight, after any
/// request failed, or when any reply left that count out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub admitted_requests: u32,
    pub completed_requests: u32,
    pub failed_requests: u32,
    pub in_flight_requests: u32,
    pub requested_output_tokens: u64,
    /// The sum of reservations when the run reserves, not a provider's charge.
    pub reserved_micro_usd: Option<u64>,
    pub reservation_limit_micro_usd: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    /// The measured spend, while every cost counted so far is known.
    pub spent_micro_usd: Option<u64>,
}

/// A running sum that becomes unknown, for good, once a value is missing or the sum overflows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
struct Total {
    sum: u64,
    unknown: bool,
}

impl Total {
    const ZERO: Self = Self {
        sum: 0,
        unknown: false,
    };

    #[inline]
    const fn add(self, value: Option<u64>) -> Self {
        let sum = match value {
            Some(value) => self.sum.checked_add(value),
            None => None,
        };
        match sum {
            Some(sum) => Self { sum, ..self },
            None => Self {
                unknown: true,
                ..self
            },
        }
    }

    const fn known(self) -> Option<u64> {
        if self.unknown { None } else { Some(self.sum) }
    }
}

/// The budget of one run: its limits and what it has used so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    limits: Limits,
    admitted: u32,
    completed: u32,
    failed: u32,
    requested_output: u64,
    reserved_micro_usd: u64,
    input: Total,
    output: Total,
    cache_read: Total,
    cache_write: Total,
    reasoning: Total,
    spent: Total,
}

impl Budget {
    /// A run that has used nothing yet.
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            admitted: 0,
            completed: 0,
            failed: 0,
            requested_output: 0,
            reserved_micro_usd: 0,
            input: Total::ZERO,
            output: Total::ZERO,
            cache_read: Total::ZERO,
            cache_write: Total::ZERO,
            reasoning: Total::ZERO,
            spent: Total::ZERO,
        }
    }

    pub const fn limits(&self) -> Limits {
        self.limits
    }

    /// The same budget under another spend ceiling. What it has used carries over.
    pub const fn with_spend_ceiling(self, ceiling: Option<u64>) -> Result<Self, InvalidLimits> {
        match self.limits.with_spend_ceiling(ceiling) {
            Ok(limits) => Ok(Self { limits, ..self }),
            Err(error) => Err(error),
        }
    }

    /// Admit one request: the budget after it, and the most output tokens it may ask for.
    #[inline]
    pub fn admit(&self) -> Result<(Self, u32), Refusal> {
        let limits = self.limits;
        if self.admitted >= limits.max_requests {
            return Err(Refusal::Requests {
                limit: limits.max_requests,
            });
        }
        let remaining = match limits.max_requested_output {
            Some(cap) => cap.saturating_sub(self.requested_output),
            None => u64::MAX,
        };
        if remaining == 0 {
            return Err(Refusal::Output);
        }
        self.check_spend()?;
        let reserved_micro_usd = match limits.reservation {
            Some(reservation) => {
                let room = reservation
                    .max_micro_usd
                    .saturating_sub(self.reserved_micro_usd);
                if reservation.per_request_micro_usd > room {
                    return Err(Refusal::Reservation);
                }
                // No overflow: the reservation fits in `room`, which is at most the maximum less
                // what is reserved.
                self.reserved_micro_usd + reservation.per_request_micro_usd
            }
            None => self.reserved_micro_usd,
        };
        let output = match u32::try_from(remaining) {
            Ok(remaining) if remaining < limits.output_per_request => remaining,
            _ => limits.output_per_request,
        };
        let Some(requested_output) = self.requested_output.checked_add(u64::from(output)) else {
            return Err(Refusal::Output);
        };
        let next = Self {
            // No overflow: `admitted` is below `max_requests`.
            admitted: self.admitted + 1,
            requested_output,
            reserved_micro_usd,
            ..*self
        };
        Ok((next, output))
    }

    /// Refuse when the spend ceiling has been reached, or when an earlier cost is unknown so the
    /// ceiling cannot be checked. Without a ceiling, nothing is refused.
    #[inline]
    pub const fn check_spend(&self) -> Result<(), Refusal> {
        let Some(ceiling) = self.limits.spend_ceiling else {
            return Ok(());
        };
        match self.spent.known() {
            None => Err(Refusal::SpendUnknown),
            Some(spent) if spent >= ceiling => Err(Refusal::SpendReached { ceiling }),
            Some(_) => Ok(()),
        }
    }

    /// Count a finished request: its reply, or its failure.
    #[inline]
    pub fn finish(&self, reply: Reply) -> Result<Self, NothingInFlight> {
        if self.in_flight() == 0 {
            return Err(NothingInFlight);
        }
        // No overflow below: a request in flight means fewer than `admitted` have finished.
        Ok(match reply {
            Reply::Completed(report) => Self {
                completed: self.completed + 1,
                input: self.input.add(report.input),
                output: self.output.add(report.output),
                cache_read: self.cache_read.add(report.cache_read),
                cache_write: self.cache_write.add(report.cache_write),
                reasoning: self.reasoning.add(report.reasoning),
                spent: self.spent.add(report.cost_micro_usd),
                ..*self
            },
            Reply::Failed { cost_micro_usd } => Self {
                failed: self.failed + 1,
                spent: self.spent.add(cost_micro_usd),
                ..*self
            },
        })
    }

    /// Count spend that did not go through [`Budget::admit`]: what the take spent before this run,
    /// or a request outside the request limits. `None` when the cost is unknown.
    #[must_use]
    #[inline]
    pub const fn record_spend(&self, cost_micro_usd: Option<u64>) -> Self {
        Self {
            spent: self.spent.add(cost_micro_usd),
            ..*self
        }
    }

    /// Requests admitted and not yet finished.
    #[inline]
    pub const fn in_flight(&self) -> u32 {
        self.admitted
            .saturating_sub(self.completed.saturating_add(self.failed))
    }

    #[inline]
    pub const fn usage(&self) -> Usage {
        let in_flight = self.in_flight();
        let complete = self.admitted > 0 && self.failed == 0 && in_flight == 0;
        let (reserved_micro_usd, reservation_limit_micro_usd) = match self.limits.reservation {
            Some(reservation) => (
                Some(self.reserved_micro_usd),
                Some(reservation.max_micro_usd),
            ),
            None => (None, None),
        };
        Usage {
            admitted_requests: self.admitted,
            completed_requests: self.completed,
            failed_requests: self.failed,
            in_flight_requests: in_flight,
            requested_output_tokens: self.requested_output,
            reserved_micro_usd,
            reservation_limit_micro_usd,
            input_tokens: reported(self.input, complete),
            output_tokens: reported(self.output, complete),
            cache_read_tokens: reported(self.cache_read, complete),
            cache_write_tokens: reported(self.cache_write, complete),
            reasoning_tokens: reported(self.reasoning, complete),
            spent_micro_usd: self.spent.known(),
        }
    }

    /// Whether every count is within its limit and no more requests have finished than were
    /// admitted. True of [`Budget::new`] and of every budget its steps reach: the Kani proof
    /// `every_step_keeps_the_limits` checks that each step keeps it, from any budget where it
    /// holds.
    pub fn within_limits(&self) -> bool {
        let limits = self.limits;
        let finished = u64::from(self.completed) + u64::from(self.failed);
        finished <= u64::from(self.admitted)
            && self.admitted <= limits.max_requests
            && limits
                .max_requested_output
                .is_none_or(|cap| self.requested_output <= cap)
            && match limits.reservation {
                Some(reservation) => self.reserved_micro_usd <= reservation.max_micro_usd,
                None => self.reserved_micro_usd == 0,
            }
    }
}

/// A token total is reported only when every admitted request completed and reported it.
const fn reported(total: Total, complete: bool) -> Option<u64> {
    if complete { total.known() } else { None }
}

#[cfg(test)]
mod tests {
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
        assert!(below.admit().is_ok());
        let at = below.record_spend(Some(1));
        assert_eq!(at.admit(), Err(Refusal::SpendReached { ceiling: 300 }));
        assert_eq!(
            at.check_spend(),
            Err(Refusal::SpendReached { ceiling: 300 })
        );
        let unknown = below.record_spend(None);
        assert_eq!(unknown.admit(), Err(Refusal::SpendUnknown));
        let overflow = below.record_spend(Some(u64::MAX));
        assert_eq!(overflow.admit(), Err(Refusal::SpendUnknown));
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
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// One step of a run.
    #[derive(kani::Arbitrary)]
    enum Step {
        Admit,
        Finish(Reply),
        Spend(Option<u64>),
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
        };
        kani::assume(budget.within_limits());
        budget
    }

    /// From any budget within its limits, any step keeps it within its limits, and no step can
    /// panic or overflow (Kani checks every arithmetic operation). A request is admitted only
    /// while the measured spend is known and below the spend ceiling, and asks for between one
    /// token and the per-request cap. Spend is never forgotten: its sum only grows, and once
    /// unknown it stays unknown. The limits never change.
    #[kani::proof]
    fn every_step_keeps_the_limits() {
        let budget = any_budget();
        let next = match kani::any::<Step>() {
            Step::Admit => match budget.admit() {
                Ok((next, output)) => {
                    assert!(output >= 1 && output <= budget.limits.output_per_request);
                    assert!(next.admitted == budget.admitted + 1);
                    if let Some(ceiling) = budget.limits.spend_ceiling {
                        assert!(matches!(budget.spent.known(), Some(spent) if spent < ceiling));
                    }
                    next
                }
                Err(_) => return,
            },
            Step::Finish(reply) => match budget.finish(reply) {
                Ok(next) => next,
                Err(NothingInFlight) => {
                    assert!(budget.in_flight() == 0);
                    return;
                }
            },
            Step::Spend(cost) => budget.record_spend(cost),
        };
        assert!(next.within_limits());
        assert!(next.limits == budget.limits);
        assert!(next.spent.sum >= budget.spent.sum);
        assert!(!budget.spent.unknown || next.spent.unknown);
    }
}
