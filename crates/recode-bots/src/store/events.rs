//! The `bot_events` table: the conversation and activity log. `seq` is the durable cursor that
//! the UI polls with `after=seq` and the lead agent advances through `bots.lead_cursor`.

use super::{clean, clean_json, from_json};
use crate::db::now_ms;
use crate::error::Result;
use crate::model::{Event, WAKE_KINDS};
use rusqlite::{Connection, Row, params};

/// Who wrote an event.
pub mod actor {
    pub const USER: &str = "user";
    pub const BOT: &str = "bot";
    pub const CONTROLLER: &str = "controller";
    pub const TRIGGER: &str = "trigger";
}

/// What to append.
#[derive(Clone, Debug, Default)]
pub struct NewEvent<'a> {
    pub bot_id: &'a str,
    pub task_id: Option<&'a str>,
    pub kind: &'a str,
    pub actor: &'a str,
    pub text: &'a str,
    pub data: Option<serde_json::Value>,
}

/// Append one event and return its `seq`. History is append-only.
pub fn append(conn: &Connection, event: &NewEvent<'_>) -> Result<i64> {
    let data = event
        .data
        .as_ref()
        .map(clean_json)
        .unwrap_or_else(|| serde_json::json!({}));
    conn.execute(
        "INSERT INTO bot_events (bot_id, task_id, kind, actor, text, data_json, created_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            event.bot_id,
            event.task_id,
            event.kind,
            event.actor,
            clean(event.text),
            serde_json::to_string(&data)?,
            now_ms(),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<(Event, String)> {
    Ok((
        Event {
            seq: row.get(0)?,
            bot_id: row.get(1)?,
            task_id: row.get(2)?,
            kind: row.get(3)?,
            actor: row.get(4)?,
            text: row.get(5)?,
            data: serde_json::Value::Null,
            created_at_ms: row.get(7)?,
        },
        row.get(6)?,
    ))
}

fn finish((event, data): (Event, String)) -> Result<Event> {
    Ok(Event {
        data: from_json(&data)?,
        ..event
    })
}

const COLUMNS: &str = "seq, bot_id, task_id, kind, actor, text, data_json, created_at_ms";

/// Events after `after`, oldest first, at most `limit`.
pub fn list_after(conn: &Connection, bot_id: &str, after: i64, limit: u32) -> Result<Vec<Event>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_events WHERE bot_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3"
    ))?;
    let rows = stmt.query_map(params![bot_id, after, limit], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// The newest `limit` events, oldest first.
pub fn tail(conn: &Connection, bot_id: &str, limit: u32) -> Result<Vec<Event>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM (SELECT * FROM bot_events WHERE bot_id = ?1 ORDER BY seq DESC LIMIT ?2) \
         ORDER BY seq"
    ))?;
    let rows = stmt.query_map(params![bot_id, limit], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// One event by its sequence number, scoped to a bot.
pub fn get(conn: &Connection, bot_id: &str, seq: i64) -> Result<Option<Event>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_events WHERE bot_id = ?1 AND seq = ?2"
    ))?;
    let mut rows = stmt.query_map(params![bot_id, seq], from_row)?;
    rows.next().map(|row| finish(row?)).transpose()
}

/// Events after `after` that should wake the lead agent.
pub fn wake_events_after(conn: &Connection, bot_id: &str, after: i64) -> Result<Vec<Event>> {
    Ok(list_after(conn, bot_id, after, 200)?
        .into_iter()
        .filter(|event| WAKE_KINDS.contains(&event.kind.as_str()))
        .collect())
}

/// The highest `seq` for a bot, or 0.
pub fn last_seq(conn: &Connection, bot_id: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM bot_events WHERE bot_id = ?1",
        [bot_id],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use crate::store::bots;

    #[test]
    fn cursor_reads_only_new_events_and_redacts() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let first = append(
            &conn,
            &NewEvent {
                bot_id: &bot.id,
                kind: "user_message",
                actor: actor::USER,
                text: "use key sk-ant-api03-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
                ..NewEvent::default()
            },
        )
        .unwrap();
        let second = append(
            &conn,
            &NewEvent {
                bot_id: &bot.id,
                kind: "note",
                actor: actor::CONTROLLER,
                text: "hello",
                ..NewEvent::default()
            },
        )
        .unwrap();
        let after = list_after(&conn, &bot.id, first, 10).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].seq, second);
        let all = tail(&conn, &bot.id, 10).unwrap();
        assert!(!all[0].text.contains("BBBBBBBBBBBBBBBB"), "{}", all[0].text);
        let wakes = wake_events_after(&conn, &bot.id, 0).unwrap();
        assert_eq!(wakes.len(), 1);
        assert_eq!(last_seq(&conn, &bot.id).unwrap(), second);
    }
}
