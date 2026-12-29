//! The schema, as numbered migrations.
//!
//! Migrations are append-only: once a build has shipped, its migrations are never edited, only
//! followed by new ones. Each runs in its own `BEGIN IMMEDIATE` transaction together with the
//! bump of `PRAGMA user_version`, so a crash mid-migration leaves the previous version intact and
//! two processes opening a fresh file at the same moment cannot both apply the same step.
//!
//! `PRAGMA application_id` marks the file as ours. A SQLite file with another id, or with tables
//! and no id, is refused instead of being migrated over.
//!
//! # Limits
//!
//! - There are no down-migrations. A database is never taken back to an older schema.
//! - A database written by a newer build is refused outright, even for reading.

use crate::error::StoreError;
use crate::store::{BUSY_TIMEOUT_MS, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::time::Duration;

/// `PRAGMA application_id` of a Recodeing database: the ASCII bytes `RCOD`.
pub const APPLICATION_ID: i32 = 0x5243_4F44;

/// The schema version this build reads and writes: the number of the last migration.
pub const SCHEMA_VERSION: i64 = 8;

/// One migration that has been applied to a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedMigration {
    /// The schema version it brought the database to.
    pub version: i64,
    /// What it added, in a few words.
    pub name: String,
    /// When it ran, in milliseconds since the Unix epoch.
    pub applied_ms: u64,
}

pub(crate) struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "takes, tags, messages, bounce points",
        sql: r#"
CREATE TABLE takes (
    id                   TEXT PRIMARY KEY NOT NULL,
    title                TEXT,
    cwd                  TEXT NOT NULL,
    project_root         TEXT NOT NULL,
    gain                 TEXT NOT NULL CHECK (gain IN ('clean', 'warm', 'hot', 'overdrive')),
    model                TEXT NOT NULL,
    kind                 TEXT NOT NULL
                         CHECK (kind IN ('main', 'alt', 'splice', 'overdub', 'crosstalk')),
    -- Not a foreign key: an imported take may name a parent that lives in another database.
    parent_id            TEXT,
    parent_message_id    TEXT,
    pinned               INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    shelved              INTEGER NOT NULL DEFAULT 0 CHECK (shelved IN (0, 1)),
    hold_kind            TEXT CHECK (hold_kind IN ('time', 'activity')),
    hold_until_ms        INTEGER,
    share                TEXT NOT NULL DEFAULT 'private'
                         CHECK (share IN ('private', 'studio', 'link')),
    state                TEXT NOT NULL DEFAULT 'idle'
                         CHECK (state IN ('idle', 'running', 'waiting', 'error')),
    created_ms           INTEGER NOT NULL,
    updated_ms           INTEGER NOT NULL,
    message_count        INTEGER NOT NULL DEFAULT 0,
    -- Running totals. NULL means no request has reported the figure; it is never stored as 0.
    input_tokens         INTEGER,
    output_tokens        INTEGER,
    cache_read_tokens    INTEGER,
    cache_write_tokens   INTEGER,
    reasoning_tokens     INTEGER,
    known_cost_micro_usd INTEGER,
    -- Requests whose cost is not known. A count of things seen, so 0 here really is zero.
    unpriced_calls       INTEGER NOT NULL DEFAULT 0,
    CHECK ((kind IS 'main') = (parent_id IS NULL)),
    CHECK ((hold_kind IS 'time') = (hold_until_ms IS NOT NULL))
) STRICT;

CREATE INDEX takes_by_recency ON takes (pinned DESC, updated_ms DESC);
CREATE INDEX takes_by_parent ON takes (parent_id) WHERE parent_id IS NOT NULL;

CREATE TABLE take_tags (
    take_id TEXT NOT NULL REFERENCES takes (id),
    tag     TEXT NOT NULL,
    PRIMARY KEY (take_id, tag)
) STRICT, WITHOUT ROWID;

CREATE INDEX take_tags_by_tag ON take_tags (tag, take_id);

CREATE TABLE messages (
    take_id    TEXT NOT NULL REFERENCES takes (id),
    seq        INTEGER NOT NULL CHECK (seq >= 1),
    id         TEXT NOT NULL,
    role       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    -- The whole recode_core::Message as JSON, exactly as it was given.
    body       TEXT NOT NULL,
    PRIMARY KEY (take_id, seq),
    UNIQUE (take_id, id)
) STRICT;

CREATE TRIGGER messages_are_never_changed BEFORE UPDATE ON messages
BEGIN
    SELECT RAISE(ABORT, 'messages are append-only');
END;

CREATE TRIGGER messages_are_never_deleted BEFORE DELETE ON messages
BEGIN
    SELECT RAISE(ABORT, 'messages are append-only');
END;

-- From message `from_seq` on, the model's context starts with the summary at `summary_seq`.
CREATE TABLE bounces (
    take_id       TEXT NOT NULL REFERENCES takes (id),
    n             INTEGER NOT NULL CHECK (n >= 1),
    from_seq      INTEGER NOT NULL CHECK (from_seq >= 1),
    summary_seq   INTEGER NOT NULL,
    created_ms    INTEGER NOT NULL,
    before_tokens INTEGER,
    after_tokens  INTEGER,
    PRIMARY KEY (take_id, n),
    FOREIGN KEY (take_id, summary_seq) REFERENCES messages (take_id, seq),
    CHECK (from_seq <= summary_seq)
) STRICT;

CREATE TRIGGER bounces_are_never_changed BEFORE UPDATE ON bounces
BEGIN
    SELECT RAISE(ABORT, 'bounce points are append-only');
END;

CREATE TRIGGER bounces_are_never_deleted BEFORE DELETE ON bounces
BEGIN
    SELECT RAISE(ABORT, 'bounce points are append-only');
END;
"#,
    },
    Migration {
        version: 2,
        name: "full-text index",
        sql: r#"
-- One row per indexed text. `id` is also the rowid of the matching row in `search`.
-- `seq` 0 is the take's title; any other value is the message with that sequence number.
CREATE TABLE search_docs (
    id      INTEGER PRIMARY KEY,
    take_id TEXT NOT NULL REFERENCES takes (id),
    seq     INTEGER NOT NULL CHECK (seq >= 0),
    UNIQUE (take_id, seq)
) STRICT;

CREATE VIRTUAL TABLE search USING fts5 (
    title,
    body,
    tokenize = 'unicode61 remove_diacritics 2'
);
"#,
    },
    Migration {
        version: 3,
        name: "run journal",
        sql: r#"
CREATE TABLE runs (
    id            TEXT PRIMARY KEY NOT NULL,
    take_id       TEXT NOT NULL REFERENCES takes (id),
    seq           INTEGER NOT NULL CHECK (seq >= 1),
    -- The open store that started the run. See the owner lock in store.rs.
    owner         TEXT NOT NULL,
    state         TEXT NOT NULL
                  CHECK (state IN ('running', 'finished', 'failed', 'interrupted')),
    stop          TEXT,
    error_code    TEXT,
    error_message TEXT,
    started_ms    INTEGER NOT NULL,
    ended_ms      INTEGER,
    UNIQUE (take_id, seq),
    CHECK ((state IS 'running') = (ended_ms IS NULL))
) STRICT;

CREATE INDEX runs_running ON runs (take_id) WHERE state = 'running';

CREATE TABLE model_calls (
    id                 INTEGER PRIMARY KEY,
    run_id             TEXT NOT NULL REFERENCES runs (id),
    take_id            TEXT NOT NULL REFERENCES takes (id),
    step               INTEGER NOT NULL CHECK (step >= 1),
    owner              TEXT NOT NULL,
    channel            TEXT NOT NULL,
    model              TEXT NOT NULL,
    request_hash       TEXT NOT NULL,
    state              TEXT NOT NULL CHECK (state IN ('sent', 'completed', 'failed', 'lost')),
    sent_ms            INTEGER NOT NULL,
    ended_ms           INTEGER,
    served_by          TEXT,
    stop               TEXT,
    input_tokens       INTEGER,
    output_tokens      INTEGER,
    cache_read_tokens  INTEGER,
    cache_write_tokens INTEGER,
    reasoning_tokens   INTEGER,
    cost_micro_usd     INTEGER,
    message_id         TEXT,
    error_code         TEXT,
    error_message      TEXT,
    retryable          INTEGER CHECK (retryable IN (0, 1)),
    UNIQUE (run_id, step),
    CHECK ((state IS 'sent') = (ended_ms IS NULL))
) STRICT;

CREATE INDEX model_calls_sent ON model_calls (owner) WHERE state = 'sent';
CREATE INDEX model_calls_by_take ON model_calls (take_id, id);
CREATE INDEX model_calls_by_hash ON model_calls (take_id, request_hash);

CREATE TABLE tool_calls (
    run_id      TEXT NOT NULL REFERENCES runs (id),
    call_id     TEXT NOT NULL,
    take_id     TEXT NOT NULL REFERENCES takes (id),
    seq         INTEGER NOT NULL CHECK (seq >= 1),
    tool        TEXT NOT NULL,
    input_hash  TEXT NOT NULL,
    effect      TEXT NOT NULL
                CHECK (effect IN ('read_only', 'idempotent_effect', 'non_idempotent_effect')),
    intent_ms   INTEGER NOT NULL,
    -- NULL until the call has a result or a resolution.
    outcome     TEXT CHECK (outcome IN ('ok', 'error', 'retry', 'applied', 'failed')),
    output_hash TEXT,
    duration_ms INTEGER,
    ended_ms    INTEGER,
    PRIMARY KEY (run_id, call_id),
    UNIQUE (run_id, seq),
    CHECK ((outcome IS NULL) = (ended_ms IS NULL))
) STRICT;

CREATE INDEX tool_calls_open ON tool_calls (take_id) WHERE outcome IS NULL;
"#,
    },
    Migration {
        version: 4,
        name: "key-value settings",
        sql: r#"
CREATE TABLE kv (
    key        TEXT PRIMARY KEY NOT NULL,
    value      TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
"#,
    },
    Migration {
        version: 5,
        name: "takes project updated index",
        sql: r#"
CREATE INDEX IF NOT EXISTS idx_takes_project_updated ON takes (project_root, updated_ms);
"#,
    },
    Migration {
        version: 6,
        name: "spend claims",
        sql: r#"
CREATE TABLE spend_claims (
    id                   INTEGER PRIMARY KEY,
    take_id              TEXT NOT NULL REFERENCES takes (id),
    owner                TEXT NOT NULL,
    journaled            INTEGER NOT NULL CHECK (journaled IN (0, 1)),
    worst_case_micro_usd INTEGER NOT NULL CHECK (worst_case_micro_usd >= 0),
    state                TEXT NOT NULL CHECK (state IN ('open', 'settled')),
    cost_micro_usd       INTEGER CHECK (cost_micro_usd >= 0),
    opened_ms            INTEGER NOT NULL,
    settled_ms           INTEGER,
    CHECK ((state IS 'open') = (settled_ms IS NULL)),
    CHECK (state IS 'settled' OR cost_micro_usd IS NULL)
) STRICT;

CREATE INDEX spend_claims_by_take ON spend_claims (take_id, state);
CREATE INDEX spend_claims_open ON spend_claims (owner) WHERE state = 'open';
"#,
    },
    Migration {
        version: 7,
        name: "walk away runs and append-only audit log",
        sql: r#"
CREATE TABLE walkaway_runs (
    id                           TEXT PRIMARY KEY NOT NULL,
    batch_id                     TEXT,
    race_id                      TEXT,
    take_id                      TEXT,
    project_root                 TEXT NOT NULL,
    title                        TEXT NOT NULL,
    prompt                       TEXT NOT NULL,
    provider                     TEXT NOT NULL,
    model                        TEXT NOT NULL,
    branch                       TEXT NOT NULL,
    worktree_path                TEXT NOT NULL,
    base_commit                  TEXT,
    isolated_worktree            INTEGER NOT NULL DEFAULT 1 CHECK (isolated_worktree IN (0, 1)),
    state                        TEXT NOT NULL
                                 CHECK (state IN ('RUNNING', 'FUSE_BLOWN', 'RESUMED', 'COMPLETED', 'FAILED', 'CANCELLED')),
    spend_cap_micro_usd          INTEGER NOT NULL CHECK (spend_cap_micro_usd > 0),
    spent_micro_usd              INTEGER CHECK (spent_micro_usd >= 0),
    in_flight_estimate_micro_usd INTEGER NOT NULL DEFAULT 0 CHECK (in_flight_estimate_micro_usd >= 0),
    egress_profile               TEXT NOT NULL,
    egress_allowlist_json        TEXT NOT NULL DEFAULT '[]',
    egress_allowed               INTEGER NOT NULL DEFAULT 0 CHECK (egress_allowed >= 0),
    egress_blocked               INTEGER NOT NULL DEFAULT 0 CHECK (egress_blocked >= 0),
    gate_blocked                 INTEGER NOT NULL DEFAULT 0 CHECK (gate_blocked >= 0),
    last_tool_call               TEXT,
    checkpoint_json              TEXT,
    proof_card_json              TEXT,
    race_json                    TEXT,
    error_message                TEXT,
    archived                     INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    created_ms                   INTEGER NOT NULL,
    updated_ms                   INTEGER NOT NULL
) STRICT;

CREATE INDEX walkaway_runs_by_project ON walkaway_runs (project_root, archived, updated_ms DESC);

CREATE TABLE walkaway_events (
    run_id     TEXT NOT NULL REFERENCES walkaway_runs (id),
    seq        INTEGER NOT NULL CHECK (seq >= 1),
    kind       TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    payload    TEXT NOT NULL,
    PRIMARY KEY (run_id, seq)
) STRICT;

CREATE TRIGGER walkaway_events_are_never_changed BEFORE UPDATE ON walkaway_events
BEGIN
    SELECT RAISE(ABORT, 'walkaway events are append-only');
END;

CREATE TRIGGER walkaway_events_are_never_deleted BEFORE DELETE ON walkaway_events
BEGIN
    SELECT RAISE(ABORT, 'walkaway events are append-only');
END;
"#,
    },
    Migration {
        version: 8,
        name: "turn-scoped background helper reports",
        sql: r#"
CREATE TABLE background_helpers (
    run_id          TEXT NOT NULL,
    call_id         TEXT NOT NULL,
    number          INTEGER NOT NULL CHECK (number > 0),
    state           TEXT NOT NULL CHECK (state IN ('running','completed','failed','stopped','lost')),
    pending_report  TEXT,
    delivered_seq   INTEGER CHECK (delivered_seq > 0),
    PRIMARY KEY (run_id, call_id),
    UNIQUE (run_id, number),
    FOREIGN KEY (run_id, call_id) REFERENCES tool_calls (run_id, call_id),
    CHECK ((state IN ('running','lost') AND pending_report IS NULL AND delivered_seq IS NULL)
        OR (state IN ('completed','failed') AND pending_report IS NOT NULL AND delivered_seq IS NULL)
        OR (state <> 'running' AND pending_report IS NULL AND delivered_seq IS NOT NULL))
) STRICT;
"#,
    },
];

const MIGRATIONS_TABLE: &str = "
CREATE TABLE IF NOT EXISTS migrations (
    version    INTEGER PRIMARY KEY,
    name       TEXT NOT NULL,
    applied_ms INTEGER NOT NULL
) STRICT;";

/// `(application_id, user_version)`.
fn identity(conn: &Connection, label: &str) -> Result<(i32, i64)> {
    let read = || -> rusqlite::Result<(i32, i64)> {
        let app_id = conn.query_row("PRAGMA application_id", [], |row| row.get(0))?;
        let version = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok((app_id, version))
    };
    read().map_err(|error| match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::NotADatabase) => StoreError::NotAStore {
            path: label.to_string(),
        },
        _ => error.into(),
    })
}

/// Refuse a file that is not ours or that a newer build wrote. Returns the current version.
fn verify(conn: &Connection, label: &str, supported: i64) -> Result<i64> {
    let (app_id, version) = identity(conn, label)?;
    if app_id == APPLICATION_ID {
        if version > supported {
            return Err(StoreError::NewerSchema {
                found: version,
                supported,
            });
        }
        return Ok(version);
    }
    // A brand-new file has no id, no version and no tables. Anything else belongs to someone.
    let objects: i64 =
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))?;
    if app_id == 0 && version == 0 && objects == 0 {
        return Ok(0);
    }
    Err(StoreError::NotAStore {
        path: label.to_string(),
    })
}

/// Switch a file-backed database to WAL. The setting is stored in the file, so this is a no-op
/// for every open after the first.
fn enable_wal(conn: &Connection, label: &str) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    if mode.eq_ignore_ascii_case("wal") || mode.eq_ignore_ascii_case("memory") {
        return Ok(());
    }
    // Changing the journal mode needs the file to itself for a moment, and SQLite does not always
    // run the busy handler for it. Wait and try again while another process is in the way.
    let deadline = std::time::Instant::now() + Duration::from_millis(BUSY_TIMEOUT_MS);
    loop {
        let attempt: rusqlite::Result<String> =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0));
        match attempt.map_err(StoreError::from) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => {
                return Err(StoreError::Io {
                    path: label.to_string(),
                    message: format!(
                        "the file system does not support write-ahead logging (journal mode stayed `{mode}`)"
                    ),
                });
            }
            Err(StoreError::Busy) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Apply every migration up to `target` that the database has not seen yet.
pub(crate) fn migrate_to(
    conn: &mut Connection,
    label: &str,
    target: i64,
    now_ms: u64,
) -> Result<()> {
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Checked again under the write lock: another process may have migrated in between.
        let version = verify(&tx, label, SCHEMA_VERSION)?;
        if version >= target {
            return Ok(());
        }
        let next = MIGRATIONS
            .iter()
            .find(|migration| migration.version == version + 1)
            .ok_or_else(|| {
                StoreError::Corrupt(format!(
                    "no migration leads on from schema version {version}"
                ))
            })?;
        tx.execute_batch(MIGRATIONS_TABLE)?;
        tx.execute_batch(next.sql)?;
        tx.execute(
            "INSERT INTO migrations (version, name, applied_ms) VALUES (?1, ?2, ?3)",
            rusqlite::params![next.version, next.name, now_ms],
        )?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", next.version)?;
        tx.commit()?;
    }
}

/// Make a freshly opened connection ready: check the file is ours, set the pragmas, migrate.
pub(crate) fn prepare(conn: &mut Connection, label: &str, now_ms: u64) -> Result<()> {
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    // Before anything is changed: is this file ours, and can this build read it? The check reads
    // three things (id, version, whether there are tables). They are read in one transaction so
    // they describe one moment: without it, another process finishing its first migration in
    // between could make a brand-new file look like a foreign one.
    let version = {
        let snapshot = conn.unchecked_transaction()?;
        verify(&snapshot, label, SCHEMA_VERSION)?
    };
    enable_wal(conn, label)?;
    // FULL: every commit is synced before it returns, so a `sent` row survives a crash of the
    // process or of the operating system, and the request it announces is never forgotten.
    // NORMAL would only survive a process crash. A few writes that nothing outside the database
    // depends on ask for NORMAL and are synced by the next FULL commit: see `flush::Flush`.
    //
    // Limit: on macOS a sync hands the data to the drive but does not make the drive flush its
    // own cache (that takes `PRAGMA fullfsync`, which is off here and slows every commit). A
    // power cut at the wrong moment can still lose the last commits on that platform.
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "journal_size_limit", 67_108_864)?;
    conn.pragma_update(None, "cache_size", -16_384)?;
    if version == SCHEMA_VERSION {
        // Up to date already. Opening must not queue for the write lock when there is nothing
        // to write.
        return Ok(());
    }
    migrate_to(conn, label, SCHEMA_VERSION, now_ms)
}

/// The migrations recorded in the database, oldest first.
pub(crate) fn applied(conn: &Connection) -> Result<Vec<AppliedMigration>> {
    let mut statement =
        conn.prepare("SELECT version, name, applied_ms FROM migrations ORDER BY version")?;
    let rows = statement.query_map([], |row| {
        Ok(AppliedMigration {
            version: row.get(0)?,
            name: row.get(1)?,
            applied_ms: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// `PRAGMA user_version`.
pub(crate) fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    fn tables(conn: &Connection) -> Vec<String> {
        let mut statement = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type IN ('table', 'trigger') \
                 AND name NOT LIKE 'search_%' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap()
    }

    #[test]
    fn versions_are_numbered_from_one_without_gaps() {
        for (index, migration) in MIGRATIONS.iter().enumerate() {
            assert_eq!(migration.version, index as i64 + 1, "{}", migration.name);
            assert!(!migration.name.is_empty());
        }
        assert_eq!(MIGRATIONS.last().unwrap().version, SCHEMA_VERSION);
    }

    #[test]
    fn an_empty_database_gets_every_migration() {
        let mut conn = fresh();
        prepare(&mut conn, ":memory:", 1_000).unwrap();
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION);
        let app_id: i32 = conn
            .query_row("PRAGMA application_id", [], |row| row.get(0))
            .unwrap();
        assert_eq!(app_id, APPLICATION_ID);

        let applied = applied(&conn).unwrap();
        assert_eq!(applied.len(), MIGRATIONS.len());
        for (row, migration) in applied.iter().zip(MIGRATIONS) {
            assert_eq!(row.version, migration.version);
            assert_eq!(row.name, migration.name);
            assert_eq!(row.applied_ms, 1_000);
        }
        assert_eq!(
            tables(&conn),
            [
                "background_helpers",
                "bounces",
                "bounces_are_never_changed",
                "bounces_are_never_deleted",
                "kv",
                "messages",
                "messages_are_never_changed",
                "messages_are_never_deleted",
                "migrations",
                "model_calls",
                "runs",
                "search",
                "spend_claims",
                "take_tags",
                "takes",
                "tool_calls",
                "walkaway_events",
                "walkaway_events_are_never_changed",
                "walkaway_events_are_never_deleted",
                "walkaway_runs",
            ]
        );
        let foreign_keys: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .unwrap();
        assert_eq!(foreign_keys, 1);
    }

    #[test]
    fn migrating_twice_changes_nothing() {
        let mut conn = fresh();
        prepare(&mut conn, ":memory:", 1_000).unwrap();
        prepare(&mut conn, ":memory:", 2_000).unwrap();
        let applied = applied(&conn).unwrap();
        assert_eq!(applied.len(), MIGRATIONS.len());
        assert!(applied.iter().all(|row| row.applied_ms == 1_000));
    }

    #[test]
    fn an_older_database_is_brought_forward_and_keeps_its_rows() {
        let mut conn = fresh();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_to(&mut conn, ":memory:", 1, 1_000).unwrap();
        assert_eq!(version(&conn).unwrap(), 1);
        assert!(!tables(&conn).contains(&"runs".to_string()));
        conn.execute(
            "INSERT INTO takes (id, cwd, project_root, gain, model, kind, created_ms, updated_ms) \
             VALUES ('tk_old', '/w', '/w', 'warm', 'mock/m', 'main', 5, 5)",
            [],
        )
        .unwrap();

        prepare(&mut conn, ":memory:", 2_000).unwrap();
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION);
        let applied = applied(&conn).unwrap();
        assert_eq!(applied[0].applied_ms, 1_000);
        assert_eq!(applied[1].applied_ms, 2_000);
        let kept: i64 = conn
            .query_row(
                "SELECT count(*) FROM takes WHERE id = 'tk_old'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kept, 1);
    }

    #[test]
    fn a_newer_database_is_refused_and_left_alone() {
        let mut conn = fresh();
        prepare(&mut conn, ":memory:", 1_000).unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 3)
            .unwrap();
        let error = prepare(&mut conn, "future.db", 2_000).unwrap_err();
        match error {
            StoreError::NewerSchema { found, supported } => {
                assert_eq!(found, SCHEMA_VERSION + 3);
                assert_eq!(supported, SCHEMA_VERSION);
            }
            other => panic!("expected NewerSchema, got {other:?}"),
        }
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION + 3);
    }

    #[test]
    fn a_foreign_database_is_refused_and_left_alone() {
        let mut conn = fresh();
        conn.execute_batch("CREATE TABLE notes (body TEXT);")
            .unwrap();
        let error = prepare(&mut conn, "notes.db", 1_000).unwrap_err();
        assert!(matches!(error, StoreError::NotAStore { .. }), "{error:?}");
        assert_eq!(tables(&conn), ["notes"]);

        let mut other = fresh();
        other.pragma_update(None, "application_id", 42).unwrap();
        let error = prepare(&mut other, "other.db", 1_000).unwrap_err();
        assert!(matches!(error, StoreError::NotAStore { .. }), "{error:?}");
    }

    #[test]
    fn a_failed_migration_rolls_back_whole() {
        let mut conn = fresh();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_to(&mut conn, ":memory:", 2, 1_000).unwrap();
        // Occupy a name migration 3 needs, so it fails part-way through.
        conn.execute_batch("CREATE TABLE tool_calls (x TEXT);")
            .unwrap();
        let error = migrate_to(&mut conn, ":memory:", SCHEMA_VERSION, 2_000).unwrap_err();
        assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
        assert_eq!(version(&conn).unwrap(), 2);
        // `runs` is created before `tool_calls` in migration 3 and must be gone again.
        assert!(!tables(&conn).contains(&"runs".to_string()));
        assert_eq!(applied(&conn).unwrap().len(), 2);
    }

    #[test]
    fn stored_messages_and_bounces_cannot_be_changed_or_deleted() {
        let mut conn = fresh();
        prepare(&mut conn, ":memory:", 1_000).unwrap();
        conn.execute_batch(
            "INSERT INTO takes (id, cwd, project_root, gain, model, kind, created_ms, updated_ms) \
               VALUES ('tk_a', '/w', '/w', 'warm', 'mock/m', 'main', 1, 1); \
             INSERT INTO messages (take_id, seq, id, role, kind, created_ms, body) \
               VALUES ('tk_a', 1, 'msg_a', 'user', 'normal', 1, '{}'); \
             INSERT INTO bounces (take_id, n, from_seq, summary_seq, created_ms) \
               VALUES ('tk_a', 1, 1, 1, 1);",
        )
        .unwrap();
        for statement in [
            "UPDATE messages SET body = '{\"x\":1}'",
            "DELETE FROM messages",
            "UPDATE bounces SET from_seq = 1",
            "DELETE FROM bounces",
        ] {
            let error = conn.execute(statement, []).unwrap_err().to_string();
            assert!(error.contains("append-only"), "{statement}: {error}");
        }
    }
}
