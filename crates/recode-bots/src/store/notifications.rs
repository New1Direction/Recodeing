//! Durable, deduplicated outbound push notification outbox (`bot_notifications`).

use super::clean;
use crate::cloud_model::Notification;
use crate::db::now_ms;
use crate::error::Result;
use crate::model::new_id;
use rusqlite::{Connection, Row, params};

const COLUMNS: &str = "id, bot_id, task_id, event_kind, dedupe_key, title, body, url, state, \
    attempts, last_error, created_at_ms, updated_at_ms";

fn from_row(row: &Row<'_>) -> rusqlite::Result<Notification> {
    Ok(Notification {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        task_id: row.get(2)?,
        event_kind: row.get(3)?,
        dedupe_key: row.get(4)?,
        title: row.get(5)?,
        body: row.get(6)?,
        url: row.get(7)?,
        state: row.get(8)?,
        attempts: row.get(9)?,
        last_error: row.get(10)?,
        created_at_ms: row.get(11)?,
        updated_at_ms: row.get(12)?,
    })
}

/// New push alert to enqueue. Repeated calls with the same `dedupe_key` are ignored.
#[derive(Clone, Debug)]
pub struct NewNotification<'a> {
    pub bot_id: &'a str,
    pub task_id: Option<&'a str>,
    pub event_kind: &'a str,
    pub dedupe_key: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub url: Option<&'a str>,
}

/// Insert a pending notification unless `dedupe_key` was already recorded. Returns `true` if queued.
pub fn enqueue(conn: &Connection, new: &NewNotification<'_>) -> Result<bool> {
    let id = new_id("ntf");
    let now = now_ms();
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO bot_notifications \
         (id, bot_id, task_id, event_kind, dedupe_key, title, body, url, state, attempts, last_error, created_at_ms, updated_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', 0, NULL, ?9, ?9)",
        params![
            id,
            new.bot_id,
            new.task_id,
            new.event_kind,
            new.dedupe_key,
            clean(new.title),
            clean(new.body),
            new.url.map(clean),
            now,
        ],
    )?;
    Ok(inserted == 1)
}

/// Pending notifications ready to deliver (oldest first, bounded).
pub fn list_pending(conn: &Connection, limit: u32) -> Result<Vec<Notification>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_notifications WHERE state = 'pending' \
         ORDER BY created_at_ms ASC LIMIT ?1"
    ))?;
    let rows = stmt.query_map([limit], from_row)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn count_pending(conn: &Connection) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bot_notifications WHERE state = 'pending'",
        [],
        |r| r.get(0),
    )?)
}

pub fn mark_sent(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE bot_notifications SET state = 'sent', attempts = attempts + 1, \
         last_error = NULL, updated_at_ms = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    Ok(())
}

pub fn mark_failed_attempt(
    conn: &Connection,
    id: &str,
    error: &str,
    max_attempts: u32,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_notifications \
         SET attempts = attempts + 1, \
             state = CASE WHEN attempts + 1 >= ?3 THEN 'failed' ELSE 'pending' END, \
             last_error = ?2, \
             updated_at_ms = ?4 \
         WHERE id = ?1",
        params![id, clean(error), max_attempts, now_ms()],
    )?;
    Ok(())
}

pub fn list_recent(conn: &Connection, bot_id: &str, limit: u32) -> Result<Vec<Notification>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_notifications WHERE bot_id = ?1 \
         ORDER BY created_at_ms DESC LIMIT ?2"
    ))?;
    let rows = stmt.query_map(params![bot_id, limit], from_row)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}
