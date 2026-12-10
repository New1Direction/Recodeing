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
//! # Limits
//!
//! - A claim dropped without being ended, because a turn returned early or was cancelled, is
//!   released when the request was never sent and settled at an unknown cost once it may have
//!   been. That write goes to the store on a blocking thread after the drop, so for a moment the
//!   claim still counts; if it fails, the claim counts until the process ends and the next
//!   [`recode_store::Store::recover`] ends it.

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

    async fn end(mut self, ending: Ending) -> Result<(), BudgetError> {
        self.ended = true;
        let (store, id) = (self.store.clone(), self.id);
        tokio::task::spawn_blocking(move || ending.apply(&store, id))
            .await
            .map_err(|_| worker_stopped())?
    }
}

impl Drop for OpenClaim {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let ending = if self.sent {
            Ending::Settle(None)
        } else {
            Ending::Release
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
/// otherwise settle it at `cost_micro_usd`.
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

fn shared_meter(error: recode_store::StoreError) -> BudgetError {
    BudgetError::SharedMeter(error.to_string())
}

fn worker_stopped() -> BudgetError {
    BudgetError::SharedMeter("the database worker stopped unexpectedly".into())
}
