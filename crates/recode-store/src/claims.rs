//! Spend claims: the most each request in flight may cost, counted against a take's spend
//! ceiling by every process that sends requests for the take.
//!
//! A request claims its worst-case cost before it is sent ([`Store::claim_spend`]). The claim is
//! granted only when the take's known spend, every open claim and this one stay within the
//! ceiling. The check and the claim are one `BEGIN IMMEDIATE` transaction, so two processes cannot
//! both take the last of the room. When the request ends, its claim stops counting:
//!
//! - [`Store::release_claim`] for a request that was never sent, or one journaled as a model
//!   call, once its outcome and cost are in the take's totals;
//! - [`Store::settle_claim`] for a request journaled nowhere else, such as a helper's: the claim
//!   keeps what the request cost, and that cost counts toward the take's spend from then on.
//!
//! A request journaled nowhere else that is sent with no ceiling opens a claim of nothing
//! ([`Store::track_spend`]) and settles it the same way, so the take keeps what it cost.
//!
//! # Limits
//!
//! - The take's known spend is its own totals, its overdubs' totals and its settled claims. A
//!   cost that is unknown in any of them makes the spend unknown, and every claim is refused.
//! - A claim counts against the take it names. A request for an overdub names the take above it.
//! - A process that dies leaves its claims open until [`Store::recover`] runs: it releases the
//!   journaled ones, whose calls it counts as lost, and settles the rest at an unknown cost.
//! - A take's export carries its settled claims' costs and times, not their worst cases or when
//!   they were opened; an imported claim was opened when it was settled.

use crate::error::StoreError;
use crate::flush::Flush;
use crate::store::{Result, Store};
use crate::takes::require_take_exists;
use recode_core::TakeId;
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// What a request claims: the take whose ceiling it counts against, that ceiling, and the most
/// the request may cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendClaim {
    /// The take whose ceiling the request counts against.
    pub take: TakeId,
    /// The ceiling, in micro-dollars.
    pub ceiling_micro_usd: u64,
    /// The most the request may cost, in micro-dollars.
    pub worst_case_micro_usd: u64,
    /// Whether the request is journaled as a model call, so its cost reaches the take's totals.
    pub journaled: bool,
}

/// One granted claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpendClaimId(i64);

/// Why a claim was refused. Nothing was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimRefused {
    /// The known spend, the open claims and this claim would pass the ceiling.
    Reached {
        /// The ceiling, in micro-dollars.
        ceiling_micro_usd: u64,
        /// The take's known spend.
        spent_micro_usd: u64,
        /// The worst cases claimed by requests already in flight.
        claimed_micro_usd: u64,
    },
    /// Some of the take's spend is unknown, so the ceiling cannot be checked.
    Unknown,
}

/// What a take's requests journaled nowhere else cost, kept in its settled claims.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SettledSpend {
    /// The sum of the costs that are known, in micro-dollars.
    pub known_cost_micro_usd: u64,
    /// How many settled at an unknown cost.
    pub unknown_costs: u64,
}

/// One request journaled nowhere else, as a take export carries it: what it cost and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettledClaim {
    /// What the request cost, in micro-dollars. `None`, absent in JSON, when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micro_usd: Option<u64>,
    /// When the claim was settled, in milliseconds since the Unix epoch.
    pub settled_ms: u64,
}

/// What counts against a take's ceiling right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CeilingSpend {
    /// The known spend: the take's totals, its overdubs' totals and its settled claims. `None`
    /// when any of it is unknown.
    pub spent_micro_usd: Option<u64>,
    /// The worst cases claimed by requests in flight.
    pub claimed_micro_usd: u64,
}

impl Store {
    /// Claim `claim`'s worst case against its take's ceiling, or say why it does not fit. Fails
    /// with [`StoreError::NoSuchTake`] when the take does not exist.
    ///
    /// The claim is on disk when this returns, except a `journaled` one, which reaches it with the
    /// request's own row ([`Store::model_call_sent`]), before the request leaves.
    pub fn claim_spend(
        &self,
        claim: &SpendClaim,
    ) -> Result<std::result::Result<SpendClaimId, ClaimRefused>> {
        let now = self.now_ms();
        let flush = flush_for(claim.journaled);
        self.write_flushed(
            |_| Ok(flush),
            |tx| {
                require_take_exists(tx, &claim.take)?;
                let spend = ceiling_spend_in(tx, &claim.take)?;
                let Some(spent) = spend.spent_micro_usd else {
                    return Ok(Err(ClaimRefused::Unknown));
                };
                let used = spent.checked_add(spend.claimed_micro_usd);
                let fits = used.is_some_and(|used| {
                    used < claim.ceiling_micro_usd
                        && used
                            .checked_add(claim.worst_case_micro_usd)
                            .is_some_and(|total| total <= claim.ceiling_micro_usd)
                });
                if !fits {
                    return Ok(Err(ClaimRefused::Reached {
                        ceiling_micro_usd: claim.ceiling_micro_usd,
                        spent_micro_usd: spent,
                        claimed_micro_usd: spend.claimed_micro_usd,
                    }));
                }
                let id: i64 = tx.query_row(
                    "INSERT INTO spend_claims (take_id, owner, journaled, worst_case_micro_usd, \
                   state, opened_ms) \
                 VALUES (?1, ?2, ?3, ?4, 'open', ?5) RETURNING id",
                    params![
                        claim.take.as_str(),
                        self.owner(),
                        claim.journaled,
                        claim.worst_case_micro_usd,
                        now
                    ],
                    |row| row.get(0),
                )?;
                Ok(Ok(SpendClaimId(id)))
            },
        )
    }

    /// End an open claim that counts nothing more: its request was never sent, or it was
    /// journaled and its cost is in the take's totals now.
    ///
    /// The release of a journaled claim does not wait for the disk: should a power cut undo it,
    /// recovery releases the claim again.
    pub fn release_claim(&self, id: SpendClaimId) -> Result<()> {
        self.write_flushed(
            |conn| Ok(flush_for(is_journaled(conn, id)?)),
            |tx| {
                require_open(tx, id)?;
                tx.execute("DELETE FROM spend_claims WHERE id = ?1", [id.0])?;
                Ok(())
            },
        )
    }

    /// End an open claim whose request is journaled nowhere else, keeping what it cost (`None`
    /// when unknown, which makes the take's spend unknown from then on).
    pub fn settle_claim(&self, id: SpendClaimId, cost_micro_usd: Option<u64>) -> Result<()> {
        let now = self.now_ms();
        self.write(|tx| {
            require_open(tx, id)?;
            tx.execute(
                "UPDATE spend_claims SET state = 'settled', settled_ms = ?2, cost_micro_usd = ?3 \
                 WHERE id = ?1",
                params![id.0, now, cost_micro_usd],
            )?;
            Ok(())
        })
    }

    /// Open a claim of nothing for a request to `take` that is journaled nowhere else and sent
    /// with no ceiling: it holds no room, and once settled it keeps what the request cost with
    /// the take, as a claim under a ceiling does. Fails with [`StoreError::NoSuchTake`] when the
    /// take does not exist.
    pub fn track_spend(&self, take: &TakeId) -> Result<SpendClaimId> {
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, take)?;
            let id: i64 = tx.query_row(
                "INSERT INTO spend_claims (take_id, owner, journaled, worst_case_micro_usd, \
                   state, opened_ms) \
                 VALUES (?1, ?2, 0, 0, 'open', ?3) RETURNING id",
                params![take.as_str(), self.owner(), now],
                |row| row.get(0),
            )?;
            Ok(SpendClaimId(id))
        })
    }

    /// What `take`'s requests journaled nowhere else cost: its settled claims.
    pub fn settled_spend(&self, take: &TakeId) -> Result<SettledSpend> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            settled_spend_in(conn, take)
        })
    }

    /// What counts against `take`'s ceiling right now.
    pub fn ceiling_spend(&self, take: &TakeId) -> Result<CeilingSpend> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            ceiling_spend_in(conn, take)
        })
    }
}

/// When the row of a claim has to be on disk. Recovery releases an open claim of a journaled
/// request and settles any other at an unknown cost, so only the others can be missed.
fn flush_for(journaled: bool) -> Flush {
    if journaled {
        Flush::WithNext
    } else {
        Flush::Now
    }
}

/// Whether a claim's request is journaled as a model call. `false` for a claim that is not there.
fn is_journaled(conn: &Connection, id: SpendClaimId) -> Result<bool> {
    Ok(rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT journaled FROM spend_claims WHERE id = ?1",
        [id.0],
        |row| row.get(0),
    ))?
    .unwrap_or(false))
}

fn require_open(tx: &Transaction<'_>, id: SpendClaimId) -> Result<()> {
    let state: Option<String> = rusqlite::OptionalExtension::optional(tx.query_row(
        "SELECT state FROM spend_claims WHERE id = ?1",
        [id.0],
        |row| row.get(0),
    ))?;
    match state.as_deref() {
        Some("open") => Ok(()),
        Some(state) => Err(StoreError::ClaimNotOpen {
            claim: id.0.to_string(),
            state: state.to_string(),
        }),
        None => Err(StoreError::ClaimNotOpen {
            claim: id.0.to_string(),
            state: "released".to_string(),
        }),
    }
}

/// The take's known spend and its open claims, read in the caller's transaction.
///
/// A take that a person made by going back in another one goes on with the same work, so what the
/// other one spent counts as well: going back does not give the money back.
fn ceiling_spend_in(conn: &Connection, take: &TakeId) -> Result<CeilingSpend> {
    let mut total = CeilingSpend {
        spent_micro_usd: Some(0),
        claimed_micro_usd: 0,
    };
    for id in line_of(conn, take)? {
        let own = own_spend_in(conn, &id)?;
        let both = total.spent_micro_usd.zip(own.spent_micro_usd);
        total.spent_micro_usd = both.and_then(|(sum, own)| sum.checked_add(own));
        total.claimed_micro_usd = total
            .claimed_micro_usd
            .saturating_add(own.claimed_micro_usd);
    }
    Ok(total)
}

/// The take, and the takes it came from by going back. An imported one may name a parent that is
/// not in this database; the line ends there.
fn line_of(conn: &Connection, take: &TakeId) -> Result<Vec<TakeId>> {
    // UNION and not UNION ALL, so that takes which name each other do not go round for ever.
    let mut statement = conn.prepare(
        "WITH RECURSIVE line (id) AS (\
           SELECT ?1 \
           UNION \
           SELECT parent.id FROM line \
           JOIN takes child ON child.id = line.id AND child.kind = 'alt' \
           JOIN takes parent ON parent.id = child.parent_id) \
         SELECT id FROM line",
    )?;
    let ids = statement
        .query_map([take.as_str()], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ids.iter()
        .map(|id| crate::takes::parse_take_id(id))
        .collect()
}

/// What one take spent itself, with its overdubs.
fn own_spend_in(conn: &Connection, take: &TakeId) -> Result<CeilingSpend> {
    let costs: [(Option<u64>, u64); 3] = [
        conn.query_row(
            "SELECT known_cost_micro_usd, unpriced_calls FROM takes WHERE id = ?1",
            [take.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?,
        conn.query_row(
            "SELECT SUM(known_cost_micro_usd), COALESCE(SUM(unpriced_calls), 0) \
             FROM takes WHERE parent_id = ?1 AND kind = 'overdub'",
            [take.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?,
        {
            let settled = settled_spend_in(conn, take)?;
            (Some(settled.known_cost_micro_usd), settled.unknown_costs)
        },
    ];
    let spent = costs.into_iter().try_fold(0u64, |total, (cost, unknown)| {
        if unknown > 0 {
            return None;
        }
        total.checked_add(cost.unwrap_or(0))
    });
    let claimed: Option<u64> = conn.query_row(
        "SELECT SUM(worst_case_micro_usd) FROM spend_claims WHERE take_id = ?1 AND state = 'open'",
        [take.as_str()],
        |row| row.get(0),
    )?;
    Ok(CeilingSpend {
        spent_micro_usd: spent,
        claimed_micro_usd: claimed.unwrap_or(0),
    })
}

/// The take's settled claims, read in the caller's transaction.
fn settled_spend_in(conn: &Connection, take: &TakeId) -> Result<SettledSpend> {
    let (known, unknown): (Option<u64>, u64) = conn.query_row(
        "SELECT SUM(cost_micro_usd), COUNT(*) - COUNT(cost_micro_usd) \
         FROM spend_claims WHERE take_id = ?1 AND state = 'settled'",
        [take.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(SettledSpend {
        known_cost_micro_usd: known.unwrap_or(0),
        unknown_costs: unknown,
    })
}

/// The take's settled claims, oldest first, for its export.
pub(crate) fn load_settled_claims(conn: &Connection, take: &str) -> Result<Vec<SettledClaim>> {
    let mut statement = conn.prepare(
        "SELECT cost_micro_usd, settled_ms FROM spend_claims \
         WHERE take_id = ?1 AND state = 'settled' ORDER BY id",
    )?;
    let rows = statement.query_map([take], |row| {
        Ok(SettledClaim {
            cost_micro_usd: row.get(0)?,
            settled_ms: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Write an imported take's settled claims, in order, as claims of `owner` opened and settled at
/// the time each names.
pub(crate) fn insert_settled_claims(
    tx: &Transaction<'_>,
    take: &str,
    owner: &str,
    claims: &[SettledClaim],
) -> Result<()> {
    for claim in claims {
        tx.execute(
            "INSERT INTO spend_claims (take_id, owner, journaled, worst_case_micro_usd, state, \
               cost_micro_usd, opened_ms, settled_ms) \
             VALUES (?1, ?2, 0, COALESCE(?3, 0), 'settled', ?3, ?4, ?4)",
            params![take, owner, claim.cost_micro_usd, claim.settled_ms],
        )?;
    }
    Ok(())
}

/// Who has a claim that is still open. Most dead owners have none.
pub(crate) fn owners_with_open_claims(tx: &Transaction<'_>) -> Result<HashSet<String>> {
    let mut statement =
        tx.prepare("SELECT DISTINCT owner FROM spend_claims WHERE state = 'open'")?;
    let owners = statement.query_map([], |row| row.get(0))?;
    Ok(owners.collect::<rusqlite::Result<_>>()?)
}

/// End every open claim of a process that is gone: release the journaled ones, whose calls
/// recovery counts as lost, and settle the rest at an unknown cost. Returns how many were settled
/// at an unknown cost.
pub(crate) fn recover_claims(tx: &Transaction<'_>, owner: &str, now_ms: u64) -> Result<u64> {
    let mut release = tx.prepare_cached(
        "DELETE FROM spend_claims WHERE owner = ?1 AND state = 'open' AND journaled = 1",
    )?;
    release.execute([owner])?;
    let mut settle = tx.prepare_cached(
        "UPDATE spend_claims SET state = 'settled', settled_ms = ?2, cost_micro_usd = NULL \
         WHERE owner = ?1 AND state = 'open'",
    )?;
    let settled = settle.execute(params![owner, now_ms])?;
    Ok(u64::try_from(settled).unwrap_or(u64::MAX))
}
