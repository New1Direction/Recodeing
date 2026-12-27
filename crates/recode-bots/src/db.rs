//! The bots database: `<data>/bots/bots.db`.
//!
//! Same conventions as `recode.db`: WAL, `synchronous=FULL`, foreign keys, an `application_id`,
//! numbered migrations in `user_version`, and refusal of a file a newer build wrote. It is a
//! separate file so that `recode.db` keeps its schema version and older builds can still open it.

use crate::error::{BotsError, Result};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// `PRAGMA application_id` of a bots database: the ASCII bytes `RBOT`.
pub const APPLICATION_ID: i32 = 0x5242_4F54;
/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 5;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const MIGRATION_1: &str = r#"
CREATE TABLE controller_lease (
    id            INTEGER PRIMARY KEY CHECK (id = 1),
    owner         TEXT NOT NULL,
    epoch         INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL
);

CREATE TABLE bots (
    id               TEXT PRIMARY KEY NOT NULL,
    name             TEXT NOT NULL,
    description      TEXT NOT NULL DEFAULT '',
    owner            TEXT NOT NULL,
    responsibility   TEXT NOT NULL,
    project_path     TEXT NOT NULL,
    repos_json       TEXT NOT NULL DEFAULT '[]',
    instructions     TEXT NOT NULL DEFAULT '',
    success_criteria TEXT NOT NULL DEFAULT '',
    verify_command   TEXT NOT NULL DEFAULT '',
    base_branch      TEXT NOT NULL DEFAULT 'main',
    model_json       TEXT NOT NULL,
    policy_json      TEXT NOT NULL,
    limits_json      TEXT NOT NULL,
    state            TEXT NOT NULL CHECK (state IN ('active', 'paused', 'archived')),
    lead_cursor      INTEGER NOT NULL DEFAULT 0,
    created_at_ms    INTEGER NOT NULL,
    updated_at_ms    INTEGER NOT NULL
);

CREATE TABLE bot_events (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    bot_id        TEXT NOT NULL REFERENCES bots(id),
    task_id       TEXT,
    kind          TEXT NOT NULL,
    actor         TEXT NOT NULL,
    text          TEXT NOT NULL DEFAULT '',
    data_json     TEXT NOT NULL DEFAULT '{}',
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX bot_events_by_bot ON bot_events(bot_id, seq);

CREATE TABLE bot_tasks (
    id                 TEXT PRIMARY KEY NOT NULL,
    bot_id             TEXT NOT NULL REFERENCES bots(id),
    key                TEXT,
    kind               TEXT NOT NULL CHECK (kind IN ('change', 'integration')),
    origin             TEXT NOT NULL,
    title              TEXT NOT NULL,
    objective          TEXT NOT NULL,
    acceptance_json    TEXT NOT NULL DEFAULT '[]',
    context            TEXT NOT NULL DEFAULT '',
    evidence_json      TEXT NOT NULL DEFAULT '[]',
    write_scope_json   TEXT NOT NULL DEFAULT '[]',
    depends_json       TEXT NOT NULL DEFAULT '[]',
    inputs_json        TEXT NOT NULL DEFAULT '[]',
    state              TEXT NOT NULL,
    outcomes_json      TEXT NOT NULL DEFAULT '{}',
    base_commit        TEXT,
    branch             TEXT,
    head_commit        TEXT,
    patch_sha256       TEXT,
    changed_files_json TEXT NOT NULL DEFAULT '[]',
    attempt            INTEGER NOT NULL DEFAULT 0,
    max_attempts       INTEGER NOT NULL,
    max_requests       INTEGER NOT NULL,
    max_runtime_ms     INTEGER NOT NULL,
    next_attempt_at_ms INTEGER,
    failure            TEXT,
    correlation        TEXT,
    created_at_ms      INTEGER NOT NULL,
    updated_at_ms      INTEGER NOT NULL
);
CREATE UNIQUE INDEX bot_tasks_by_key ON bot_tasks(bot_id, key) WHERE key IS NOT NULL;
CREATE INDEX bot_tasks_by_state ON bot_tasks(bot_id, state);

CREATE TABLE bot_runs (
    id                TEXT PRIMARY KEY NOT NULL,
    bot_id            TEXT NOT NULL REFERENCES bots(id),
    task_id           TEXT,
    kind              TEXT NOT NULL CHECK (kind IN ('lead', 'worker', 'verify')),
    attempt           INTEGER NOT NULL DEFAULT 1,
    dir               TEXT NOT NULL,
    pid               INTEGER,
    state             TEXT NOT NULL
                      CHECK (state IN ('starting', 'running', 'exited', 'lost', 'cancelled')),
    exit_code         INTEGER,
    epoch             INTEGER NOT NULL,
    cursor            INTEGER NOT NULL DEFAULT 0,
    reserved_requests INTEGER NOT NULL DEFAULT 0,
    used_requests     INTEGER,
    usage_json        TEXT NOT NULL DEFAULT '{}',
    deadline_at_ms    INTEGER NOT NULL,
    started_at_ms     INTEGER NOT NULL,
    heartbeat_at_ms   INTEGER NOT NULL,
    ended_at_ms       INTEGER,
    note              TEXT
);
CREATE INDEX bot_runs_by_state ON bot_runs(state);
CREATE INDEX bot_runs_by_bot ON bot_runs(bot_id, started_at_ms);

CREATE TABLE bot_artifacts (
    id            TEXT PRIMARY KEY NOT NULL,
    bot_id        TEXT NOT NULL REFERENCES bots(id),
    task_id       TEXT,
    run_id        TEXT,
    kind          TEXT NOT NULL,
    label         TEXT NOT NULL,
    path          TEXT NOT NULL,
    sha256        TEXT NOT NULL,
    bytes         INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX bot_artifacts_by_task ON bot_artifacts(task_id);

CREATE TABLE bot_inbox (
    id                TEXT PRIMARY KEY NOT NULL,
    bot_id            TEXT NOT NULL REFERENCES bots(id),
    task_id           TEXT,
    kind              TEXT NOT NULL,
    state             TEXT NOT NULL,
    title             TEXT NOT NULL,
    why               TEXT NOT NULL DEFAULT '',
    recommendation    TEXT NOT NULL DEFAULT '',
    alternatives_json TEXT NOT NULL DEFAULT '[]',
    target_json       TEXT NOT NULL DEFAULT '{}',
    action_json       TEXT NOT NULL DEFAULT '{}',
    action_hash       TEXT,
    evidence_json     TEXT NOT NULL DEFAULT '{}',
    after_text        TEXT NOT NULL DEFAULT '',
    response_text     TEXT,
    snooze_until_ms   INTEGER,
    created_at_ms     INTEGER NOT NULL,
    resolved_at_ms    INTEGER
);
CREATE INDEX bot_inbox_by_state ON bot_inbox(state);

CREATE TABLE bot_memory (
    id            TEXT PRIMARY KEY NOT NULL,
    bot_id        TEXT NOT NULL REFERENCES bots(id),
    scope         TEXT NOT NULL CHECK (scope IN ('bot', 'project')),
    kind          TEXT NOT NULL,
    status        TEXT NOT NULL
                  CHECK (status IN ('user_instruction', 'verified_observation', 'hypothesis')),
    text          TEXT NOT NULL,
    sources_json  TEXT NOT NULL DEFAULT '[]',
    superseded_by TEXT,
    disputed      INTEGER NOT NULL DEFAULT 0,
    deleted_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX bot_memory_by_bot ON bot_memory(bot_id);

CREATE TABLE bot_operations (
    id            TEXT PRIMARY KEY NOT NULL,
    bot_id        TEXT NOT NULL REFERENCES bots(id),
    task_id       TEXT NOT NULL,
    kind          TEXT NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('requested', 'succeeded', 'failed', 'uncertain')),
    request_json  TEXT NOT NULL DEFAULT '{}',
    result_json   TEXT NOT NULL DEFAULT '{}',
    attempts      INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE UNIQUE INDEX bot_operations_once ON bot_operations(task_id, kind);

CREATE TABLE bot_schedules (
    id             TEXT PRIMARY KEY NOT NULL,
    bot_id         TEXT NOT NULL REFERENCES bots(id),
    label          TEXT NOT NULL,
    spec           TEXT NOT NULL,
    timezone       TEXT NOT NULL,
    catch_up       TEXT NOT NULL CHECK (catch_up IN ('skip', 'run_once')),
    prompt         TEXT NOT NULL,
    paused         INTEGER NOT NULL DEFAULT 0,
    next_at_ms     INTEGER NOT NULL,
    last_run_at_ms INTEGER,
    last_status    TEXT,
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL
);

CREATE TABLE bot_triggers (
    id                TEXT PRIMARY KEY NOT NULL,
    bot_id            TEXT NOT NULL REFERENCES bots(id),
    kind              TEXT NOT NULL CHECK (kind IN ('github_issues', 'github_webhook')),
    config_json       TEXT NOT NULL,
    paused            INTEGER NOT NULL DEFAULT 0,
    poll_every_ms     INTEGER NOT NULL,
    cooldown_ms       INTEGER NOT NULL,
    last_polled_at_ms INTEGER,
    last_fired_at_ms  INTEGER,
    last_status       TEXT,
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL
);

CREATE TABLE bot_deliveries (
    source         TEXT NOT NULL,
    delivery_id    TEXT NOT NULL,
    bot_id         TEXT NOT NULL REFERENCES bots(id),
    trigger_id     TEXT,
    event_seq      INTEGER,
    received_at_ms INTEGER NOT NULL,
    PRIMARY KEY (source, delivery_id)
);
"#;

const MIGRATION_2: &str = r#"
ALTER TABLE bots ADD COLUMN cloud_json TEXT NOT NULL DEFAULT '{}';

ALTER TABLE bot_tasks ADD COLUMN mode TEXT NOT NULL DEFAULT 'change';

ALTER TABLE bot_runs ADD COLUMN backend TEXT NOT NULL DEFAULT 'local';
ALTER TABLE bot_runs ADD COLUMN external_id TEXT;
ALTER TABLE bot_runs ADD COLUMN submission_key TEXT;
ALTER TABLE bot_runs ADD COLUMN cost_micro_usd INTEGER;
ALTER TABLE bot_runs ADD COLUMN preview_url TEXT;
CREATE UNIQUE INDEX bot_runs_by_submission
    ON bot_runs(submission_key) WHERE submission_key IS NOT NULL;

CREATE TABLE bot_releases (
    id                     TEXT PRIMARY KEY NOT NULL,
    bot_id                 TEXT NOT NULL REFERENCES bots(id),
    task_id                TEXT NOT NULL REFERENCES bot_tasks(id),
    state                  TEXT NOT NULL CHECK (state IN (
                             'queued', 'integrating', 'staging', 'awaiting_promote',
                             'promoting', 'checking_health', 'live', 'rolling_back',
                             'rolled_back', 'failed', 'cancelled'
                           )),
    delivery_mode          TEXT NOT NULL,
    target                 TEXT NOT NULL,
    base_commit            TEXT NOT NULL,
    source_commit          TEXT NOT NULL,
    integrated_commit      TEXT,
    deployment_id          TEXT,
    staged_url             TEXT,
    production_url         TEXT,
    previous_deployment_id TEXT,
    health_json            TEXT NOT NULL DEFAULT '{}',
    evidence_json          TEXT NOT NULL DEFAULT '{}',
    failure                TEXT,
    attempts               INTEGER NOT NULL DEFAULT 0,
    created_at_ms          INTEGER NOT NULL,
    updated_at_ms          INTEGER NOT NULL,
    promoted_at_ms         INTEGER,
    rolled_back_at_ms      INTEGER
);
CREATE INDEX bot_releases_by_bot ON bot_releases(bot_id, created_at_ms);
CREATE UNIQUE INDEX bot_releases_by_task ON bot_releases(task_id);

CREATE TABLE bot_notifications (
    id            TEXT PRIMARY KEY NOT NULL,
    bot_id        TEXT NOT NULL REFERENCES bots(id),
    task_id       TEXT,
    event_kind    TEXT NOT NULL,
    dedupe_key    TEXT NOT NULL UNIQUE,
    title         TEXT NOT NULL,
    body          TEXT NOT NULL,
    url           TEXT,
    state         TEXT NOT NULL CHECK (state IN ('pending', 'sent', 'failed')),
    attempts      INTEGER NOT NULL DEFAULT 0,
    last_error    TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX bot_notifications_pending ON bot_notifications(state, updated_at_ms);
"#;

const MIGRATION_3: &str = r#"
CREATE TABLE bot_portals (
    id            TEXT PRIMARY KEY NOT NULL,
    bot_id        TEXT NOT NULL REFERENCES bots(id),
    task_id       TEXT,
    name          TEXT NOT NULL,
    target_host   TEXT NOT NULL DEFAULT '127.0.0.1',
    target_port   INTEGER NOT NULL,
    state         TEXT NOT NULL CHECK (state IN ('active', 'stopped')),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX bot_portals_by_bot ON bot_portals(bot_id, created_at_ms);
CREATE INDEX bot_portals_active ON bot_portals(state, updated_at_ms);

CREATE TABLE bot_boxes (
    id                TEXT PRIMARY KEY NOT NULL,
    slug              TEXT NOT NULL UNIQUE,
    bot_id            TEXT NOT NULL REFERENCES bots(id),
    name              TEXT NOT NULL,
    runtime           TEXT NOT NULL CHECK (runtime IN ('process', 'docker')),
    workdir           TEXT NOT NULL,
    command           TEXT NOT NULL,
    port              INTEGER NOT NULL,
    health_path       TEXT NOT NULL DEFAULT '/',
    state             TEXT NOT NULL CHECK (state IN ('starting', 'running', 'stopped', 'failed')),
    pid               INTEGER,
    unit_name         TEXT,
    last_health_ok    INTEGER,
    last_health_at_ms INTEGER,
    last_error        TEXT,
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL
);
CREATE INDEX bot_boxes_by_bot ON bot_boxes(bot_id, created_at_ms);
CREATE INDEX bot_boxes_state ON bot_boxes(state, updated_at_ms);
"#;

/// New trigger kinds (pull request follow-up, Linear, Slack) and `bot_links`, which ties a Slack
/// thread or Linear issue to the work it started so replies go back to the right place. SQLite
/// cannot change a CHECK constraint, so `bot_triggers` is copied into a new table.
const MIGRATION_4: &str = r#"
CREATE TABLE bot_triggers_v4 (
    id                TEXT PRIMARY KEY NOT NULL,
    bot_id            TEXT NOT NULL REFERENCES bots(id),
    kind              TEXT NOT NULL CHECK (kind IN ('github_issues', 'github_webhook',
                          'github_pr_followup', 'linear_issues', 'slack_mentions')),
    config_json       TEXT NOT NULL,
    paused            INTEGER NOT NULL DEFAULT 0,
    poll_every_ms     INTEGER NOT NULL,
    cooldown_ms       INTEGER NOT NULL,
    last_polled_at_ms INTEGER,
    last_fired_at_ms  INTEGER,
    last_status       TEXT,
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL
);
INSERT INTO bot_triggers_v4 (id, bot_id, kind, config_json, paused, poll_every_ms, cooldown_ms,
    last_polled_at_ms, last_fired_at_ms, last_status, created_at_ms, updated_at_ms)
    SELECT id, bot_id, kind, config_json, paused, poll_every_ms, cooldown_ms, last_polled_at_ms,
        last_fired_at_ms, last_status, created_at_ms, updated_at_ms FROM bot_triggers;
DROP TABLE bot_triggers;
ALTER TABLE bot_triggers_v4 RENAME TO bot_triggers;

CREATE TABLE bot_links (
    id            TEXT PRIMARY KEY NOT NULL,
    bot_id        TEXT NOT NULL REFERENCES bots(id),
    trigger_id    TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('slack_thread', 'linear_issue')),
    target_json   TEXT NOT NULL,
    woke          INTEGER NOT NULL DEFAULT 0,
    task_ids_json TEXT NOT NULL DEFAULT '[]',
    reply         TEXT,
    sent_json     TEXT NOT NULL DEFAULT '[]',
    state         TEXT NOT NULL CHECK (state IN ('open', 'closed')),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX bot_links_open ON bot_links(bot_id, state, created_at_ms);
"#;

/// What a run may cost, and whether the cost recorded for it is the whole of it: a live run, and
/// one that ended without saying, count at their cap against the day. A run that finished before
/// this keeps the cost recorded for it, which leaves out calls that `orbd` lost; every other one
/// is left unknown, with no cap.
const MIGRATION_5: &str = r#"
ALTER TABLE bot_runs ADD COLUMN spend_cap_micro_usd INTEGER;
ALTER TABLE bot_runs ADD COLUMN cost_final INTEGER NOT NULL DEFAULT 0;
UPDATE bot_runs SET cost_final = 1 WHERE state = 'exited' AND cost_micro_usd IS NOT NULL;
"#;

const MIGRATIONS: &[(i64, &str)] = &[
    (1, MIGRATION_1),
    (2, MIGRATION_2),
    (3, MIGRATION_3),
    (4, MIGRATION_4),
    (5, MIGRATION_5),
];

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Open (creating if needed) and migrate the bots database at `path`.
pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    configure(&conn)?;
    migrate(&conn, &path.display().to_string())?;
    Ok(conn)
}

/// An in-memory database for tests.
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure(&conn)?;
    migrate(&conn, ":memory:")?;
    Ok(conn)
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

/// The schema version of the file. One newer than this program knows is refused.
fn supported_version(conn: &Connection) -> Result<i64> {
    let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(BotsError::NewerSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    Ok(found)
}

fn migrate(conn: &Connection, label: &str) -> Result<()> {
    // The id is written with the first tables. Read after them, it is there when they are, also
    // when another process creates the file right now.
    let has_tables: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
        [],
        |r| r.get(0),
    )?;
    let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if app_id != APPLICATION_ID && (app_id != 0 || has_tables > 0) {
        return Err(BotsError::NotOurs(label.to_owned()));
    }
    let version = supported_version(conn)?;
    for (target, sql) in MIGRATIONS.iter().filter(|(v, _)| *v > version) {
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        // Another process that opened the file may have done this step while this one waited.
        if supported_version(&tx)? >= *target {
            continue;
        }
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", target)?;
        tx.commit()?;
    }
    Ok(())
}

/// Run `f` inside a `BEGIN IMMEDIATE` transaction, so check-then-write sequences (budget
/// reservations, state transitions) cannot interleave with another connection.
pub fn immediate<T>(
    conn: &mut Connection,
    f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
) -> Result<T> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = f(&tx)?;
    tx.commit()?;
    Ok(value)
}

/// Summary of an active or starting bot run in `bots.db`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct BotRunSnapshot {
    pub run_id: String,
    pub bot_id: String,
    pub bot_name: String,
    pub project_path: String,
    pub kind: String,
    pub state: String,
    pub pid: Option<i64>,
    pub started_at_ms: i64,
    pub heartbeat_at_ms: i64,
    pub note: Option<String>,
}

/// Read-only monitor snapshot extracted from `bots.db`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct BotsMonitorSnapshot {
    pub active_runs: Vec<BotRunSnapshot>,
    pub failed_tasks: u64,
    pub total_bots: u64,
}

/// Inspect `bots.db` strictly read-only without creating or migrating the database.
///
/// Returns `Ok(None)` when `path` does not exist on disk.
pub fn monitor_snapshot(path: &Path, limit: usize) -> Result<Option<BotsMonitorSnapshot>> {
    if !path.is_file() {
        return Ok(None);
    }

    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(500))?;

    let row_limit = i64::try_from(limit.clamp(1, 50)).unwrap_or(50);
    let total_bots: u64 = conn.query_row("SELECT COUNT(*) FROM bots", [], |r| r.get(0))?;
    let failed_tasks: u64 = conn.query_row(
        "SELECT COUNT(*) FROM bot_tasks WHERE state = 'failed'",
        [],
        |r| r.get(0),
    )?;

    let mut stmt = conn.prepare(
        "SELECT
             r.id,
             r.bot_id,
             COALESCE(b.name, r.bot_id),
             COALESCE(b.project_path, r.dir),
             r.kind,
             r.state,
             r.pid,
             r.started_at_ms,
             r.heartbeat_at_ms,
             r.note
         FROM bot_runs r
         LEFT JOIN bots b ON b.id = r.bot_id
         WHERE r.state IN ('starting', 'running')
         ORDER BY r.heartbeat_at_ms DESC, r.started_at_ms DESC
         LIMIT ?1",
    )?;
    let active_runs = stmt
        .query_map([row_limit], |r| {
            Ok(BotRunSnapshot {
                run_id: r.get(0)?,
                bot_id: r.get(1)?,
                bot_name: r.get(2)?,
                project_path: r.get(3)?,
                kind: r.get(4)?,
                state: r.get(5)?,
                pid: r.get(6)?,
                started_at_ms: r.get(7)?,
                heartbeat_at_ms: r.get(8)?,
                note: r.get(9)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(Some(BotsMonitorSnapshot {
        active_runs,
        failed_tasks,
        total_bots,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_schema_and_marks_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bots.db");
        let conn = open(&path).unwrap();
        let app: i32 = conn
            .query_row("PRAGMA application_id", [], |r| r.get(0))
            .unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(app, APPLICATION_ID);
        assert_eq!(version, SCHEMA_VERSION);
        drop(conn);
        // Reopening is a no-op migration.
        open(&path).unwrap();
    }

    #[test]
    fn version_3_files_keep_their_triggers_and_accept_the_new_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bots.db");
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        for (target, sql) in MIGRATIONS.iter().filter(|(v, _)| *v <= 3) {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", target).unwrap();
        }
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO bots (id, name, owner, responsibility, project_path, model_json, policy_json, limits_json, state, created_at_ms, updated_at_ms)
             VALUES ('bot_1', 'b', 'user', 'r', '/tmp/p', '{}', '{}', '{}', 'active', 1, 1);
             INSERT INTO bot_triggers (id, bot_id, kind, config_json, poll_every_ms, cooldown_ms, created_at_ms, updated_at_ms)
             VALUES ('trig_1', 'bot_1', 'github_issues', '{\"repo\":\"a/b\",\"label\":\"bot\"}', 60000, 0, 1, 1);",
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO bot_triggers (id, bot_id, kind, config_json, poll_every_ms, cooldown_ms, created_at_ms, updated_at_ms)
                 VALUES ('trig_2', 'bot_1', 'slack_mentions', '{}', 60000, 0, 1, 1)",
                [],
            )
            .is_err(),
            "version 3 refuses the new kinds"
        );
        drop(conn);
        let conn = open(&path).unwrap();
        let kept: String = conn
            .query_row(
                "SELECT kind FROM bot_triggers WHERE id = 'trig_1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, "github_issues");
        conn.execute(
            "INSERT INTO bot_triggers (id, bot_id, kind, config_json, poll_every_ms, cooldown_ms, created_at_ms, updated_at_ms)
             VALUES ('trig_2', 'bot_1', 'slack_mentions', '{}', 60000, 0, 1, 1)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn version_4_runs_keep_a_final_cost_only_when_they_finished_with_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bots.db");
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        for (target, sql) in MIGRATIONS.iter().filter(|(v, _)| *v <= 4) {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", target).unwrap();
        }
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO bots (id, name, owner, responsibility, project_path, model_json, policy_json, limits_json, state, created_at_ms, updated_at_ms)
             VALUES ('bot_1', 'b', 'user', 'r', '/tmp/p', '{}', '{}', '{}', 'active', 1, 1);",
        )
        .unwrap();
        for (id, state, cost) in [
            ("done", "exited", Some(300)),
            ("silent", "exited", None),
            ("stopped", "cancelled", Some(20)),
            ("live", "running", Some(10)),
        ] {
            conn.execute(
                "INSERT INTO bot_runs (id, bot_id, kind, dir, state, epoch, deadline_at_ms, started_at_ms, heartbeat_at_ms, cost_micro_usd)
                 VALUES (?1, 'bot_1', 'worker', '/tmp/p', ?2, 1, 9, 5, 5, ?3)",
                rusqlite::params![id, state, cost],
            )
            .unwrap();
        }
        drop(conn);
        let conn = open(&path).unwrap();
        let spend = crate::store::runs::worker_spend_since(&conn, "bot_1", 0).unwrap();
        assert_eq!(spend.measured_micro_usd, 300);
        assert_eq!((spend.held_micro_usd, spend.unbounded_runs), (0, 3));
    }

    /// Two processes that open the file at once: the second has read version 4 when the first
    /// one's upgrade is still being written, and gets its turn when that is done.
    #[test]
    fn an_upgrade_that_another_process_finished_meanwhile_is_not_done_again() {
        use std::sync::Mutex;
        static FIRST: Mutex<Option<Connection>> = Mutex::new(None);
        /// SQLite calls this when the second one finds the file locked: after it read the version.
        fn the_first_one_finishes(_tries: i32) -> bool {
            if let Some(first) = FIRST.lock().unwrap().take() {
                first.execute_batch("COMMIT").unwrap();
            }
            true
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bots.db");
        let first = Connection::open(&path).unwrap();
        configure(&first).unwrap();
        for (target, sql) in MIGRATIONS.iter().filter(|(v, _)| *v <= 4) {
            first.execute_batch(sql).unwrap();
            first.pragma_update(None, "user_version", target).unwrap();
        }
        first
            .pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        let mut second = Connection::open(&path).unwrap();
        configure(&second).unwrap();

        first.execute_batch("BEGIN IMMEDIATE").unwrap();
        first.execute_batch(MIGRATION_5).unwrap();
        first.pragma_update(None, "user_version", 5).unwrap();
        *FIRST.lock().unwrap() = Some(first);
        second.busy_handler(Some(the_first_one_finishes)).unwrap();
        migrate(&second, "bots.db").unwrap();

        assert!(FIRST.lock().unwrap().is_none(), "they did not meet");
        let version: i64 = second
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn refuses_a_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bots.db");
        let conn = open(&path).unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(conn);
        let err = open(&path).unwrap_err();
        assert!(matches!(err, BotsError::NewerSchema { .. }), "{err}");
    }

    #[test]
    fn refuses_a_foreign_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE something (x INTEGER);")
            .unwrap();
        drop(conn);
        let err = open(&path).unwrap_err();
        assert!(matches!(err, BotsError::NotOurs(_)), "{err}");
    }

    #[test]
    fn monitor_snapshot_handles_missing_and_populated_dbs() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-bots.db");
        assert!(monitor_snapshot(&missing, 10).unwrap().is_none());
        assert!(!missing.exists());

        let path = dir.path().join("bots.db");
        let conn = open(&path).unwrap();
        conn.execute_batch(
            "
            INSERT INTO bots (id, name, owner, responsibility, project_path, model_json, policy_json, limits_json, state, created_at_ms, updated_at_ms)
            VALUES ('bot_1', 'ci-watcher', 'user', 'watch CI', '/tmp/repo', '{}', '{}', '{}', 'active', 1000, 1000);

            INSERT INTO bot_runs (id, bot_id, kind, dir, pid, state, epoch, deadline_at_ms, started_at_ms, heartbeat_at_ms, note)
            VALUES ('br_1', 'bot_1', 'lead', '/tmp/repo', 4242, 'running', 1, 9999, 1200, 1500, 'checking build');

            INSERT INTO bot_tasks (id, bot_id, kind, origin, title, objective, state, max_attempts, max_requests, max_runtime_ms, created_at_ms, updated_at_ms)
            VALUES ('bt_1', 'bot_1', 'change', 'manual', 'Fix lint', 'Fix warning', 'failed', 3, 20, 60000, 1100, 1400);
            ",
        )
        .unwrap();
        drop(conn);

        let snap = monitor_snapshot(&path, 10).unwrap().unwrap();
        assert_eq!(snap.total_bots, 1);
        assert_eq!(snap.failed_tasks, 1);
        assert_eq!(snap.active_runs.len(), 1);
        assert_eq!(snap.active_runs[0].bot_name, "ci-watcher");
        assert_eq!(snap.active_runs[0].pid, Some(4242));
    }
}
