//! The `bot_runs` table: every process the controller started, with its reservation and usage.

use super::{clean, from_json, ops, opt_int, to_json};
use crate::db::{immediate, now_ms};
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
    /// The most the run may cost, enforced by whatever runs it. `None` when nothing limits it.
    pub spend_cap_micro_usd: Option<u64>,
    pub deadline_at_ms: i64,
}

/// A cap as SQLite holds it. One past its range could never be reached.
fn cap_int(micro_usd: u64) -> i64 {
    i64::try_from(micro_usd).unwrap_or(i64::MAX)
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
            "INSERT INTO bot_runs ({COLUMNS}, spend_cap_micro_usd) VALUES (?1,?2,?3,?4,?5,?6,NULL,\
             'starting',NULL,?7,?8,?9,NULL,'{{}}',?10,?11,?11,NULL,NULL,?12,NULL,?13,NULL,NULL,?14)"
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
            opt_int(new.spend_cap_micro_usd.map(cap_int)),
        ],
    )?;
    get(conn, &id)
}

/// A bot's cap on what its workers may cost in one UTC day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayCap {
    /// When the day began.
    pub since_ms: i64,
    pub micro_usd: u64,
}

/// What became of a worker's run that was to be recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// It is recorded, and its cap counts from now on.
    Recorded,
    /// The day has no room for it, given what the day's workers count for.
    NoRoom(WorkerSpend),
}

/// Record the run of a worker before it starts, if it still may start. Whether the controller
/// has the lease, the sum of the day and the new row are one transaction, so two controllers
/// cannot both start a worker on money for one.
pub fn create_worker(
    conn: &mut Connection,
    new: &NewRun<'_>,
    id: &str,
    submission_key: Option<&str>,
    day: Option<DayCap>,
) -> Result<Admission> {
    immediate(conn, |tx| {
        ops::check_lease(tx, new.epoch)?;
        if let Some(day) = day {
            let spend = worker_spend_since(tx, new.bot_id, day.since_ms)?;
            let fits = |cap| spend.leaves_room_for(cap, day.micro_usd);
            if !new.spend_cap_micro_usd.is_some_and(fits) {
                return Ok(Admission::NoRoom(spend));
            }
        }
        let backend = if submission_key.is_some() {
            "orbd"
        } else {
            "local"
        };
        create_with_backend(tx, new, Some(id), backend, submission_key)?;
        Ok(Admission::Recorded)
    })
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

/// The cost recorded on a bot's runs since `since_ms`, in micro-USD, for showing. Runs whose cost
/// is unknown are not in it, so a cap is checked against [`worker_spend_since`] instead.
pub fn cost_micro_usd_since(conn: &Connection, bot_id: &str, since_ms: i64) -> Result<u64> {
    let total: i64 = conn.query_row(
        "SELECT COALESCE(SUM(COALESCE(cost_micro_usd, 0)), 0) \
         FROM bot_runs WHERE bot_id = ?1 AND started_at_ms >= ?2",
        params![bot_id, since_ms],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(total.max(0)).unwrap_or(0))
}

/// What a bot's workers count for against its daily cap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkerSpend {
    /// The cost of finished runs that is known, in micro-USD.
    pub measured_micro_usd: u64,
    /// The caps of the other runs, in micro-USD: the most they can come to. They are the live
    /// ones, and those that ended without their whole cost being known.
    pub held_micro_usd: u64,
    /// Runs among those others with no cap, so nothing says what they can come to.
    pub unbounded_runs: u32,
}

impl WorkerSpend {
    /// Whether a worker that may cost `cap` micro-USD still fits under `day_cap`. It does not
    /// while a run's cost has no upper bound, since what is left of the day is then unknown, and
    /// a worker that may cost nothing cannot work.
    pub fn leaves_room_for(self, cap: u64, day_cap: u64) -> bool {
        cap > 0
            && self.unbounded_runs == 0
            && self
                .measured_micro_usd
                .checked_add(self.held_micro_usd)
                .and_then(|counted| counted.checked_add(cap))
                .is_some_and(|total| total <= day_cap)
    }
}

/// What a bot's workers count for in the day that began at `since_ms`: those that started or
/// ended in it, and every live one, whenever it started. What a run spent before midnight and
/// what after is not known apart, so one that ran past midnight counts in full on both days.
pub fn worker_spend_since(conn: &Connection, bot_id: &str, since_ms: i64) -> Result<WorkerSpend> {
    let (measured, held, unbounded_runs): (i64, i64, u32) = conn.query_row(
        "SELECT COALESCE(SUM(CASE WHEN cost_final THEN cost_micro_usd ELSE 0 END), 0), \
                COALESCE(SUM(CASE WHEN cost_final OR spend_cap_micro_usd IS NULL THEN 0 \
                    ELSE MAX(spend_cap_micro_usd, COALESCE(cost_micro_usd, 0)) END), 0), \
                COUNT(CASE WHEN NOT cost_final AND spend_cap_micro_usd IS NULL THEN 1 END) \
         FROM bot_runs WHERE bot_id = ?1 AND kind = 'worker' \
           AND (started_at_ms >= ?2 OR ended_at_ms IS NULL OR ended_at_ms >= ?2)",
        params![bot_id, since_ms],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok(WorkerSpend {
        measured_micro_usd: u64::try_from(measured).unwrap_or(0),
        held_micro_usd: u64::try_from(held).unwrap_or(0),
        unbounded_runs,
    })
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

/// Every run in the database, oldest first (used by the opt-in fastDB shadow mirror).
pub(crate) fn list_all(conn: &Connection) -> Result<Vec<Run>> {
    query(conn, "1 = 1 ORDER BY started_at_ms, id", [])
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
    /// What the whole run cost, in micro-USD. `None` when that is not known; a cost seen while it
    /// was live is then kept as the least it was.
    pub cost_micro_usd: Option<i64>,
    pub note: Option<&'a str>,
}

/// Close a live run. Returns false when it was already closed (an earlier pass got there first).
pub fn end(conn: &Connection, id: &str, end: &RunEnd<'_>) -> Result<bool> {
    let usage = end.usage.clone().unwrap_or_else(|| serde_json::json!({}));
    let changed = conn.execute(
        "UPDATE bot_runs SET state = ?2, exit_code = ?3, used_requests = ?4, usage_json = ?5, \
         note = ?6, ended_at_ms = ?7, cost_micro_usd = COALESCE(?8, cost_micro_usd), \
         cost_final = (?8 IS NOT NULL) WHERE id = ?1 AND state IN ('starting', 'running')",
        params![
            id,
            end.state,
            opt_int(end.exit_code),
            opt_int(end.used_requests),
            to_json(&usage)?,
            end.note.map(clean),
            now_ms(),
            opt_int(end.cost_micro_usd.filter(|cost| *cost >= 0)),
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
            spend_cap_micro_usd: None,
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

    /// Two controllers looked at the same day and both saw room for one more.
    #[test]
    fn of_two_controllers_only_the_one_with_the_lease_and_room_records_a_worker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bots.db");
        let mut first = crate::db::open(&path).unwrap();
        let mut second = crate::db::open(&path).unwrap();
        let bot = bots::create(&first, &crate::testutil::new_bot(dir.path())).unwrap();
        let worker = |epoch| NewRun {
            bot_id: &bot.id,
            task_id: None,
            kind: "worker",
            attempt: 1,
            dir: "/tmp/x",
            epoch,
            cursor: 0,
            reserved_requests: 1,
            spend_cap_micro_usd: Some(500),
            deadline_at_ms: now_ms() + 1000,
        };
        let day = Some(DayCap {
            since_ms: 0,
            micro_usd: 900,
        });
        let nothing = WorkerSpend::default();
        for conn in [&first, &second] {
            assert_eq!(worker_spend_since(conn, &bot.id, 0).unwrap(), nothing);
        }

        let now = now_ms();
        let old = ops::acquire_lease(&mut first, "first", now).unwrap();
        let later = now + ops::LEASE_MS + 1;
        let new = ops::acquire_lease(&mut second, "second", later).unwrap();
        let refused = create_worker(&mut first, &worker(old), "run_a", None, day).unwrap_err();
        assert!(
            matches!(refused, BotsError::LeaseHeld { epoch } if epoch == new),
            "{refused}"
        );
        assert_eq!(worker_spend_since(&second, &bot.id, 0).unwrap(), nothing);

        let recorded = create_worker(&mut second, &worker(new), "run_b", None, day).unwrap();
        assert_eq!(recorded, Admission::Recorded);
        // With the lease too, the room is gone.
        let held = WorkerSpend {
            held_micro_usd: 500,
            ..nothing
        };
        let full = create_worker(&mut first, &worker(new), "run_c", None, day).unwrap();
        assert_eq!(full, Admission::NoRoom(held));
        assert_eq!(list_live(&first).unwrap().len(), 1);
    }

    #[test]
    fn a_workers_cost_counts_at_its_cap_until_all_of_it_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let start = |kind: &str, cap: Option<u64>| {
            let new = NewRun {
                bot_id: &bot.id,
                task_id: None,
                kind,
                attempt: 1,
                dir: "/tmp/x",
                epoch: 1,
                cursor: 0,
                reserved_requests: 1,
                spend_cap_micro_usd: cap,
                deadline_at_ms: now_ms() + 1000,
            };
            create(&conn, &new, None).unwrap().id
        };
        let finish = |id: &str, state: &str, cost_micro_usd: Option<i64>| {
            let ending = RunEnd {
                state,
                cost_micro_usd,
                ..RunEnd::default()
            };
            assert!(end(&conn, id, &ending).unwrap());
        };
        let spend = || worker_spend_since(&conn, &bot.id, 0).unwrap();
        let counted = |measured, held| WorkerSpend {
            measured_micro_usd: measured,
            held_micro_usd: held,
            unbounded_runs: 0,
        };
        assert_eq!(spend(), WorkerSpend::default());

        // A cost seen while it runs is not all of it.
        let first = start("worker", Some(500));
        set_cloud_telemetry(&conn, &first, Some(20), None).unwrap();
        assert_eq!(spend(), counted(0, 500));
        finish(&first, "exited", Some(30));
        assert_eq!(spend(), counted(30, 0));
        // It ended without saying: the cap, or what was seen when that is more.
        let second = start("worker", Some(500));
        set_cloud_telemetry(&conn, &second, Some(700), None).unwrap();
        finish(&second, "cancelled", None);
        assert_eq!(spend(), counted(30, 700));
        // Nothing ran.
        finish(&start("worker", Some(500)), "lost", Some(0));
        assert_eq!(spend(), counted(30, 700));
        // Only workers count, and only from the start of the day.
        start("lead", None);
        start("verify", None);
        assert_eq!(spend(), counted(30, 700));
        let tomorrow = now_ms() + 86_400_000;
        assert_eq!(
            worker_spend_since(&conn, &bot.id, tomorrow).unwrap(),
            WorkerSpend::default()
        );

        assert!(spend().leaves_room_for(270, 1_000));
        assert!(!spend().leaves_room_for(271, 1_000));
        assert!(!spend().leaves_room_for(u64::MAX, u64::MAX));
        assert!(!spend().leaves_room_for(0, 1_000));
        // With no cap and no known cost, what is left is unknown however large the day's cap is.
        start("worker", None);
        assert_eq!(spend().unbounded_runs, 1);
        assert!(!spend().leaves_room_for(1, u64::MAX));
    }
}
