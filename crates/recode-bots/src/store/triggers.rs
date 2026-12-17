//! Schedules (`bot_schedules`), repository triggers (`bot_triggers`) and delivery dedupe
//! (`bot_deliveries`).

use super::{clean, from_json, opt_int, to_json};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::new_id;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

/// A stored schedule.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Schedule {
    pub id: String,
    pub bot_id: String,
    pub label: String,
    pub spec: String,
    pub timezone: String,
    pub catch_up: String,
    pub prompt: String,
    pub paused: bool,
    pub next_at_ms: i64,
    pub last_run_at_ms: Option<i64>,
    pub last_status: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

const SCHEDULE_COLUMNS: &str = "id, bot_id, label, spec, timezone, catch_up, prompt, paused, \
    next_at_ms, last_run_at_ms, last_status, created_at_ms, updated_at_ms";

fn schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
    Ok(Schedule {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        label: row.get(2)?,
        spec: row.get(3)?,
        timezone: row.get(4)?,
        catch_up: row.get(5)?,
        prompt: row.get(6)?,
        paused: row.get(7)?,
        next_at_ms: row.get(8)?,
        last_run_at_ms: row.get(9)?,
        last_status: row.get(10)?,
        created_at_ms: row.get(11)?,
        updated_at_ms: row.get(12)?,
    })
}

/// Insert a schedule whose spec and timezone were already validated.
#[allow(clippy::too_many_arguments)]
pub fn create_schedule(
    conn: &Connection,
    bot_id: &str,
    label: &str,
    spec: &str,
    timezone: &str,
    catch_up: &str,
    prompt: &str,
    next_at_ms: i64,
) -> Result<Schedule> {
    if !matches!(catch_up, "skip" | "run_once") {
        return Err(BotsError::invalid("catch_up must be skip or run_once"));
    }
    if prompt.trim().is_empty() {
        return Err(BotsError::invalid("a schedule needs a prompt"));
    }
    let id = new_id("sched");
    let now = now_ms();
    conn.execute(
        &format!(
            "INSERT INTO bot_schedules ({SCHEDULE_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,0,?8,NULL,NULL,?9,?9)"
        ),
        params![
            id,
            bot_id,
            clean(label.trim()),
            spec,
            timezone,
            catch_up,
            clean(prompt.trim()),
            next_at_ms,
            now
        ],
    )?;
    get_schedule(conn, &id)
}

pub fn get_schedule(conn: &Connection, id: &str) -> Result<Schedule> {
    conn.query_row(
        &format!("SELECT {SCHEDULE_COLUMNS} FROM bot_schedules WHERE id = ?1"),
        [id],
        schedule_row,
    )
    .optional()?
    .ok_or_else(|| BotsError::not_found("schedule", id))
}

pub fn list_schedules(conn: &Connection, bot_id: Option<&str>) -> Result<Vec<Schedule>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM bot_schedules WHERE (?1 IS NULL OR bot_id = ?1) \
         ORDER BY created_at_ms"
    ))?;
    let rows = stmt.query_map([bot_id], schedule_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Advance a schedule after it fired (or was skipped). Guarded on the previous `next_at_ms`, so
/// two passes cannot both fire the same occurrence.
pub fn advance_schedule(
    conn: &Connection,
    id: &str,
    previous_next: i64,
    next_at_ms: i64,
    ran_at: Option<i64>,
    status: &str,
) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE bot_schedules SET next_at_ms = ?3, last_run_at_ms = COALESCE(?4, last_run_at_ms), \
         last_status = ?5, updated_at_ms = ?6 WHERE id = ?1 AND next_at_ms = ?2",
        params![
            id,
            previous_next,
            next_at_ms,
            opt_int(ran_at),
            status,
            now_ms()
        ],
    )? == 1)
}

pub fn set_schedule_paused(
    conn: &Connection,
    id: &str,
    paused: bool,
    next_at_ms: Option<i64>,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_schedules SET paused = ?2, next_at_ms = COALESCE(?3, next_at_ms), \
         updated_at_ms = ?4 WHERE id = ?1",
        params![id, paused, opt_int(next_at_ms), now_ms()],
    )?;
    Ok(())
}

pub fn delete_schedule(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM bot_schedules WHERE id = ?1", [id])?;
    Ok(())
}

/// Trigger kinds. Every kind but `github_webhook` is polled.
pub const KINDS: &[&str] = &[
    "github_issues",
    "github_webhook",
    "github_pr_followup",
    "linear_issues",
    "slack_mentions",
];

/// A stored trigger: something outside Recodeing that wakes a bot.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trigger {
    pub id: String,
    pub bot_id: String,
    /// One of [`KINDS`].
    pub kind: String,
    pub config: serde_json::Value,
    pub paused: bool,
    pub poll_every_ms: i64,
    pub cooldown_ms: i64,
    pub last_polled_at_ms: Option<i64>,
    pub last_fired_at_ms: Option<i64>,
    pub last_status: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

const TRIGGER_COLUMNS: &str = "id, bot_id, kind, config_json, paused, poll_every_ms, cooldown_ms, \
    last_polled_at_ms, last_fired_at_ms, last_status, created_at_ms, updated_at_ms";

fn trigger_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Trigger, String)> {
    Ok((
        Trigger {
            id: row.get(0)?,
            bot_id: row.get(1)?,
            kind: row.get(2)?,
            config: serde_json::Value::Null,
            paused: row.get(4)?,
            poll_every_ms: row.get(5)?,
            cooldown_ms: row.get(6)?,
            last_polled_at_ms: row.get(7)?,
            last_fired_at_ms: row.get(8)?,
            last_status: row.get(9)?,
            created_at_ms: row.get(10)?,
            updated_at_ms: row.get(11)?,
        },
        row.get(3)?,
    ))
}

fn trigger_finish((trigger, config): (Trigger, String)) -> Result<Trigger> {
    Ok(Trigger {
        config: from_json(&config)?,
        ..trigger
    })
}

pub fn create_trigger(
    conn: &Connection,
    bot_id: &str,
    kind: &str,
    config: &serde_json::Value,
    poll_every_ms: i64,
    cooldown_ms: i64,
) -> Result<Trigger> {
    if !KINDS.contains(&kind) {
        return Err(BotsError::invalid(format!("trigger kind `{kind}`")));
    }
    let id = new_id("trig");
    let now = now_ms();
    conn.execute(
        &format!(
            "INSERT INTO bot_triggers ({TRIGGER_COLUMNS}) VALUES (?1,?2,?3,?4,0,?5,?6,NULL,NULL,NULL,?7,?7)"
        ),
        params![
            id,
            bot_id,
            kind,
            to_json(config)?,
            poll_every_ms,
            cooldown_ms,
            now
        ],
    )?;
    get_trigger(conn, &id)
}

pub fn get_trigger(conn: &Connection, id: &str) -> Result<Trigger> {
    let raw = conn
        .query_row(
            &format!("SELECT {TRIGGER_COLUMNS} FROM bot_triggers WHERE id = ?1"),
            [id],
            trigger_row,
        )
        .optional()?;
    trigger_finish(raw.ok_or_else(|| BotsError::not_found("trigger", id))?)
}

pub fn list_triggers(conn: &Connection, bot_id: Option<&str>) -> Result<Vec<Trigger>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {TRIGGER_COLUMNS} FROM bot_triggers WHERE (?1 IS NULL OR bot_id = ?1) \
         ORDER BY created_at_ms"
    ))?;
    let rows = stmt.query_map([bot_id], trigger_row)?;
    rows.map(|row| trigger_finish(row?)).collect()
}

pub fn set_trigger_paused(conn: &Connection, id: &str, paused: bool) -> Result<()> {
    conn.execute(
        "UPDATE bot_triggers SET paused = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, paused, now_ms()],
    )?;
    Ok(())
}

pub fn delete_trigger(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM bot_triggers WHERE id = ?1", [id])?;
    Ok(())
}

/// Record a poll or a delivery outcome.
pub fn note_trigger(
    conn: &Connection,
    id: &str,
    polled_at: Option<i64>,
    fired_at: Option<i64>,
    status: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_triggers SET last_polled_at_ms = COALESCE(?2, last_polled_at_ms), \
         last_fired_at_ms = COALESCE(?3, last_fired_at_ms), last_status = ?4, updated_at_ms = ?5 \
         WHERE id = ?1",
        params![
            id,
            opt_int(polled_at),
            opt_int(fired_at),
            clean(status),
            now_ms()
        ],
    )?;
    Ok(())
}

/// Record a delivery. Returns false when `(source, delivery_id)` was seen before.
pub fn record_delivery(
    conn: &Connection,
    source: &str,
    delivery_id: &str,
    bot_id: &str,
    trigger_id: Option<&str>,
) -> Result<bool> {
    Ok(conn.execute(
        "INSERT OR IGNORE INTO bot_deliveries (source, delivery_id, bot_id, trigger_id, event_seq, \
         received_at_ms) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
        params![source, delivery_id, bot_id, trigger_id, now_ms()],
    )? == 1)
}

/// Whether `(source, delivery_id)` was recorded before.
pub fn seen_delivery(conn: &Connection, source: &str, delivery_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_deliveries WHERE source = ?1 AND delivery_id = ?2)",
        params![source, delivery_id],
        |r| r.get(0),
    )?)
}

pub fn set_delivery_event(
    conn: &Connection,
    source: &str,
    delivery_id: &str,
    seq: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_deliveries SET event_seq = ?3 WHERE source = ?1 AND delivery_id = ?2",
        params![source, delivery_id, seq],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use crate::store::bots;

    #[test]
    fn deliveries_dedupe_and_schedule_advance_is_guarded() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        assert!(record_delivery(&conn, "github", "d1", &bot.id, None).unwrap());
        assert!(!record_delivery(&conn, "github", "d1", &bot.id, None).unwrap());
        let s = create_schedule(
            &conn,
            &bot.id,
            "Daily",
            "daily 09:00",
            "UTC",
            "skip",
            "Check",
            100,
        )
        .unwrap();
        assert!(advance_schedule(&conn, &s.id, 100, 200, Some(150), "fired").unwrap());
        assert!(!advance_schedule(&conn, &s.id, 100, 300, Some(150), "fired").unwrap());
        let t = create_trigger(
            &conn,
            &bot.id,
            "github_issues",
            &serde_json::json!({}),
            60_000,
            0,
        )
        .unwrap();
        set_trigger_paused(&conn, &t.id, true).unwrap();
        assert!(get_trigger(&conn, &t.id).unwrap().paused);
    }
}
