//! The pressings database: `<data>/pressings/pressings.db`.
//!
//! Same conventions as `recode.db` and `bots.db`: WAL, `synchronous=FULL`, foreign keys, an
//! `application_id`, numbered migrations in `user_version`, and refusal of a file a newer build
//! wrote. A file of its own, so `recode.db` keeps its version and Pressings can be backed up or
//! removed alone. Several processes write it (the CLI, the MCP server, the agent, the server),
//! so every connection waits up to five seconds for a lock.

use crate::PressError;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

/// `PRAGMA application_id` of a pressings database: the ASCII bytes `RPRS`.
pub const APPLICATION_ID: i32 = 0x5250_5253;
/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 1;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const MIGRATION_1: &str = r#"
CREATE TABLE pressings (
    id TEXT PRIMARY KEY NOT NULL, title TEXT NOT NULL, icon TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL, live_version INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL,
    delete_requested_by TEXT, deleted_at_ms INTEGER);
CREATE TABLE versions (
    pressing_id TEXT NOT NULL REFERENCES pressings(id), number INTEGER NOT NULL,
    label TEXT NOT NULL DEFAULT '', author TEXT NOT NULL, created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (pressing_id, number));
CREATE TABLE version_files (
    pressing_id TEXT NOT NULL, number INTEGER NOT NULL, path TEXT NOT NULL,
    sha256 TEXT NOT NULL, size INTEGER NOT NULL, media_type TEXT NOT NULL,
    PRIMARY KEY (pressing_id, number, path),
    FOREIGN KEY (pressing_id, number) REFERENCES versions(pressing_id, number));
CREATE INDEX version_files_by_blob ON version_files(sha256);
"#;

const MIGRATIONS: &[(i64, &str)] = &[(1, MIGRATION_1)];

/// Open (creating if needed) and migrate the database at `path`.
pub(crate) fn open(path: &Path) -> Result<Connection, PressError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<(), PressError> {
    let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let tables: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
        [],
        |r| r.get(0),
    )?;
    if app_id != APPLICATION_ID && (app_id != 0 || tables > 0) {
        return Err(PressError::NotPressings);
    }
    if version > SCHEMA_VERSION {
        return Err(PressError::Newer { found: version });
    }
    for (target, sql) in MIGRATIONS.iter().filter(|(v, _)| *v > version) {
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", target)?;
        tx.commit()?;
    }
    Ok(())
}
