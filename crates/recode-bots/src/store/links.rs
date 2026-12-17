//! `bot_links`: a Slack thread or Linear issue tied to the work it started, so the bot can answer
//! in the same place when work starts, when a pull request opens and when the work ends.
//!
//! A link is made when a trigger delivers a message or issue. The repository event it produces
//! carries the link id; when the lead agent's wake that read the event finishes, the link records
//! the tasks that wake created and its reply. Replies are recorded in `sent` before they go out,
//! so each one is sent at most once.

use super::{clean, from_json, to_json};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::new_id;
use crate::store::events;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

/// Open links older than this are closed without a reply (for example an event you chose not to
/// act on).
pub const MAX_OPEN_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// A stored link.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Link {
    pub id: String,
    pub bot_id: String,
    pub trigger_id: String,
    /// `slack_thread` or `linear_issue`.
    pub kind: String,
    /// `{"channel", "thread_ts"}` or `{"issue_id", "identifier", "url"}`.
    pub target: serde_json::Value,
    /// The lead agent has read the event.
    pub woke: bool,
    /// Tasks the wake that read the event created.
    pub task_ids: Vec<String>,
    /// What the bot replied in that wake.
    pub reply: Option<String>,
    /// Replies already sent (or attempted), by key.
    pub sent: Vec<String>,
    /// `open` or `closed`.
    pub state: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

const COLUMNS: &str = "id, bot_id, trigger_id, kind, target_json, woke, task_ids_json, reply, \
    sent_json, state, created_at_ms, updated_at_ms";

fn from_row(row: &Row<'_>) -> rusqlite::Result<(Link, [String; 3])> {
    Ok((
        Link {
            id: row.get(0)?,
            bot_id: row.get(1)?,
            trigger_id: row.get(2)?,
            kind: row.get(3)?,
            target: serde_json::Value::Null,
            woke: row.get(5)?,
            task_ids: Vec::new(),
            reply: row.get(7)?,
            sent: Vec::new(),
            state: row.get(9)?,
            created_at_ms: row.get(10)?,
            updated_at_ms: row.get(11)?,
        },
        [row.get(4)?, row.get(6)?, row.get(8)?],
    ))
}

fn finish((link, [target, tasks, sent]): (Link, [String; 3])) -> Result<Link> {
    Ok(Link {
        target: from_json(&target)?,
        task_ids: from_json(&tasks)?,
        sent: from_json(&sent)?,
        ..link
    })
}

/// What to link.
#[derive(Clone, Debug)]
pub struct NewLink<'a> {
    pub bot_id: &'a str,
    pub trigger_id: &'a str,
    pub kind: &'a str,
    pub target: serde_json::Value,
}

pub fn create(conn: &Connection, new: &NewLink<'_>) -> Result<String> {
    if !matches!(new.kind, "slack_thread" | "linear_issue") {
        return Err(BotsError::invalid(format!("link kind `{}`", new.kind)));
    }
    let id = new_id("link");
    let now = now_ms();
    conn.execute(
        &format!(
            "INSERT INTO bot_links ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,0,'[]',NULL,'[]','open',?6,?6)"
        ),
        params![
            id,
            new.bot_id,
            new.trigger_id,
            new.kind,
            to_json(&new.target)?,
            now
        ],
    )?;
    Ok(id)
}

pub fn get(conn: &Connection, id: &str) -> Result<Link> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_links WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    finish(raw.ok_or_else(|| BotsError::not_found("link", id))?)
}

/// Open links of a trigger, oldest first.
pub fn list_open(conn: &Connection, trigger_id: &str) -> Result<Vec<Link>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_links WHERE trigger_id = ?1 AND state = 'open' \
         ORDER BY created_at_ms, id"
    ))?;
    let rows = stmt.query_map([trigger_id], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Open links of a bot whose trigger is gone.
pub fn list_orphaned(conn: &Connection, bot_id: &str) -> Result<Vec<Link>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_links WHERE bot_id = ?1 AND state = 'open' \
         AND trigger_id NOT IN (SELECT id FROM bot_triggers) ORDER BY created_at_ms, id"
    ))?;
    let rows = stmt.query_map([bot_id], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Record what the wake that read the link's event did. Only the first wake counts.
pub fn set_woke(
    conn: &Connection,
    id: &str,
    task_ids: &[String],
    reply: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE bot_links SET woke = 1, task_ids_json = ?2, reply = ?3, updated_at_ms = ?4 \
         WHERE id = ?1 AND woke = 0",
        params![id, to_json(&task_ids)?, reply.map(clean), now_ms()],
    )?;
    Ok(())
}

/// Record that reply `key` is being sent. False when it was recorded before (never send twice).
pub fn mark_sent(conn: &Connection, id: &str, key: &str) -> Result<bool> {
    let link = get(conn, id)?;
    if link.sent.iter().any(|k| k == key) {
        return Ok(false);
    }
    let mut sent = link.sent;
    sent.push(key.to_owned());
    conn.execute(
        "UPDATE bot_links SET sent_json = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, to_json(&sent)?, now_ms()],
    )?;
    Ok(true)
}

pub fn close(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE bot_links SET state = 'closed', updated_at_ms = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    Ok(())
}

/// A lead wake read the events in `(after, upto]`. Tie every link named by one of those events to
/// the tasks the wake created and its reply.
pub fn note_wake(
    conn: &Connection,
    bot_id: &str,
    after: i64,
    upto: i64,
    task_ids: &[String],
    reply: Option<&str>,
) -> Result<()> {
    let mut cursor = after;
    while cursor < upto {
        let page = events::list_after(conn, bot_id, cursor, 200)?;
        let Some(last) = page.last() else {
            break;
        };
        cursor = last.seq;
        for event in page
            .iter()
            .filter(|e| e.seq <= upto && e.kind == "repo_event")
        {
            if let Some(link) = event.data.get("link").and_then(|l| l.as_str()) {
                set_woke(conn, link, task_ids, reply)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use crate::store::bots;
    use serde_json::json;

    #[test]
    fn links_wake_once_and_replies_are_sent_once() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let id = create(
            &conn,
            &NewLink {
                bot_id: &bot.id,
                trigger_id: "trig_x",
                kind: "slack_thread",
                target: json!({"channel": "C0123ABCD", "thread_ts": "1.2"}),
            },
        )
        .unwrap();
        let before = events::last_seq(&conn, &bot.id).unwrap();
        events::append(
            &conn,
            &events::NewEvent {
                bot_id: &bot.id,
                kind: "repo_event",
                actor: "trigger",
                text: "hello",
                data: Some(json!({"link": id})),
                ..events::NewEvent::default()
            },
        )
        .unwrap();
        let upto = events::last_seq(&conn, &bot.id).unwrap();
        note_wake(
            &conn,
            &bot.id,
            before,
            upto,
            &["task_1".into()],
            Some("On it"),
        )
        .unwrap();
        note_wake(
            &conn,
            &bot.id,
            before,
            upto,
            &["task_2".into()],
            Some("Again"),
        )
        .unwrap();
        let link = get(&conn, &id).unwrap();
        assert!(link.woke);
        assert_eq!(link.task_ids, ["task_1"]);
        assert_eq!(link.reply.as_deref(), Some("On it"));
        assert!(mark_sent(&conn, &id, "ack").unwrap());
        assert!(!mark_sent(&conn, &id, "ack").unwrap());
        assert_eq!(list_open(&conn, "trig_x").unwrap().len(), 1);
        assert_eq!(list_orphaned(&conn, &bot.id).unwrap().len(), 1);
        close(&conn, &id).unwrap();
        assert!(list_open(&conn, "trig_x").unwrap().is_empty());
    }
}
