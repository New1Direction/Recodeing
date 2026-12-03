//! The `bot_memory` table: structured memory with evidence.
//!
//! Corrections never edit an entry in place: a correction is a new entry and the old one points
//! to it through `superseded_by`. Deleting clears the text and sources and keeps a tombstone, so
//! the deletion itself is part of the record but the content is gone.

use super::{clean, clean_json, from_json, to_json};
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::{MEMORY_KINDS, MemoryEntry, new_id};
use rusqlite::{Connection, OptionalExtension, Row, params};

const COLUMNS: &str = "id, bot_id, scope, kind, status, text, sources_json, superseded_by, \
    disputed, deleted_at_ms, created_at_ms, updated_at_ms";

pub const STATUSES: &[&str] = &["user_instruction", "verified_observation", "hypothesis"];

fn from_row(row: &Row<'_>) -> rusqlite::Result<(MemoryEntry, String)> {
    Ok((
        MemoryEntry {
            id: row.get(0)?,
            bot_id: row.get(1)?,
            scope: row.get(2)?,
            kind: row.get(3)?,
            status: row.get(4)?,
            text: row.get(5)?,
            sources: Vec::new(),
            superseded_by: row.get(7)?,
            disputed: row.get(8)?,
            deleted_at_ms: row.get(9)?,
            created_at_ms: row.get(10)?,
            updated_at_ms: row.get(11)?,
        },
        row.get(6)?,
    ))
}

fn finish((entry, sources): (MemoryEntry, String)) -> Result<MemoryEntry> {
    Ok(MemoryEntry {
        sources: from_json(&sources)?,
        ..entry
    })
}

/// A new entry.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct NewMemory {
    pub scope: String,
    pub kind: String,
    pub status: String,
    pub text: String,
    pub sources: Vec<serde_json::Value>,
}

fn validate(new: &NewMemory) -> Result<()> {
    if !matches!(new.scope.as_str(), "bot" | "project") {
        return Err(BotsError::invalid("memory scope must be bot or project"));
    }
    if !MEMORY_KINDS.contains(&new.kind.as_str()) {
        return Err(BotsError::invalid(format!("memory kind `{}`", new.kind)));
    }
    if !STATUSES.contains(&new.status.as_str()) {
        return Err(BotsError::invalid(format!(
            "memory status `{}`",
            new.status
        )));
    }
    let text = new.text.trim();
    if text.is_empty() || text.len() > 2_000 {
        return Err(BotsError::invalid("a memory needs 1 to 2000 characters"));
    }
    Ok(())
}

pub fn add(conn: &Connection, bot_id: &str, new: &NewMemory) -> Result<MemoryEntry> {
    validate(new)?;
    let id = new_id("mem");
    let now = now_ms();
    let sources: Vec<serde_json::Value> = new.sources.iter().map(clean_json).collect();
    conn.execute(
        &format!(
            "INSERT INTO bot_memory ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,NULL,0,NULL,?8,?8)"
        ),
        params![
            id,
            bot_id,
            new.scope,
            new.kind,
            new.status,
            clean(new.text.trim()),
            to_json(&sources)?,
            now,
        ],
    )?;
    get(conn, &id)
}

pub fn get(conn: &Connection, id: &str) -> Result<MemoryEntry> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bot_memory WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    finish(raw.ok_or_else(|| BotsError::not_found("memory", id))?)
}

/// Every entry of a bot, newest first, tombstones included.
pub fn list(conn: &Connection, bot_id: &str) -> Result<Vec<MemoryEntry>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bot_memory WHERE bot_id = ?1 ORDER BY created_at_ms DESC, id"
    ))?;
    let rows = stmt.query_map([bot_id], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Entries that are in force: not superseded and not deleted.
pub fn active(conn: &Connection, bot_id: &str) -> Result<Vec<MemoryEntry>> {
    Ok(list(conn, bot_id)?
        .into_iter()
        .filter(|e| e.superseded_by.is_none() && e.deleted_at_ms.is_none())
        .collect())
}

fn require_active(entry: &MemoryEntry) -> Result<()> {
    if entry.deleted_at_ms.is_some() {
        return Err(BotsError::Conflict(format!(
            "memory {} was deleted",
            entry.id
        )));
    }
    if let Some(next) = &entry.superseded_by {
        return Err(BotsError::Conflict(format!(
            "memory {} was already replaced by {next}",
            entry.id
        )));
    }
    Ok(())
}

/// Replace an entry with a corrected one. Returns the new entry.
pub fn supersede(
    conn: &Connection,
    bot_id: &str,
    id: &str,
    replacement: &NewMemory,
) -> Result<MemoryEntry> {
    let old = get(conn, id)?;
    if old.bot_id != bot_id {
        return Err(BotsError::not_found("memory", id));
    }
    require_active(&old)?;
    let new = add(conn, bot_id, replacement)?;
    conn.execute(
        "UPDATE bot_memory SET superseded_by = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, new.id, now_ms()],
    )?;
    Ok(new)
}

/// Mark an entry as disputed (kept, but shown and used as uncertain).
pub fn set_disputed(conn: &Connection, bot_id: &str, id: &str, disputed: bool) -> Result<()> {
    let entry = get(conn, id)?;
    if entry.bot_id != bot_id {
        return Err(BotsError::not_found("memory", id));
    }
    require_active(&entry)?;
    conn.execute(
        "UPDATE bot_memory SET disputed = ?2, updated_at_ms = ?3 WHERE id = ?1",
        params![id, disputed, now_ms()],
    )?;
    Ok(())
}

/// Delete an entry's content and keep a tombstone.
pub fn delete(conn: &Connection, bot_id: &str, id: &str) -> Result<()> {
    let entry = get(conn, id)?;
    if entry.bot_id != bot_id {
        return Err(BotsError::not_found("memory", id));
    }
    let now = now_ms();
    conn.execute(
        "UPDATE bot_memory SET text = '', sources_json = '[]', deleted_at_ms = ?2, \
         updated_at_ms = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use crate::store::bots;

    fn note(text: &str) -> NewMemory {
        NewMemory {
            scope: "project".into(),
            kind: "fact".into(),
            status: "verified_observation".into(),
            text: text.into(),
            sources: vec![serde_json::json!({"task": "task_1"})],
        }
    }

    #[test]
    fn correct_supersedes_and_delete_leaves_a_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let first = add(&conn, &bot.id, &note("Tests run with cargo test")).unwrap();
        let second =
            supersede(&conn, &bot.id, &first.id, &note("Tests run with make test")).unwrap();
        assert!(supersede(&conn, &bot.id, &first.id, &note("again")).is_err());
        let active_now = active(&conn, &bot.id).unwrap();
        assert_eq!(active_now.len(), 1);
        assert_eq!(active_now[0].id, second.id);
        delete(&conn, &bot.id, &second.id).unwrap();
        assert!(active(&conn, &bot.id).unwrap().is_empty());
        let tomb = get(&conn, &second.id).unwrap();
        assert!(tomb.text.is_empty() && tomb.sources.is_empty());
        assert!(tomb.deleted_at_ms.is_some());
    }

    #[test]
    fn rejects_unknown_status() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = bots::create(&conn, &crate::testutil::new_bot(dir.path())).unwrap();
        let mut bad = note("x");
        bad.status = "certain".into();
        assert!(add(&conn, &bot.id, &bad).is_err());
    }
}
