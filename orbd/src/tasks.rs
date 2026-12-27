//! Durable task state machine with leases and fencing tokens.
//!
//! Every state-changing statement is guarded twice:
//!  * supervisor epoch: the transaction aborts unless the caller still owns
//!    the current supervisor lease epoch (zombie supervisors are fenced);
//!  * task fencing token: transitions for an in-flight task match on
//!    `fence_token`, so a stale token can never complete, fail, or pause
//!    a newer claim, and can never promote effects.
use crate::crash;
use crate::util::now_ms;
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

pub const LEASE_MS: i64 = 15_000;

#[derive(Debug)]
pub struct FencedError(pub String);
impl std::fmt::Display for FencedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "fenced: {}", self.0)
    }
}
impl std::error::Error for FencedError {}
impl recode_core::Coded for FencedError {
    fn code(&self) -> &'static str {
        "orbd_lease_lost"
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: i64,
    pub payload: String,
    pub timeout_ms: i64,
    pub state: String,
    pub fence_token: Option<i64>,
    pub lease_epoch: Option<i64>,
    pub deadline_at: Option<i64>,
    pub attempts: i64,
    pub worker_boot_id: Option<String>,
    pub result: Option<String>,
    pub paused_reason: Option<String>,
    pub artifacts: Option<String>,
    pub artifacts_promoted: i64,
}

pub const IN_FLIGHT: &[&str] = &["Claimed", "Dispatched", "Running"];

fn row_to_task(r: &rusqlite::Row) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get("id")?,
        payload: r.get("payload")?,
        timeout_ms: r.get("timeout_ms")?,
        state: r.get("state")?,
        fence_token: r.get("fence_token")?,
        lease_epoch: r.get("lease_epoch")?,
        deadline_at: r.get("deadline_at")?,
        attempts: r.get("attempts")?,
        worker_boot_id: r.get("worker_boot_id")?,
        result: r.get("result")?,
        paused_reason: r.get("paused_reason")?,
        artifacts: r.get("artifacts")?,
        artifacts_promoted: r.get("artifacts_promoted")?,
    })
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Task>> {
    Ok(conn
        .query_row("SELECT * FROM tasks WHERE id = ?1", [id], row_to_task)
        .optional()?)
}

pub fn list(conn: &Connection) -> Result<Vec<Task>> {
    let mut st = conn.prepare("SELECT * FROM tasks ORDER BY id")?;
    let rows = st
        .query_map([], row_to_task)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn in_flight(conn: &Connection) -> Result<Vec<Task>> {
    let mut st = conn.prepare(
        "SELECT * FROM tasks WHERE state IN ('Claimed','Dispatched','Running') ORDER BY id",
    )?;
    let rows = st
        .query_map([], row_to_task)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn unpromoted(conn: &Connection) -> Result<Vec<Task>> {
    let mut st = conn.prepare(
        "SELECT * FROM tasks WHERE state = 'Completed' AND artifacts_promoted = 0 ORDER BY id",
    )?;
    let rows = st
        .query_map([], row_to_task)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn event(
    tx: &Transaction,
    task: i64,
    token: Option<i64>,
    from: &str,
    to: &str,
    detail: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO task_events (task_id, at, fence_token, from_state, to_state, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![task, now_ms(), token, from, to, detail],
    )?;
    Ok(())
}

/// Abort unless `epoch` is still the current supervisor epoch.
pub fn check_epoch(tx: &Transaction, epoch: i64) -> Result<()> {
    let current: i64 =
        tx.query_row("SELECT epoch FROM supervisor_lease WHERE id = 1", [], |r| {
            r.get(0)
        })?;
    if current != epoch {
        return Err(
            FencedError(format!("supervisor epoch {epoch} superseded by {current}")).into(),
        );
    }
    Ok(())
}

pub fn submit(conn: &Connection, payload: &str, timeout_ms: i64) -> Result<i64> {
    serde_json::from_str::<serde_json::Value>(payload)?;
    let now = now_ms();
    conn.execute(
        "INSERT INTO tasks (payload, timeout_ms, state, created_at, updated_at)
         VALUES (?1, ?2, 'Pending', ?3, ?3)",
        params![payload, timeout_ms, now],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Idempotent submit: the same `client_key` always yields the same task, so a
/// caller that crashes between "submit" and "record the id" cannot duplicate work.
pub fn submit_keyed(
    conn: &Connection,
    client_key: &str,
    payload: &str,
    timeout_ms: i64,
) -> Result<i64> {
    serde_json::from_str::<serde_json::Value>(payload)?;
    let now = now_ms();
    conn.execute(
        "INSERT INTO tasks (payload, timeout_ms, state, client_key, created_at, updated_at)
         VALUES (?1, ?2, 'Pending', ?3, ?4, ?4) ON CONFLICT (client_key) WHERE client_key IS NOT NULL DO NOTHING",
        params![payload, timeout_ms, client_key, now],
    )?;
    Ok(conn.query_row(
        "SELECT id FROM tasks WHERE client_key = ?1",
        [client_key],
        |r| r.get(0),
    )?)
}

#[derive(Clone, Debug)]
pub struct Claim {
    pub task_id: i64,
    pub token: i64,
    pub deadline_at: i64,
    pub payload: String,
}

/// Claims the oldest Pending task with a fresh, strictly increasing fencing token.
/// The wall-clock deadline is fixed at claim time and travels with the job.
pub fn claim_next(conn: &mut Connection, epoch: i64) -> Result<Option<Claim>> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    check_epoch(&tx, epoch)?;
    let next: Option<(i64, String, i64)> = tx
        .query_row(
            "SELECT id, payload, timeout_ms FROM tasks WHERE state = 'Pending' ORDER BY id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((id, payload, timeout_ms)) = next else {
        return Ok(None);
    };
    let token: i64 = tx.query_row(
        "UPDATE fence_counter SET value = value + 1 WHERE id = 1 RETURNING value",
        [],
        |r| r.get(0),
    )?;
    let now = now_ms();
    let deadline = now + timeout_ms;
    let n = tx.execute(
        "UPDATE tasks SET state = 'Claimed', fence_token = ?1, lease_epoch = ?2,
           lease_expires_at = ?3, deadline_at = ?4, attempts = attempts + 1,
           worker_boot_id = NULL, updated_at = ?5
         WHERE id = ?6 AND state = 'Pending'",
        params![token, epoch, now + LEASE_MS, deadline, now, id],
    )?;
    if n != 1 {
        bail!("claim race on task {id}");
    }
    event(
        &tx,
        id,
        Some(token),
        "Pending",
        "Claimed",
        &format!("epoch={epoch} deadline_at={deadline}"),
    )?;
    crash::point("claim.before_commit");
    tx.commit()?;
    crash::point("claim.after_commit");
    Ok(Some(Claim {
        task_id: id,
        token,
        deadline_at: deadline,
        payload,
    }))
}

/// Fenced transition. Returns false (and changes nothing) if `token` is not the
/// task's current token or the task is not in one of `from`.
fn transition(
    conn: &mut Connection,
    epoch: i64,
    id: i64,
    token: i64,
    from: &[&str],
    to: &str,
    set_extra: &str,
    extra: &[&dyn rusqlite::ToSql],
    detail: &str,
    crash_before: Option<&str>,
) -> Result<bool> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    check_epoch(&tx, epoch)?;
    let cur: Option<(String, Option<i64>)> = tx
        .query_row(
            "SELECT state, fence_token FROM tasks WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((state, cur_token)) = cur else {
        bail!("no task {id}")
    };
    if cur_token != Some(token) || !from.contains(&state.as_str()) {
        return Ok(false);
    }
    let from_list = from
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "UPDATE tasks SET state = ?1, updated_at = ?2, lease_expires_at = ?3 {set_extra}
         WHERE id = ?4 AND fence_token = ?5 AND state IN ({from_list})"
    );
    let mut p: Vec<&dyn rusqlite::ToSql> = Vec::new();
    let now = now_ms();
    let lease = now + LEASE_MS;
    p.push(&to);
    p.push(&now);
    p.push(&lease);
    p.push(&id);
    p.push(&token);
    p.extend_from_slice(extra);
    let n = tx.execute(&sql, p.as_slice())?;
    if n != 1 {
        return Ok(false);
    }
    event(&tx, id, Some(token), &state, to, detail)?;
    if let Some(cp) = crash_before {
        crash::point(cp);
    }
    tx.commit()?;
    Ok(true)
}

pub fn mark_dispatched(conn: &mut Connection, epoch: i64, id: i64, token: i64) -> Result<bool> {
    let r = transition(
        conn,
        epoch,
        id,
        token,
        &["Claimed"],
        "Dispatched",
        "",
        &[],
        "job written to inbox",
        None,
    )?;
    crash::point("dispatch.after_commit");
    Ok(r)
}

pub fn mark_running(
    conn: &mut Connection,
    epoch: i64,
    id: i64,
    token: i64,
    boot: &str,
) -> Result<bool> {
    transition(
        conn,
        epoch,
        id,
        token,
        &["Claimed", "Dispatched"],
        "Running",
        ", worker_boot_id = ?6",
        &[&boot],
        &format!("worker boot {boot} claimed job"),
        None,
    )
}

/// Terminal outcome. `Completed` records artifact digests; promotion happens
/// after commit and is idempotent (see `artifacts::promote`).
pub fn finish(
    conn: &mut Connection,
    epoch: i64,
    id: i64,
    token: i64,
    to: &str,
    result: &str,
    artifacts: &str,
) -> Result<bool> {
    assert!(matches!(to, "Completed" | "Failed" | "TimedOut"));
    crash::point("complete.before_commit");
    let r = transition(
        conn,
        epoch,
        id,
        token,
        IN_FLIGHT,
        to,
        ", result = ?6, artifacts = ?7",
        &[&result, &artifacts],
        "receipt committed",
        None,
    )?;
    if r {
        crash::point("complete.after_commit");
    }
    Ok(r)
}

/// Ambiguous: effects may or may not have happened. Never auto-replayed.
pub fn pause(conn: &mut Connection, epoch: i64, id: i64, token: i64, reason: &str) -> Result<bool> {
    transition(
        conn,
        epoch,
        id,
        token,
        IN_FLIGHT,
        "Paused",
        ", paused_reason = ?6",
        &[&reason],
        reason,
        None,
    )
}

/// Provably-not-started jobs only (inbox file revoked before any worker took it).
/// The old token is retired: the next claim draws a strictly larger one.
pub fn requeue_unstarted(
    conn: &mut Connection,
    epoch: i64,
    id: i64,
    token: i64,
    why: &str,
) -> Result<bool> {
    transition(
        conn,
        epoch,
        id,
        token,
        &["Claimed", "Dispatched"],
        "Pending",
        ", fence_token = NULL, deadline_at = NULL, worker_boot_id = NULL",
        &[],
        why,
        None,
    )
}

pub fn mark_promoted(conn: &mut Connection, id: i64, token: i64) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET artifacts_promoted = 1, updated_at = ?1
         WHERE id = ?2 AND fence_token = ?3 AND state = 'Completed'",
        params![now_ms(), id, token],
    )?;
    Ok(())
}

/// Operator decision on a Paused task: explicit, never automatic.
pub fn operator_requeue(conn: &mut Connection, id: i64) -> Result<bool> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let n = tx.execute(
        "UPDATE tasks SET state = 'Pending', fence_token = NULL, deadline_at = NULL,
           worker_boot_id = NULL, paused_reason = NULL, updated_at = ?1
         WHERE id = ?2 AND state = 'Paused'",
        params![now_ms(), id],
    )?;
    if n == 1 {
        event(&tx, id, None, "Paused", "Pending", "operator requeue")?;
    }
    tx.commit()?;
    Ok(n == 1)
}

pub fn operator_abandon(conn: &mut Connection, id: i64) -> Result<bool> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let n = tx.execute(
        "UPDATE tasks SET state = 'Abandoned', updated_at = ?1 WHERE id = ?2 AND state IN ('Paused','Pending')",
        params![now_ms(), id],
    )?;
    if n == 1 {
        event(&tx, id, None, "Paused", "Abandoned", "operator abandon")?;
    }
    tx.commit()?;
    Ok(n == 1)
}

pub fn events(conn: &Connection, id: i64) -> Result<Vec<(String, String, Option<i64>, String)>> {
    let mut st = conn.prepare(
        "SELECT coalesce(from_state,''), coalesce(to_state,''), fence_token, coalesce(detail,'')
         FROM task_events WHERE task_id = ?1 ORDER BY id",
    )?;
    let rows = st
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Recovery decisions (pure): what to do with an in-flight task given what the
// spool and worker say. Shared by startup reconciliation and the steady-state loop.

#[derive(Clone, Debug, PartialEq)]
pub enum SpoolView {
    /// Job file still in inbox: no worker has taken it.
    InInbox,
    /// A worker atomically took the job; `boot_id` is that worker's boot.
    Claimed { boot_id: String },
    /// A receipt for this exact token is waiting in the outbox.
    Receipt,
    /// No trace of this token anywhere in the spool.
    Nothing,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// Revoke the inbox file (atomic rename); if that wins, the job never ran.
    RevokeInbox,
    /// Never written anywhere: safe to requeue.
    RequeueNeverDispatched,
    /// The live worker is executing it: (re)attach.
    Attach,
    /// Leave it; the live worker has not picked it up yet.
    Wait,
    ProcessReceipt,
    Pause(String),
}

pub const DEADLINE_GRACE_MS: i64 = 5_000;

pub fn decide(
    state: &str,
    spool: &SpoolView,
    worker_boot: Option<&str>,
    deadline_at: Option<i64>,
    now: i64,
) -> Decision {
    let past_deadline = deadline_at.is_some_and(|d| now > d + DEADLINE_GRACE_MS);
    match spool {
        SpoolView::Receipt => Decision::ProcessReceipt,
        SpoolView::InInbox => {
            // An interrupted dispatch, or a job that can no longer start in time.
            if state == "Claimed" || past_deadline {
                Decision::RevokeInbox
            } else {
                Decision::Wait
            }
        }
        SpoolView::Claimed { boot_id } => match worker_boot {
            Some(live) if live == boot_id => {
                if past_deadline {
                    Decision::Pause(format!(
                        "deadline passed by >{DEADLINE_GRACE_MS}ms with no receipt"
                    ))
                } else {
                    Decision::Attach
                }
            }
            Some(live) => Decision::Pause(format!(
                "worker boot {boot_id} took the job but worker is now boot {live}; outcome unknown"
            )),
            None => Decision::Wait, // worker down: decide once it is back (boot will differ)
        },
        SpoolView::Nothing => {
            if state == "Claimed" {
                Decision::RequeueNeverDispatched
            } else {
                Decision::Pause(format!(
                    "{state} task has no inbox, claim, or receipt record"
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        c
    }

    fn take_epoch(c: &Connection) -> i64 {
        c.query_row(
            "UPDATE supervisor_lease SET epoch = epoch + 1 WHERE id = 1 RETURNING epoch",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn fencing_tokens_strictly_increase_across_requeue() {
        let mut c = conn();
        let e = take_epoch(&c);
        let id = submit(&c, "{}", 1000).unwrap();
        let a = claim_next(&mut c, e).unwrap().unwrap();
        assert!(requeue_unstarted(&mut c, e, id, a.token, "test").unwrap());
        let b = claim_next(&mut c, e).unwrap().unwrap();
        assert_eq!(a.task_id, b.task_id);
        assert!(b.token > a.token, "{} !> {}", b.token, a.token);
    }

    #[test]
    fn stale_token_cannot_complete_or_pause_newer_claim() {
        let mut c = conn();
        let e = take_epoch(&c);
        let id = submit(&c, "{}", 1000).unwrap();
        let old = claim_next(&mut c, e).unwrap().unwrap();
        requeue_unstarted(&mut c, e, id, old.token, "test").unwrap();
        let new = claim_next(&mut c, e).unwrap().unwrap();
        mark_dispatched(&mut c, e, id, new.token).unwrap();
        assert!(!finish(&mut c, e, id, old.token, "Completed", "{}", "[]").unwrap());
        assert!(!pause(&mut c, e, id, old.token, "stale").unwrap());
        assert!(!requeue_unstarted(&mut c, e, id, old.token, "stale").unwrap());
        let t = get(&c, id).unwrap().unwrap();
        assert_eq!(
            (t.state.as_str(), t.fence_token),
            ("Dispatched", Some(new.token))
        );
        assert!(finish(&mut c, e, id, new.token, "Completed", "{}", "[]").unwrap());
        // A completed task cannot be re-finished even with its own token.
        assert!(!finish(&mut c, e, id, new.token, "Failed", "{}", "[]").unwrap());
    }

    #[test]
    fn superseded_supervisor_epoch_is_fenced() {
        let mut c = conn();
        let old = take_epoch(&c);
        let id = submit(&c, "{}", 1000).unwrap();
        let cl = claim_next(&mut c, old).unwrap().unwrap();
        let _new = take_epoch(&c);
        let err = mark_dispatched(&mut c, old, id, cl.token).unwrap_err();
        assert!(err.downcast_ref::<FencedError>().is_some());
        assert!(claim_next(&mut c, old).is_err());
        assert_eq!(get(&c, id).unwrap().unwrap().state, "Claimed");
    }

    #[test]
    fn paused_tasks_are_never_claimed_again_without_operator() {
        let mut c = conn();
        let e = take_epoch(&c);
        let id = submit(&c, "{}", 1000).unwrap();
        let cl = claim_next(&mut c, e).unwrap().unwrap();
        mark_dispatched(&mut c, e, id, cl.token).unwrap();
        assert!(pause(&mut c, e, id, cl.token, "ambiguous").unwrap());
        assert!(claim_next(&mut c, e).unwrap().is_none());
        assert!(operator_requeue(&mut c, id).unwrap());
        let again = claim_next(&mut c, e).unwrap().unwrap();
        assert!(again.token > cl.token);
    }

    #[test]
    fn deadline_is_fixed_at_claim_time() {
        let mut c = conn();
        let e = take_epoch(&c);
        submit(&c, "{}", 2500).unwrap();
        let before = now_ms();
        let cl = claim_next(&mut c, e).unwrap().unwrap();
        assert!(cl.deadline_at >= before + 2500 && cl.deadline_at <= now_ms() + 2500);
    }

    #[test]
    fn recovery_decision_table() {
        let now = 1_000_000;
        let live = Some("B");
        let fut = Some(now + 10_000);
        let past = Some(now - DEADLINE_GRACE_MS - 1);
        use Decision::*;
        use SpoolView::*;
        let claimed = |b: &str| SpoolView::Claimed { boot_id: b.into() };
        assert_eq!(decide("Claimed", &InInbox, live, fut, now), RevokeInbox);
        assert_eq!(
            decide("Claimed", &Nothing, live, fut, now),
            RequeueNeverDispatched
        );
        assert_eq!(decide("Dispatched", &InInbox, live, fut, now), Wait);
        assert_eq!(decide("Dispatched", &InInbox, live, past, now), RevokeInbox);
        assert_eq!(decide("Running", &claimed("B"), live, fut, now), Attach);
        assert!(matches!(
            decide("Running", &claimed("A"), live, fut, now),
            Pause(_)
        ));
        assert!(matches!(
            decide("Running", &claimed("B"), live, past, now),
            Pause(_)
        ));
        assert_eq!(decide("Running", &claimed("A"), None, fut, now), Wait);
        assert!(matches!(
            decide("Dispatched", &Nothing, live, fut, now),
            Pause(_)
        ));
        assert_eq!(decide("Running", &Receipt, None, past, now), ProcessReceipt);
    }
}
