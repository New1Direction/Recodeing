//! A request's worst case, claimed in the store against its take's spend ceiling, so every agent
//! and process that sends requests for the take counts them against the ceiling together.
//!
//! A claim is made before the request is sent and ended when it is counted elsewhere:
//!
//! - released ([`OpenClaim::release`]) once a request journaled as a model call has its outcome
//!   and cost in the take's totals;
//! - settled ([`OpenClaim::settle`]) for a request journaled nowhere else, such as a helper's or a
//!   summary: the claim keeps its cost, which counts toward the take's spend from then on.
//!
//! With no ceiling, a request journaled nowhere else still opens a claim, of nothing
//! ([`track`]), and settles it, so a resumed take counts what it cost.
//!
//! # Limits
//!
//! - A claim dropped without being ended, because a turn returned early or was cancelled, is
//!   released when the request was never sent and settled at an unknown cost once it may have
//!   been. That write goes to the store on a blocking thread after the drop, so for a moment the
//!   claim still counts.
//! - Every ending is written on a blocking thread that owns the claim, so a turn cancelled while
//!   it waits cannot stop or change the ending. When the write fails, the claim is ended the same
//!   way once more as it drops; if that fails too, the claim counts until the process ends and the
//!   next [`recode_store::Store::recover`] ends it.

use super::BudgetError;
use recode_core::TakeId;
use recode_store::{ClaimRefused, SpendClaim, SpendClaimId, Store};
use std::sync::Arc;

/// The take a request's spend counts against, in the store every process shares.
#[derive(Clone)]
pub(crate) struct SpendTarget {
    pub store: Arc<Store>,
    pub take: TakeId,
}

/// A granted claim, until it is released or settled. See the module documentation.
#[must_use = "a claim that is dropped counts as a failed request"]
pub(crate) struct OpenClaim {
    store: Arc<Store>,
    id: SpendClaimId,
    sent: bool,
    /// How the claim was meant to end, once ending it was tried: the drop tries it again.
    ending: Option<Ending>,
    ended: bool,
}

/// Claim `worst_case` on `target`'s take under `ceiling`. Refused, with nothing claimed, when
/// the request has no worst case, or the take's spend, its open claims and this one would pass
/// the ceiling, or its spend is unknown.
pub(crate) async fn claim(
    target: &SpendTarget,
    ceiling: u64,
    worst_case: Option<u64>,
    journaled: bool,
) -> Result<OpenClaim, BudgetError> {
    let worst_case = worst_case.ok_or(BudgetError::SpendUnpriced)?;
    let store = target.store.clone();
    let claim = SpendClaim {
        take: target.take.clone(),
        ceiling_micro_usd: ceiling,
        worst_case_micro_usd: worst_case,
        journaled,
    };
    // The guard is made on the blocking thread, so a claim granted after this future is dropped
    // is ended by the guard's own drop.
    let granted = tokio::task::spawn_blocking(move || {
        let granted = store.claim_spend(&claim).map_err(shared_meter)?;
        Ok::<_, BudgetError>(granted.map(|id| OpenClaim {
            store,
            id,
            sent: false,
            ending: None,
            ended: false,
        }))
    })
    .await
    .map_err(|_| worker_stopped())??;
    granted.map_err(|refused| match refused {
        ClaimRefused::Reached { .. } => BudgetError::SpendExhausted { limit: ceiling },
        ClaimRefused::Unknown => BudgetError::SpendUnknown,
    })
}

/// Open a claim of nothing on `target`'s take for a request journaled nowhere else and sent with
/// no ceiling: it holds no room, and settling it keeps what the request cost with the take, so a
/// resumed take counts it.
pub(crate) async fn track(target: &SpendTarget) -> Result<OpenClaim, BudgetError> {
    let store = target.store.clone();
    let take = target.take.clone();
    // Made on the blocking thread for the same reason as a claim under a ceiling.
    tokio::task::spawn_blocking(move || {
        let id = store.track_spend(&take).map_err(shared_meter)?;
        Ok(OpenClaim {
            store,
            id,
            sent: false,
            ending: None,
            ended: false,
        })
    })
    .await
    .map_err(|_| worker_stopped())?
}

impl OpenClaim {
    /// Call just before the request is handed to the provider. From here on a claim that is
    /// dropped settles at an unknown cost.
    pub(crate) fn mark_sent(&mut self) {
        self.sent = true;
    }

    /// The request is journaled as a model call with its outcome and cost: stop counting it here.
    pub(crate) async fn release(self) -> Result<(), BudgetError> {
        self.end(Ending::Release).await
    }

    /// The request is journaled nowhere else: keep `cost_micro_usd`, `None` when unknown.
    pub(crate) async fn settle(self, cost_micro_usd: Option<u64>) -> Result<(), BudgetError> {
        self.end(Ending::Settle(cost_micro_usd)).await
    }

    /// End the claim of a request journaled as a model call, on the blocking thread that wrote its
    /// outcome: released when `journaled` says the outcome and cost are in the take's totals, and
    /// otherwise settled at an unknown cost, as the call stays open in the journal.
    pub(crate) fn end_journaled(self, journaled: bool) -> Result<(), BudgetError> {
        self.end_now(if journaled {
            Ending::Release
        } else {
            Ending::Settle(None)
        })
    }

    async fn end(self, ending: Ending) -> Result<(), BudgetError> {
        tokio::task::spawn_blocking(move || self.end_now(ending))
            .await
            .map_err(|_| worker_stopped())?
    }

    /// Write `ending`. On failure the claim drops still open and the drop writes it again.
    fn end_now(mut self, ending: Ending) -> Result<(), BudgetError> {
        self.ending = Some(ending);
        ending.apply(&self.store, self.id)?;
        self.ended = true;
        Ok(())
    }
}

impl Drop for OpenClaim {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let ending = match self.ending {
            Some(ending) => ending,
            None if self.sent => Ending::Settle(None),
            None => Ending::Release,
        };
        let (store, id) = (self.store.clone(), self.id);
        // Nothing to report to from a drop; a claim left open counts until recovery ends it.
        let end = move || {
            let _ = ending.apply(&store, id);
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn_blocking(end);
            }
            Err(_) => end(),
        }
    }
}

#[derive(Clone, Copy)]
enum Ending {
    Release,
    Settle(Option<u64>),
}

impl Ending {
    fn apply(self, store: &Store, id: SpendClaimId) -> Result<(), BudgetError> {
        match self {
            Self::Release => store.release_claim(id),
            Self::Settle(cost) => store.settle_claim(id, cost),
        }
        .map_err(shared_meter)
    }
}

/// End `claim`, if there is one: release it when the request is `journaled` as a model call, and
/// otherwise settle it at `cost_micro_usd`. A journaled request's claim is better ended with
/// [`OpenClaim::end_journaled`] in the write that journals it.
pub(crate) async fn end_claim(
    claim: Option<OpenClaim>,
    journaled: bool,
    cost_micro_usd: Option<u64>,
) -> Result<(), BudgetError> {
    match claim {
        None => Ok(()),
        Some(claim) if journaled => claim.release().await,
        Some(claim) => claim.settle(cost_micro_usd).await,
    }
}

/// End the claim, if there is one, of a request journaled as a model call, on the blocking thread
/// that journaled its outcome: see [`OpenClaim::end_journaled`].
pub(crate) fn end_journaled_claim(
    claim: Option<OpenClaim>,
    journaled: bool,
) -> Result<(), BudgetError> {
    claim.map_or(Ok(()), |claim| claim.end_journaled(journaled))
}

fn shared_meter(error: recode_store::StoreError) -> BudgetError {
    BudgetError::SharedMeter(error.to_string())
}

fn worker_stopped() -> BudgetError {
    BudgetError::SharedMeter("the database worker stopped unexpectedly".into())
}
