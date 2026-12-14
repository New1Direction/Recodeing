//! The `bot_runs` table: every process the controller started, with its reservation and usage.

use super::{clean, from_json, opt_int, to_json};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::{Run, new_id};
use rusqlite::{Connection, OptionalExtension, Row, params};

const COLUMNS: &str = "id, bot_id, task_id, kind, attempt, dir, pid, state, exit_code, epoch, \
    cursor, reserved_requests, used_requests, usage_json, deadline_at_ms, started_at_ms, \
    heartbeat_at_ms, ended_at_ms, note, backend, external_id, submission_key, cost_micro_usd, \
    preview_url";

fn from_row(row: &Row<'_>) -> rusqlite::Result<(Run, String)> {
    Ok((
        Run {
            id: row.get(0)?,
            bot_id: row.get(1)?,
            task_id: row.get(2)?,
            kind: row.get(3)?,
            attempt: row.get(4)?,
            dir: row.get(5)?,
            pid: row.get(6)?,
            state: row.get(7)?,
            exit_code: row.get(8)?,
            epoch: row.get(9)?,
            cursor: row.get(10)?,
            reserved_requests: row.get(11)?,
            used_requests: row.get(12)?,
            usage: serde_json::Value::Null,
            deadline_at_ms: row.get(14)?,
            started_at_ms: row.get(15)?,
            heartbeat_at_ms: row.get(16)?,
            ended_at_ms: row.get(17)?,
            note: row.get(18)?,
            backend: row.get(19)?,
            external_id: row.get(20)?,
            submission_key: row.get(21)?,
            cost_micro_usd: row.get(22)?,
            preview_url: row.get(23)?,
        },
        row.get(13)?,
    ))
}

fn finish((run, usage): (Run, String)) -> Result<Run> {
    Ok(Run {
        usage: from_json(&usage)?,
        ..run
    })
}

/// What to record before a process starts.
#[derive(Clone, Debug)]
pub struct NewRun<'a> {
    pub bot_id: &'a str,
    pub task_id: Option<&'a str>,
    pub kind: &'a str,
    pub attempt: u32,
    pub dir: &'a str,
    pub epoch: i64,
    pub cursor: i64,
    pub reserved_requests: i64,
    pub deadline_at_ms: i64,
}

/// Record a run in `starting` before its process exists, so a crash between the two is visible.
pub fn create(conn: &Connection, new: &NewRun<'_>, id: Option<&str>) -> Result<Run> {
    create_with_backend(conn, new, id, "local", None)
}

/// Record a run for a specific execution backend (`local` or `orbd`) with optional idempotency key.
pub fn create_with_backend(
    conn: &Connection,
    new: &NewRun<'_>,
    id: Option<&str>,
    backend: &str,
    submission_key: Option<&str>,
) -> Result<Run> {
    let id = id.map_or_else(|| new_id(&format!("run_{}", new.kind)), str::to_owned);
    let now = now_ms();
    conn.execute(
        &format!(
            "INSERT INTO bot_runs ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,NULL,'starting',NULL,?7,?8,\
             ?9,NULL,'{{}}',?10,?11,?11,NULL,NULL,?12,NULL,?13,NULL,NULL)"
        ),
        params![
            id,
            new.bot_id,
            new.task_id,
            new.kind,
            new.attempt,
            new.dir,
            new.epoch,
            new.cursor,
            new.reserved_requests,
            new.deadline_at_ms,
            now,
            backend,
            submission_key,
        ],
    )?;
    get(conn, &id)
}

/// Bind an `orbd` (or other remote backend) run id and transition `starting` -> `running`.
pub fn mark_external_running(
    conn: &Connection,
    id: &str,
    external_id: &str,
    preview_url: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_runs SET state = 'running', external_id = ?2, preview_url = COALESCE(?3, preview_url), \
         heartbeat_at_ms = ?4 WHERE id = ?1 AND state IN ('starting', 'running')",
        params![id, clean(external_id), preview_url.map(clean), now_ms()],
    )?;
    Ok(())
}

/// Update metered USD spend and/or preview URL observed during a live or finishing backend poll.
pub fn set_cloud_telemetry(
    conn: &Connection,
    id: &str,
    cost_micro_usd: Option<i64>,
    preview_url: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_runs SET cost_micro_usd = COALESCE(?2, cost_micro_usd), \
         preview_url = COALESCE(?3, preview_url), heartbeat_at_ms = ?4 WHERE id = ?1",
        params![
            id,
            opt_int(cost_micro_usd),
            preview_url.map(clean),
            now_ms()
        ],
    )?;
    Ok(())
}

/// Total real metered spend recorded on `orbd` runs since `since_ms` (in micro-USD).
pub fn cost_micro_usd_since(conn: &Connection, bot_id: &str, since_ms: i64) -> Result<u64> {
    let total: i64 = conn.query_row(
        "SELECT COALESCE(SUM(COALESCE(cost_micro_usd, 0)), 0) \
         FROM bot_runs WHERE bot_id = ?1 AND started_at_ms >= ?2",
        params![bot_id, since_ms],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(total.max(0)).unwrap_or(0))
}

pub fn get(conn: &Connection, id: &str) -> Result<Run> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_runs WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    finish(raw.ok_or_else(|| BotsError::not_found("run", id))?)
}

fn query(conn: &Connection, filter: &str, args: impl rusqlite::Params) -> Result<Vec<Run>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM bot_runs WHERE {filter}"))?;
    let rows = stmt.query_map(args, from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Runs whose process may still be alive.
pub fn list_live(conn: &Connection) -> Result<Vec<Run>> {
    query(
        conn,
        "state IN ('starting', 'running') ORDER BY started_at_ms",
        [],
    )
}

/// Live runs of one kind for one bot.
pub fn count_live(conn: &Connection, bot_id: &str, kind: &str) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bot_runs WHERE bot_id = ?1 AND kind = ?2 \
         AND state IN ('starting', 'running')",
        params![bot_id, kind],
        |r| r.get(0),
    )?)
}

/// Every run of a task, newest first.
pub fn list_for_task(conn: &Connection, task_id: &str) -> Result<Vec<Run>> {
    query(conn, "task_id = ?1 ORDER BY started_at_ms DESC", [task_id])
}

/// The latest runs of a bot, newest first.
pub fn recent(conn: &Connection, bot_id: &str, limit: u32) -> Result<Vec<Run>> {
    query(
        conn,
        "bot_id = ?1 ORDER BY started_at_ms DESC LIMIT ?2",
        params![bot_id, limit],
    )
}

pub fn mark_running(conn: &Connection, id: &str, pid: i64) -> Result<()> {
    conn.execute(
        "UPDATE bot_runs SET state = 'running', pid = ?2, heartbeat_at_ms = ?3 \
         WHERE id = ?1 AND state = 'starting'",
        params![id, pid, now_ms()],
    )?;
    Ok(())
}

pub fn heartbeat(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE bot_runs SET heartbeat_at_ms = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    Ok(())
}

/// How a run ended.
#[derive(Clone, Debug, Default)]
pub struct RunEnd<'a> {
    /// `exited`, `lost` or `cancelled`.
    pub state: &'a str,
    pub exit_code: Option<i64>,
    /// Requests the provider confirmed. `None` when the run did not report them.
    pub used_requests: Option<i64>,
    pub usage: Option<serde_json::Value>,
    pub note: Option<&'a str>,
}

/// Close a live run. Returns false when it was already closed (an earlier pass got there first).
pub fn end(conn: &Connection, id: &str, end: &RunEnd<'_>) -> Result<bool> {
    let usage = end.usage.clone().unwrap_or_else(|| serde_json::json!({}));
    let changed = conn.execute(
        "UPDATE bot_runs SET state = ?2, exit_code = ?3, used_requests = ?4, usage_json = ?5, \
         note = ?6, ended_at_ms = ?7 WHERE id = ?1 AND state IN ('starting', 'running')",
        params![
            id,
            end.state,
            opt_int(end.exit_code),
            opt_int(end.used_requests),
            to_json(&usage)?,
            end.note.map(clean),
            now_ms(),
        ],
    )?;
    Ok(changed == 1)
}

/// Model requests counted against a bot since `since_ms`: confirmed counts for ended runs that
/// reported them, and the full reservation for every other run (unknown is not zero).
pub fn requests_since(conn: &Connection, bot_id: &str, since_ms: i64) -> Result<RequestTotals> {
    let (confirmed, reserved): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(CASE WHEN used_requests IS NOT NULL THEN used_requests ELSE 0 END), 0), \
                COALESCE(SUM(CASE WHEN used_requests IS NULL THEN reserved_requests ELSE 0 END), 0) \
         FROM bot_runs WHERE bot_id = ?1 AND started_at_ms >= ?2",
        params![bot_id, since_ms],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(RequestTotals {
        confirmed,
        reserved_or_unknown: reserved,
    })
}

/// Requests counted against a limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct RequestTotals {
    /// Requests the provider reported for finished runs.
    pub confirmed: i64,
    /// Reservations of running runs plus runs that ended without reporting usage.
    pub reserved_or_unknown: i64,
}

impl RequestTotals {
    pub fn counted(self) -> i64 {
        self.confirmed + self.reserved_or_unknown
    }
}

/// The last lead run of a bot, if any.
pub fn last_lead(conn: &Connection, bot_id: &str) -> Result<Option<Run>> {
    Ok(query(
        conn,
        "bot_id = ?1 AND kind = 'lead' ORDER BY started_at_ms DESC LIMIT 1",
        [bot_id],
    )?
    .into_iter()
    .next())
}

/// Failed lead runs that tried to consume events the bot has not moved past yet. Resets once the
/// cursor advances (a new attempt at new events starts from zero).
pub fn failed_lead_attempts(conn: &Connection, bot_id: &str, lead_cursor: i64) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bot_runs WHERE bot_id = ?1 AND kind = 'lead' AND cursor > ?2 \
         AND state IN ('exited', 'lost', 'cancelled') AND (exit_code IS NULL OR exit_code != 0 \
         OR note IS NOT NULL)",
        params![bot_id, lead_cursor],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use crate::store::bots;

    #[test]
    fn unknown_usage_counts_the_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let new = NewRun {
            bot_id: &bot.id,
            task_id: None,
            kind: "worker",
            attempt: 1,
            dir: "/tmp/x",
            epoch: 1,
            cursor: 0,
            reserved_requests: 10,
            deadline_at_ms: now_ms() + 1000,
        };
        let a = create(&conn, &new, None).unwrap();
        let b = create(&conn, &new, None).unwrap();
        mark_running(&conn, &a.id, 42).unwrap();
        assert_eq!(count_live(&conn, &bot.id, "worker").unwrap(), 2);
        assert!(
            end(
                &conn,
                &a.id,
                &RunEnd {
                    state: "exited",
                    exit_code: Some(0),
                    used_requests: Some(3),
                    ..RunEnd::default()
                }
            )
            .unwrap()
        );
        // Closing twice is a no-op.
        assert!(
            !end(
                &conn,
                &a.id,
                &RunEnd {
                    state: "lost",
                    ..RunEnd::default()
                }
            )
            .unwrap()
        );
        end(
            &conn,
            &b.id,
            &RunEnd {
                state: "lost",
                ..RunEnd::default()
            },
        )
        .unwrap();
        let totals = requests_since(&conn, &bot.id, 0).unwrap();
        assert_eq!(totals.confirmed, 3);
        assert_eq!(totals.reserved_or_unknown, 10);
        assert_eq!(totals.counted(), 13);
    }
}
