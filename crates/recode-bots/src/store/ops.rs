//! Durable outside operations (`bot_operations`) and the controller lease.
//!
//! An operation with an effect outside this machine (pushing a branch, opening a pull request) is
//! recorded as `requested` before it is attempted. After a crash, a `requested` or `uncertain`
//! operation is reconciled by asking the outside system what happened before trying again.

use super::{clean_json, from_json, to_json};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

/// One outside operation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Operation {
    pub id: String,
    pub bot_id: String,
    pub task_id: String,
    pub kind: String,
    /// `requested`, `succeeded`, `failed` or `uncertain`.
    pub state: String,
    pub request: serde_json::Value,
    pub result: serde_json::Value,
    pub attempts: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// The stable id of the operation `kind` for `task_id`. The same task never gets two.
pub fn operation_id(task_id: &str, kind: &str) -> String {
    format!("op_{kind}_{task_id}")
}

/// Record (or find) the operation. Returns the stored row.
pub fn begin(
    conn: &Connection,
    bot_id: &str,
    task_id: &str,
    kind: &str,
    request: &serde_json::Value,
) -> Result<Operation> {
    let id = operation_id(task_id, kind);
    let now = now_ms();
    conn.execute(
        "INSERT OR IGNORE INTO bot_operations \
         (id, bot_id, task_id, kind, state, request_json, result_json, attempts, created_at_ms, updated_at_ms) \
         VALUES (?1, ?2, ?3, ?4, 'requested', ?5, '{}', 0, ?6, ?6)",
        params![id, bot_id, task_id, kind, to_json(&clean_json(request))?, now],
    )?;
    get(conn, &id)?.ok_or_else(|| BotsError::not_found("operation", id))
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Operation>> {
    let raw = conn
        .query_row(
            "SELECT id, bot_id, task_id, kind, state, request_json, result_json, attempts, \
             created_at_ms, updated_at_ms FROM bot_operations WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    Operation {
                        id: row.get(0)?,
                        bot_id: row.get(1)?,
                        task_id: row.get(2)?,
                        kind: row.get(3)?,
                        state: row.get(4)?,
                        request: serde_json::Value::Null,
                        result: serde_json::Value::Null,
                        attempts: row.get(7)?,
                        created_at_ms: row.get(8)?,
                        updated_at_ms: row.get(9)?,
                    },
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .optional()?;
    raw.map(|(op, request, result)| {
        Ok(Operation {
            request: from_json(&request)?,
            result: from_json(&result)?,
            ..op
        })
    })
    .transpose()
}

/// Count an attempt before contacting the outside system.
pub fn attempt(conn: &Connection, id: &str) -> Result<u32> {
    conn.execute(
        "UPDATE bot_operations SET attempts = attempts + 1, updated_at_ms = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    Ok(conn.query_row(
        "SELECT attempts FROM bot_operations WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?)
}

/// Record what happened.
pub fn settle(conn: &Connection, id: &str, state: &str, result: &serde_json::Value) -> Result<()> {
    if !matches!(state, "succeeded" | "failed" | "uncertain" | "requested") {
        return Err(BotsError::invalid(format!("operation state `{state}`")));
    }
    conn.execute(
        "UPDATE bot_operations SET state = ?2, result_json = ?3, updated_at_ms = ?4 WHERE id = ?1",
        params![id, state, to_json(&clean_json(result))?, now_ms()],
    )?;
    Ok(())
}

/// Start counting attempts again (after you approve a retry).
pub fn reset(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE bot_operations SET attempts = 0, state = 'requested', updated_at_ms = ?2 \
         WHERE id = ?1 AND state != 'succeeded'",
        params![id, now_ms()],
    )?;
    Ok(())
}

/// Every operation of a task.
pub fn list_for_task(conn: &Connection, task_id: &str) -> Result<Vec<Operation>> {
    let ids: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT id FROM bot_operations WHERE task_id = ?1 ORDER BY created_at_ms")?;
        let rows = stmt.query_map([task_id], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    ids.iter()
        .filter_map(|id| get(conn, id).transpose())
        .collect()
}

/// How long a controller lease lasts without renewal.
pub const LEASE_MS: i64 = 15_000;

/// Take or renew the controller lease for `owner`. Returns the epoch. A different owner holding
/// an unexpired lease is refused; an expired lease is taken over with a new epoch, so anything
/// the old owner writes with its old epoch can be told apart.
pub fn acquire_lease(conn: &mut Connection, owner: &str, now: i64) -> Result<i64> {
    crate::db::immediate(conn, |tx| {
        let current: Option<(String, i64, i64)> = tx
            .query_row(
                "SELECT owner, epoch, expires_at_ms FROM controller_lease WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let epoch = match current {
            None => 1,
            Some((holder, epoch, _)) if holder == owner => epoch,
            Some((_, epoch, expires)) if expires < now => epoch + 1,
            Some((_, epoch, _)) => return Err(BotsError::LeaseHeld { epoch }),
        };
        tx.execute(
            "INSERT INTO controller_lease (id, owner, epoch, expires_at_ms) VALUES (1, ?1, ?2, ?3) \
             ON CONFLICT(id) DO UPDATE SET owner = ?1, epoch = ?2, expires_at_ms = ?3",
            params![owner, epoch, now + LEASE_MS],
        )?;
        Ok(epoch)
    })
}

/// Refuse when the lease is not the one with `epoch` any more: another controller took over.
pub fn check_lease(conn: &Connection, epoch: i64) -> Result<()> {
    let current: Option<i64> = conn
        .query_row("SELECT epoch FROM controller_lease WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    if current == Some(epoch) {
        return Ok(());
    }
    Err(BotsError::LeaseHeld {
        epoch: current.unwrap_or(0),
    })
}

/// Give the lease up (on shutdown), so the next controller does not wait for it to expire.
pub fn release_lease(conn: &Connection, owner: &str) -> Result<()> {
    conn.execute(
        "UPDATE controller_lease SET expires_at_ms = 0 WHERE id = 1 AND owner = ?1",
        [owner],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;

    #[test]
    fn lease_is_exclusive_until_it_expires() {
        let mut conn = open_in_memory().unwrap();
        assert_eq!(acquire_lease(&mut conn, "a", 1_000).unwrap(), 1);
        assert_eq!(acquire_lease(&mut conn, "a", 2_000).unwrap(), 1);
        let held = acquire_lease(&mut conn, "b", 3_000).unwrap_err();
        assert!(matches!(held, BotsError::LeaseHeld { epoch: 1 }));
        // After expiry the other owner takes over with a higher epoch.
        assert_eq!(
            acquire_lease(&mut conn, "b", 2_000 + LEASE_MS + 1).unwrap(),
            2
        );
        release_lease(&conn, "b").unwrap();
        assert_eq!(
            acquire_lease(&mut conn, "a", 2_000 + LEASE_MS + 2).unwrap(),
            3
        );
    }

    #[test]
    fn operations_are_once_per_task_and_kind() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = crate::store::bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let req = serde_json::json!({"branch": "b"});
        let a = begin(&conn, &bot.id, "task_1", "publish_pr", &req).unwrap();
        settle(&conn, &a.id, "uncertain", &serde_json::json!({})).unwrap();
        let again = begin(&conn, &bot.id, "task_1", "publish_pr", &req).unwrap();
        assert_eq!(again.id, a.id);
        assert_eq!(again.state, "uncertain");
        assert_eq!(attempt(&conn, &a.id).unwrap(), 1);
    }
}
