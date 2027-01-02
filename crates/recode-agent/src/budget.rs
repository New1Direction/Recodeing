//! Shared admission limits and truthful usage accounting for model requests.
//!
//! The rules live in [`recode_kernel::budget`]; this module keeps the kernel's state behind a
//! lock shared by every agent in a run, and maps its refusals to coded errors.
//!
//! The output budget is the sum of the maximum outputs requested from the provider. Reservations
//! are never refunded: even a failed or interrupted request may have reached the provider.
//!
//! The spend ceiling (`limits.max_cost_micro_usd`) holds every request's worst case while it is in
//! flight: the most it can cost ([`recode_llm::worst_case`]), its whole input and its whole output
//! cap at list price. A request is admitted only when the measured cost of the take's earlier
//! requests, the worst cases of the requests already in flight and its own worst case fit under
//! the ceiling, so requests sent at once cannot pass it together. When it finishes, its measured
//! cost replaces its worst case. When any cost is unknown (a failed request that may have been
//! billed), the ceiling cannot be checked and the next request is refused; under a ceiling, a
//! request to a model with no price is refused before it is sent, as it has no worst case.
//! Summaries written for compaction and handoff count the same way ([`RunBudget::admit_summary`]),
//! outside the request and output limits.
//!
//! With a saved take, every request also claims its worst case in the store
//! ([`claim`]), where the requests other processes make for the take, such as the dashboard's
//! Oracle and Librarian, claim theirs: each counts against the others as it is sent.
//!
//! A request is admitted as an [`InFlight`] permit, which can be settled once only. Dropped
//! unsettled, because the turn returned early, failed or was cancelled, it settles itself: as
//! costing nothing while it was never sent, and at an unknown cost once it may have been.
//!
//! # Limits
//!
//! - The ceiling compares list prices, not a provider's bill. A worst case counts every byte of
//!   input as a token, so a request is refused well before its likely cost would pass the
//!   ceiling.
//! - Server tools such as web search count each use they may make at the search fee and at a whole
//!   context window of input. A request offers as many as fit, [`SERVER_TOOL_USES_UNDER_A_CEILING`]
//!   at most, and none when not one fits: see `agent/search_room.rs`.
//! - Spend this process counted before a take was resumed is read from the store's totals; the
//!   cost of helpers and summaries from before that is in the store's settled claims, which the
//!   store's check counts and this budget's own does not.

mod claim;
mod take_spend;

pub(crate) use claim::{OpenClaim, SpendTarget, end_claim, end_journaled_claim, track};
use recode_core::model::CacheCreation;
use recode_core::{Coded, Usage};
use recode_kernel::budget::{
    Budget, BumpRefusal, FinishRefusal, FuseStatus, Limits, NothingInFlight, Refusal, Reply,
    Report, Reservation,
};
use serde::Serialize;
use std::sync::{Arc, Mutex};
pub(crate) use take_spend::{TakeSpend, uncounted_spend};

/// The most uses a server tool such as web search is given in one request under a spend
/// ceiling, when it was offered with no limit of its own: each use is billed, and a worst case
/// needs a bound.
pub const SERVER_TOOL_USES_UNDER_A_CEILING: u32 = 5;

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
        "the next request could cost more than is left under this take's spend ceiling of {limit} micro-dollars (limits.max_cost_micro_usd, or RECODE_MAX_COST_MICRO_USD when that is lower)"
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
    #[error(
        "this take has a spend ceiling (limits.max_cost_micro_usd), and the model has no price \
         in Recodeing's table, or its connection does not send the output cap and the model's \
         longest reply is not known, so the most a request could cost is unknown and it was not \
         sent. \
         Declare a price on the model's connection in your settings file: for a model on this \
         machine, routing.connections.local.price = {{\"input\": 0, \"output\": 0}}. Otherwise \
         remove the ceiling to go on"
    )]
    SpendUnpriced,
    #[error("the take's shared spend meter is unavailable: {0}")]
    SharedMeter(String),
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
            Self::SpendUnpriced => "spend_unpriced",
            Self::SharedMeter(_) => "spend_meter_unavailable",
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
            Refusal::Unpriced => Self::SpendUnpriced,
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

/// Counts admitted calls, including calls whose effects are unknown.
pub struct RunBudget {
    state: Mutex<Budget>,
    /// Tokens of requests made for the take outside this budget, from
    /// [`RunBudget::record_elsewhere`]. The kernel counts only the requests it admitted. `None`
    /// once some of them are of unknown size.
    elsewhere: Mutex<Option<Usage>>,
    /// The worst cases of the summaries in flight, held against the spend ceiling beside the
    /// kernel's estimates. Locked after `state`, never before it.
    summaries: Mutex<u64>,
    /// What this run cost. The kernel's total is the whole take's, which the ceiling needs. Locked
    /// after `state` and `summaries`, never before them.
    run: Mutex<RunSpend>,
    /// What a request asks for that is not in persistent mode, when nobody chose the limit.
    usual_output: Option<u32>,
}

/// What this run cost, apart from what its take had cost before it.
#[derive(Clone, Copy)]
struct RunSpend {
    /// Lifetime detail for writes counted by the kernel, updated under the same lock.
    cache_creation: Option<CacheCreation>,
    /// `None` once the cost of some of it is unknown.
    micro_usd: Option<u64>,
    /// The take was there before this run, and its earlier cost is in the kernel's total.
    is_continued: bool,
}

impl RunSpend {
    const NOTHING: Self = Self {
        cache_creation: None,
        micro_usd: Some(0),
        is_continued: false,
    };

    fn add(self, cost_micro_usd: Option<u64>) -> Self {
        let both = self.micro_usd.zip(cost_micro_usd);
        Self {
            micro_usd: both.and_then(|(sum, cost)| sum.checked_add(cost)),
            ..self
        }
    }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation: Option<CacheCreation>,
    /// Reported reasoning tokens may already be included in output tokens.
    pub reasoning_tokens: Option<u64>,
    /// What this run cost in micro-dollars, when the cost of every request in it is known. What
    /// its take had cost before is not in it, nor are that take's tokens in the counts above.
    pub spent_micro_usd: Option<u64>,
    /// What the take has cost with everything before this run, which is what a spend ceiling is
    /// held against; `Some(None)` when a part of that is unknown. `None` when the run did not go
    /// on with a saved take, or ended before it looked at what that had cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub take_spent_micro_usd: Option<Option<u64>>,
    /// Worst cases held against the spend ceiling for the requests and summaries in flight: the
    /// most they can cost, not charges.
    pub in_flight_estimate_micro_usd: u64,
}

impl RunUsage {
    /// What a spend ceiling is held against.
    pub(crate) fn spent_under_ceiling(&self) -> Option<u64> {
        self.take_spent_micro_usd.unwrap_or(self.spent_micro_usd)
    }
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
            summaries: Mutex::new(0),
            run: Mutex::new(RunSpend::NOTHING),
            usual_output: None,
        })
    }

    /// A request asks for `usual` output tokens at most, unless it is in persistent mode. Nobody chose the limit of
    /// this run, which has room for that mode.
    pub fn with_usual_output(mut self, usual: u32) -> Self {
        self.usual_output = Some(usual);
        self
    }

    /// The limit on a reply in persistent mode, when nobody chose one and it is no more than any other reply has.
    pub(crate) fn short_replies(&self) -> Result<Option<u32>, BudgetError> {
        let most = self.output_per_request(true)?;
        Ok(self.usual_output.filter(|usual| most <= *usual))
    }

    /// Admit a request only when its worst case fits under `limit` micro-dollars with the take's
    /// measured spend and the worst cases in flight, and refuse every request once the spend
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
            summaries: Mutex::new(0),
            run: Mutex::new(RunSpend::NOTHING),
            usual_output: self.usual_output,
        })
    }

    /// Count what the take spent before this run against the ceiling, and nowhere else: it is not
    /// what this run cost. `None` when that cost is not known.
    pub fn record_spend(&self, cost_micro_usd: Option<u64>) -> Result<(), BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let mut run = self.run.lock().map_err(|_| BudgetError::Unavailable)?;
        *state = state.record_spend(cost_micro_usd);
        run.is_continued = true;
        Ok(())
    }

    /// Count requests made for the take outside this budget while the run lasts, such as the
    /// dashboard's Oracle asking a model for it: their cost against the ceiling and in what the run
    /// cost (`None` when unknown) and their tokens in [`RunBudget::usage`] (`None` when some are
    /// unknown, which makes the token totals unknown from then on). Tokens are added only to totals that are known.
    pub fn record_elsewhere(
        &self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
    ) -> Result<(), BudgetError> {
        {
            let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
            let mut run = self.run.lock().map_err(|_| BudgetError::Unavailable)?;
            *state = state.record_spend(cost_micro_usd);
            *run = run.add(cost_micro_usd);
        }
        let mut elsewhere = self
            .elsewhere
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        *elsewhere = match (*elsewhere, usage) {
            (Some(mut total), Some(usage)) => {
                total.add(usage);
                Some(total)
            }
            _ => None,
        };
        Ok(())
    }

    /// The spend ceiling in micro-dollars, when one is set.
    pub fn spend_ceiling(&self) -> Result<Option<u64>, BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        Ok(state.limits().spend_ceiling())
    }

    /// Authoritative live spend-fuse status from `recode-kernel`.
    pub fn fuse_status(&self) -> Result<FuseStatus, BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        Ok(state.fuse_status())
    }

    /// Monotonically raise the hard spend ceiling through `recode-kernel`.
    pub fn bump_spend_limit(&self, new_limit: u64) -> Result<FuseStatus, BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let next = state
            .bump_spend_ceiling(new_limit)
            .map_err(|err| match err {
                BumpRefusal::ZeroCeiling | BumpRefusal::NotHigher { .. } => BudgetError::Invalid,
                BumpRefusal::SpendUnknown => BudgetError::SpendUnknown,
                BumpRefusal::BelowCommittedSpend { requested, .. } => {
                    BudgetError::SpendExhausted { limit: requested }
                }
            })?;
        *state = next;
        Ok(state.fuse_status())
    }

    /// The most output tokens one request may ask for, before what is left of the run's output
    /// limit is taken into account.
    pub(crate) fn output_per_request(&self, is_persistent: bool) -> Result<u32, BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let most = state.limits().output_per_request();
        let usual = self.usual_output.filter(|_| !is_persistent);
        Ok(usual.map_or(most, |usual| most.min(usual)))
    }

    /// Atomically admit a request, its output cap and `estimate`, the most it can cost, held
    /// against the spend ceiling with the summaries in flight until it finishes, before it can
    /// reach a provider. The permit settles it: see [`InFlight`].
    pub(crate) fn admit(self: &Arc<Self>, estimate: Option<u64>) -> Result<InFlight, BudgetError> {
        let output = {
            let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
            let summaries = *self
                .summaries
                .lock()
                .map_err(|_| BudgetError::Unavailable)?;
            if summaries > 0 {
                let with_summaries = estimate
                    .map(|estimate| estimate.checked_add(summaries))
                    .map(|sum| sum.ok_or(BudgetError::Unavailable))
                    .transpose()?;
                state.check_room(with_summaries)?;
            }
            let (next, output) = state.admit_estimated(estimate)?;
            *state = next;
            output
        };
        Ok(InFlight {
            budget: Arc::clone(self),
            output,
            estimate,
            claim: None,
            sent: false,
            settled: false,
        })
    }

    /// Before waiting to retry, check whether even a free request would hit a limit. The kernel
    /// returns a new state which we discard. The real request still needs admission at its full cost.
    pub(crate) fn check_request_left(&self) -> Result<(), BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        state.admit_estimated(Some(0))?;
        Ok(())
    }

    /// Whether a request of at most `worst_case` fits now, with everything in flight in this process.
    /// Nothing is held: another request can take the room before this one is admitted.
    pub(crate) fn has_room(&self, worst_case: u64) -> Result<bool, BudgetError> {
        let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let summaries = *self
            .summaries
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        let all = worst_case.checked_add(summaries);
        Ok(all.is_some_and(|all| state.check_room(Some(all)).is_ok()))
    }

    /// Admit a request as [`RunBudget::admit`] does, after claiming `worst_case` on `target`'s
    /// take when there is a spend ceiling, so the requests every process makes for the take count
    /// against it together. `journaled` says whether the request is journaled as a model call:
    /// see [`end_claim`]. A refusal leaves nothing claimed or counted once it returns.
    pub(crate) async fn admit_claimed(
        self: &Arc<Self>,
        worst_case: Option<u64>,
        target: Option<&SpendTarget>,
        journaled: bool,
    ) -> Result<InFlight, BudgetError> {
        let claim = match (self.spend_ceiling()?, target) {
            (Some(ceiling), Some(target)) => {
                Some(claim::claim(target, ceiling, worst_case, journaled).await?)
            }
            (None, Some(target)) if !journaled => Some(claim::track(target).await?),
            _ => None,
        };
        let mut permit = match self.admit(worst_case) {
            Ok(permit) => permit,
            Err(refused) => {
                if let Some(claim) = claim {
                    // The refusal is what the caller needs; a release that fails is written again
                    // as the claim drops.
                    claim.release().await.ok();
                }
                return Err(refused);
            }
        };
        permit.claim = claim;
        Ok(permit)
    }

    /// Admit a summary request, or a Second Ear review, outside the request and output limits:
    /// under a spend ceiling,
    /// only when `worst_case` fits with the measured spend and every request in flight, here and,
    /// with a `target`, in every process. Refused, counting nothing, when it does not.
    pub(crate) async fn admit_summary(
        self: &Arc<Self>,
        worst_case: Option<u64>,
        target: Option<&SpendTarget>,
    ) -> Result<SummaryPermit, BudgetError> {
        let ceiling = self.spend_ceiling()?;
        let claim = match (ceiling, target) {
            (Some(ceiling), Some(target)) => {
                Some(claim::claim(target, ceiling, worst_case, false).await?)
            }
            (None, Some(target)) => Some(claim::track(target).await?),
            (_, None) => None,
        };
        let worst_case = match ceiling {
            Some(_) => worst_case.ok_or(BudgetError::SpendUnpriced)?,
            None => 0,
        };
        {
            let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
            let mut summaries = self
                .summaries
                .lock()
                .map_err(|_| BudgetError::Unavailable)?;
            let with = summaries
                .checked_add(worst_case)
                .ok_or(BudgetError::Unavailable)?;
            state.check_room(Some(with))?;
            *summaries = with;
        }
        Ok(SummaryPermit {
            budget: Arc::clone(self),
            worst_case,
            claim,
            sent: false,
            finished: false,
        })
    }

    /// Release a summary's worst case and count what it cost.
    fn end_summary(&self, worst_case: u64, cost_micro_usd: Option<u64>) -> Result<(), BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let mut summaries = self
            .summaries
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        *summaries = summaries
            .checked_sub(worst_case)
            .ok_or(BudgetError::EstimateNotHeld)?;
        let mut run = self.run.lock().map_err(|_| BudgetError::Unavailable)?;
        *state = state.record_spend(cost_micro_usd);
        *run = run.add(cost_micro_usd);
        Ok(())
    }

    /// Count one finished request admitted with `estimate`, releasing the estimate.
    fn settle(
        &self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
        estimate: Option<u64>,
    ) -> Result<(), BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let mut run = self.run.lock().map_err(|_| BudgetError::Unavailable)?;
        *state = state.finish_estimated(reply(usage, cost_micro_usd), estimate)?;
        *run = run.add(cost_micro_usd);
        run.cache_creation =
            CacheCreation::combine(run.cache_creation, usage.and_then(|u| u.cache_creation));
        Ok(())
    }

    /// Atomically reserve a request and its output cap before it can reach a provider, holding a
    /// worst case of one micro-dollar ([`TEST_WORST_CASE`]): under a spend ceiling, it is admitted
    /// exactly while the measured spend is below the ceiling.
    #[cfg(test)]
    pub(crate) fn reserve(&self) -> Result<u32, BudgetError> {
        let mut state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
        let (next, output) = state.admit_estimated(Some(TEST_WORST_CASE))?;
        *state = next;
        Ok(output)
    }

    /// Record a response, or a failed request (`usage` is `None`), and what it cost: `None` when
    /// unknown. A failure costs zero only when the provider provably did no work
    /// ([`recode_core::LlmError::failure_cost_micro_usd`]); otherwise it may have been billed.
    /// Refused, counting nothing, when no request is in flight. Finishes a request made with
    /// [`RunBudget::reserve`].
    #[cfg(test)]
    pub(crate) fn finish(
        &self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
    ) -> Result<(), BudgetError> {
        self.settle(usage, cost_micro_usd, Some(TEST_WORST_CASE))
    }

    pub fn usage(&self) -> Result<RunUsage, BudgetError> {
        let (usage, run) = {
            let state = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
            let run = *self.run.lock().map_err(|_| BudgetError::Unavailable)?;
            (state.usage(), run)
        };
        let elsewhere = *self
            .elsewhere
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        let summaries = *self
            .summaries
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        let with = |own: Option<u64>, field: fn(&Usage) -> Option<u64>| {
            let other = elsewhere.as_ref()?;
            own.map(|own| own.saturating_add(field(other).unwrap_or(0)))
        };
        let cache_write_tokens = with(usage.cache_write_tokens, |other| other.cache_write);
        let cache_creation = CacheCreation::combine(
            run.cache_creation,
            elsewhere.and_then(|other| other.cache_creation),
        )
        .filter(|split| split.matches(cache_write_tokens));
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
            cache_write_tokens,
            cache_creation,
            reasoning_tokens: with(usage.reasoning_tokens, |other| other.reasoning),
            spent_micro_usd: run.micro_usd,
            take_spent_micro_usd: run.is_continued.then_some(usage.spent_micro_usd),
            in_flight_estimate_micro_usd: usage
                .in_flight_estimate_micro_usd
                .saturating_add(summaries),
        })
    }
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
    /// The request's claim in the store, when it made one.
    claim: Option<OpenClaim>,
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
        if let Some(claim) = &mut self.claim {
            claim.mark_sent();
        }
    }

    /// Count the reply (`usage` is `Some`) or the failure, and what it cost: `None` when unknown.
    /// A failure costs zero only when the provider provably did no work
    /// ([`recode_core::LlmError::failure_cost_micro_usd`]). Returns the request's claim in the
    /// store, if it made one, to be ended with [`end_claim`] once the request is journaled.
    pub(crate) fn settle(
        mut self,
        usage: Option<&Usage>,
        cost_micro_usd: Option<u64>,
    ) -> Result<Option<OpenClaim>, BudgetError> {
        self.settled = true;
        let claim = self.claim.take();
        self.budget.settle(usage, cost_micro_usd, self.estimate)?;
        Ok(claim)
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

/// One admitted summary request, from admission until its cost is counted. Dropped unfinished, it
/// counts as costing nothing while it was never sent, and an unknown cost once it may have been.
#[must_use = "an admitted summary that is dropped counts as a failed request"]
pub(crate) struct SummaryPermit {
    budget: Arc<RunBudget>,
    worst_case: u64,
    claim: Option<OpenClaim>,
    sent: bool,
    finished: bool,
}

impl SummaryPermit {
    /// Call just before the request is handed to the provider.
    pub(crate) fn mark_sent(&mut self) {
        self.sent = true;
        if let Some(claim) = &mut self.claim {
            claim.mark_sent();
        }
    }

    /// Count what the summary cost, `None` when unknown, here and in its claim.
    pub(crate) async fn finish(mut self, cost_micro_usd: Option<u64>) -> Result<(), BudgetError> {
        self.finished = true;
        let claim = self.claim.take();
        self.budget.end_summary(self.worst_case, cost_micro_usd)?;
        end_claim(claim, false, cost_micro_usd).await
    }
}

impl Drop for SummaryPermit {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let cost_micro_usd = if self.sent { None } else { Some(0) };
        // Nothing to report to from a drop; a poisoned lock already makes every later step fail.
        let _ = self.budget.end_summary(self.worst_case, cost_micro_usd);
    }
}

/// The worst case [`RunBudget::reserve`] holds.
#[cfg(test)]
const TEST_WORST_CASE: u64 = 1;

#[cfg(test)]
mod claim_tests;
#[cfg(test)]
mod tests;
