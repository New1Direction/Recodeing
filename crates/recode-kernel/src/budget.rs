//! Admission and accounting for a run's model requests.
//!
//! A request is admitted ([`Budget::admit`]) before it is recorded or sent, and finished
//! ([`Budget::finish`]) once its reply, or its failure, is known. Admission refuses a request that
//! would pass any limit, checked in this order:
//!
//! 1. the number of requests;
//! 2. the sum of the output tokens requested;
//! 3. the spend ceiling: the measured cost of earlier requests, which must be known, plus the
//!    worst cases held for requests still in flight, plus this request's own worst case, must stay
//!    within it ([`Budget::admit_estimated`]). Under a ceiling, a request with no worst case is
//!    refused;
//! 4. the user-declared cost reservation, an estimate per request.
//!
//! Reservations are never refunded: a failed request may have reached the provider. The worst
//! case held for a request in flight is released when it finishes, and its measured cost, or
//! unknown, is counted instead. Token counts and costs are added with checked arithmetic. A missing or
//! overflowing value makes its total unknown, never zero.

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
    /// The measured spend has reached the spend ceiling, or this request's worst case, with those
    /// already held, would pass it.
    SpendReached { ceiling: u64 },
    /// Under a spend ceiling, the request has no worst case to hold, as its model has no price.
    Unpriced,
    /// An earlier cost is unknown, so the spend ceiling cannot be checked.
    SpendUnknown,
    /// The next reservation would pass the reservation maximum.
    Reservation,
    /// The estimates held for requests in flight cannot be added up without overflowing.
    EstimateOverflow,
}

/// [`Budget::finish`] was called with no request in flight. Nothing was counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NothingInFlight;

/// Why [`Budget::finish_estimated`] counted nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishRefusal {
    /// No request is in flight.
    NothingInFlight,
    /// The estimate given back is not one that is held: it is larger than the estimates held, or
    /// the last request in flight gave back less than what is still held.
    EstimateNotHeld,
}

/// Why [`Budget::bump_spend_ceiling`] refused to raise the hard spend cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BumpRefusal {
    /// A spend ceiling must be greater than zero.
    ZeroCeiling,
    /// The requested ceiling does not strictly raise the existing ceiling.
    NotHigher { current: u64, requested: u64 },
    /// Earlier spend is unknown, so a spend ceiling cannot be safely checked or re-armed.
    SpendUnknown,
    /// Committed spend (measured plus in-flight estimates) already meets or exceeds `requested`.
    BelowCommittedSpend { committed: u64, requested: u64 },
}

/// Why the kernel spend fuse is tripped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuseTripReason {
    /// Measured spend plus in-flight estimates reached or exceeded the hard ceiling.
    CeilingReached,
    /// Measured spend became unknown while a hard ceiling is active.
    SpendUnknown,
}

/// Live spend-fuse state computed authoritatively by the kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuseStatus {
    /// No spend ceiling is configured on this budget.
    Uncapped,
    /// Hard spend ceiling is active and has headroom for more work.
    Armed {
        spent_micro_usd: u64,
        ceiling_micro_usd: u64,
        in_flight_estimate_micro_usd: u64,
        remaining_micro_usd: u64,
    },
    /// Hard spend ceiling has tripped; no further requests may be admitted until cap is bumped.
    Tripped {
        reason: FuseTripReason,
        spent_micro_usd: Option<u64>,
        ceiling_micro_usd: u64,
        in_flight_estimate_micro_usd: u64,
    },
}

/// Why a checkpoint could not be taken or restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointError {
    /// Requests or worst-case estimates are still in flight; settle them before checkpointing.
    RequestsInFlight,
    /// The checkpoint violates budget limits or consistency invariants.
    InvalidState,
}

/// Deterministic, settled budget snapshot suitable for persistence across halt/resume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetCheckpoint {
    pub limits: Limits,
    pub completed: u32,
    pub failed: u32,
    pub requested_output: u64,
    pub reserved_micro_usd: u64,
    pub spent_micro_usd: Option<u64>,
}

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
    /// The estimates held for requests in flight: a guess at what they will cost, not a charge.
    pub in_flight_estimate_micro_usd: u64,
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
    /// The sum of the estimates of the requests in flight that were admitted with one.
    in_flight_estimate: u64,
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
            in_flight_estimate: 0,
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

    /// Monotonically raise the hard spend ceiling to `new_ceiling` micro-dollars while keeping
    /// every measured spend and request counter intact. Never lowers or clears an active ceiling,
    /// refuses unknown spend, and requires strictly positive remaining headroom after the bump.
    pub const fn bump_spend_ceiling(&self, new_ceiling: u64) -> Result<Self, BumpRefusal> {
        if new_ceiling == 0 {
            return Err(BumpRefusal::ZeroCeiling);
        }
        if let Some(current) = self.limits.spend_ceiling
            && new_ceiling <= current
        {
            return Err(BumpRefusal::NotHigher {
                current,
                requested: new_ceiling,
            });
        }
        let Some(spent) = self.spent.known() else {
            return Err(BumpRefusal::SpendUnknown);
        };
        let committed = match spent.checked_add(self.in_flight_estimate) {
            Some(total) => total,
            None => {
                return Err(BumpRefusal::BelowCommittedSpend {
                    committed: u64::MAX,
                    requested: new_ceiling,
                });
            }
        };
        if committed >= new_ceiling {
            return Err(BumpRefusal::BelowCommittedSpend {
                committed,
                requested: new_ceiling,
            });
        }
        let Ok(limits) = self.limits.with_spend_ceiling(Some(new_ceiling)) else {
            return Err(BumpRefusal::ZeroCeiling);
        };
        Ok(Self { limits, ..*self })
    }

    /// Authoritative live spend-fuse status derived purely from kernel state.
    pub const fn fuse_status(&self) -> FuseStatus {
        let Some(ceiling_micro_usd) = self.limits.spend_ceiling else {
            return FuseStatus::Uncapped;
        };
        let Some(spent_micro_usd) = self.spent.known() else {
            return FuseStatus::Tripped {
                reason: FuseTripReason::SpendUnknown,
                spent_micro_usd: None,
                ceiling_micro_usd,
                in_flight_estimate_micro_usd: self.in_flight_estimate,
            };
        };
        match spent_micro_usd.checked_add(self.in_flight_estimate) {
            Some(committed) if committed < ceiling_micro_usd => FuseStatus::Armed {
                spent_micro_usd,
                ceiling_micro_usd,
                in_flight_estimate_micro_usd: self.in_flight_estimate,
                remaining_micro_usd: ceiling_micro_usd - committed,
            },
            _ => FuseStatus::Tripped {
                reason: FuseTripReason::CeilingReached,
                spent_micro_usd: Some(spent_micro_usd),
                ceiling_micro_usd,
                in_flight_estimate_micro_usd: self.in_flight_estimate,
            },
        }
    }

    /// Produce a deterministic checkpoint once no requests or estimates remain in flight.
    pub const fn checkpoint(&self) -> Result<BudgetCheckpoint, CheckpointError> {
        if self.in_flight() != 0 || self.in_flight_estimate != 0 {
            return Err(CheckpointError::RequestsInFlight);
        }
        Ok(BudgetCheckpoint {
            limits: self.limits,
            completed: self.completed,
            failed: self.failed,
            requested_output: self.requested_output,
            reserved_micro_usd: self.reserved_micro_usd,
            spent_micro_usd: self.spent.known(),
        })
    }

    /// Re-hydrate a settled [`Budget`] from a persisted [`BudgetCheckpoint`], verifying every
    /// kernel invariant before returning.
    pub fn restore_checkpoint(cp: BudgetCheckpoint) -> Result<Self, CheckpointError> {
        let Some(admitted) = cp.completed.checked_add(cp.failed) else {
            return Err(CheckpointError::InvalidState);
        };
        let spent = match cp.spent_micro_usd {
            Some(sum) => Total {
                sum,
                unknown: false,
            },
            None => Total {
                sum: 0,
                unknown: true,
            },
        };
        let budget = Self {
            limits: cp.limits,
            admitted,
            completed: cp.completed,
            failed: cp.failed,
            requested_output: cp.requested_output,
            reserved_micro_usd: cp.reserved_micro_usd,
            input: Total::ZERO,
            output: Total::ZERO,
            cache_read: Total::ZERO,
            cache_write: Total::ZERO,
            reasoning: Total::ZERO,
            spent,
            in_flight_estimate: 0,
        };
        if !budget.within_limits() {
            return Err(CheckpointError::InvalidState);
        }
        Ok(budget)
    }

    /// Admit one request with no estimate of its cost: the budget after it, and the most output
    /// tokens it may ask for. Finish it with [`Budget::finish`].
    #[inline]
    pub fn admit(&self) -> Result<(Self, u32), Refusal> {
        self.admit_estimated(None)
    }

    /// Admit one request and hold `estimate`, the most it can cost in micro-dollars, until it
    /// finishes: the budget after it, and the most output tokens it may ask for. Under a spend
    /// ceiling a request is admitted only while the measured spend and the estimates held for the
    /// requests already in flight are below the ceiling, and its own estimate fits in what is
    /// left, so requests in flight together never hold more than the ceiling. Under a ceiling,
    /// `None` is refused ([`Refusal::Unpriced`]); without one it holds nothing. Finish it with
    /// [`Budget::finish_estimated`], giving the same estimate back.
    #[inline]
    pub fn admit_estimated(&self, estimate: Option<u64>) -> Result<(Self, u32), Refusal> {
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
        let in_flight_estimate = match estimate {
            None if limits.spend_ceiling.is_some() => return Err(Refusal::Unpriced),
            None => self.in_flight_estimate,
            Some(estimate) => match self.in_flight_estimate.checked_add(estimate) {
                Some(held) => held,
                None => return Err(Refusal::EstimateOverflow),
            },
        };
        if let Some(ceiling) = limits.spend_ceiling {
            // `check_spend` found the measured spend known.
            let spent = self.spent.sum;
            if !matches!(spent.checked_add(in_flight_estimate), Some(total) if total <= ceiling) {
                return Err(Refusal::SpendReached { ceiling });
            }
        }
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
            in_flight_estimate,
            ..*self
        };
        Ok((next, output))
    }

    /// Refuse when the measured spend and the estimates held for requests in flight have reached
    /// the spend ceiling, or when an earlier cost is unknown so the ceiling cannot be checked.
    /// Without a ceiling, nothing is refused.
    #[inline]
    pub const fn check_spend(&self) -> Result<(), Refusal> {
        let Some(ceiling) = self.limits.spend_ceiling else {
            return Ok(());
        };
        match self.spent.known() {
            None => Err(Refusal::SpendUnknown),
            Some(spent) => match spent.checked_add(self.in_flight_estimate) {
                Some(projected) if projected < ceiling => Ok(()),
                _ => Err(Refusal::SpendReached { ceiling }),
            },
        }
    }

    /// Refuse, as [`Budget::admit_estimated`] refuses on spend, a cost of at most `worst_case`
    /// that does not fit under the spend ceiling with the measured spend and the estimates held
    /// for requests in flight. Nothing is admitted or held: this is for spend outside the request
    /// limits, such as a summary, which the runtime holds itself. Without a ceiling, nothing is
    /// refused.
    #[inline]
    pub fn check_room(&self, worst_case: Option<u64>) -> Result<(), Refusal> {
        let Some(ceiling) = self.limits.spend_ceiling else {
            return Ok(());
        };
        self.check_spend()?;
        let Some(worst_case) = worst_case else {
            return Err(Refusal::Unpriced);
        };
        // `check_spend` found the measured spend known, and below the ceiling with what is held.
        let total = self
            .spent
            .sum
            .checked_add(self.in_flight_estimate)
            .and_then(|held| held.checked_add(worst_case));
        match total {
            Some(total) if total <= ceiling => Ok(()),
            _ => Err(Refusal::SpendReached { ceiling }),
        }
    }

    /// Count a finished request that was admitted with no estimate: its reply, or its failure.
    #[inline]
    pub fn finish(&self, reply: Reply) -> Result<Self, NothingInFlight> {
        match self.finish_estimated(reply, None) {
            Ok(next) => Ok(next),
            // With nothing held for it, only the last request in flight can be refused for its
            // estimate, and only when an estimated request was finished as if it had none.
            Err(FinishRefusal::NothingInFlight | FinishRefusal::EstimateNotHeld) => {
                Err(NothingInFlight)
            }
        }
    }

    /// Count a finished request: its reply, or its failure, and release the estimate it was
    /// admitted with (`None` for none). The measured cost in `reply` is counted in its place, even
    /// when it is larger. Refused, counting nothing, when no request is in flight or the estimate
    /// is not one that is held, so a step can never take back more than was held.
    #[inline]
    pub fn finish_estimated(
        &self,
        reply: Reply,
        estimate: Option<u64>,
    ) -> Result<Self, FinishRefusal> {
        let in_flight = self.in_flight();
        if in_flight == 0 {
            return Err(FinishRefusal::NothingInFlight);
        }
        let released = estimate.unwrap_or(0);
        let Some(in_flight_estimate) = self.in_flight_estimate.checked_sub(released) else {
            return Err(FinishRefusal::EstimateNotHeld);
        };
        if in_flight == 1 && in_flight_estimate != 0 {
            return Err(FinishRefusal::EstimateNotHeld);
        }
        let this = Self {
            in_flight_estimate,
            ..*self
        };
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
                ..this
            },
            Reply::Failed { cost_micro_usd } => Self {
                failed: self.failed + 1,
                spent: self.spent.add(cost_micro_usd),
                ..this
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
            in_flight_estimate_micro_usd: self.in_flight_estimate,
        }
    }

    /// Whether every count is within its limit, no more requests have finished than were
    /// admitted, and no estimate is held once nothing is in flight. True of [`Budget::new`] and of
    /// every budget its steps reach: the Kani proof `every_step_keeps_the_limits` checks that each
    /// step keeps it, from any budget where it holds.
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
            && (u64::from(self.admitted) > finished || self.in_flight_estimate == 0)
    }
}

/// A token total is reported only when every admitted request completed and reported it.
const fn reported(total: Total, complete: bool) -> Option<u64> {
    if complete { total.known() } else { None }
}

#[cfg(test)]
mod tests;

#[cfg(kani)]
mod proofs;
