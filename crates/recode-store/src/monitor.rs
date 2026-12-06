//! Read-only monitor snapshots for active takes, recent tool calls, failure hotspots, and
//! failed runs in `recode.db`.

use crate::store::Result;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

const MONITOR_BUSY_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_SNAPSHOT_ROWS: usize = 50;
const MAX_HOTSPOT_ROWS: usize = 12;
const MAX_RUN_ERROR_ROWS: usize = 10;

/// Summary row for a single tracked take/agent session in `recode.db`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentSnapshot {
    /// Unique take identifier (`tk_...`).
    pub take_id: String,
    /// Optional human-readable take title.
    pub title: Option<String>,
    /// Canonical repository root for this take.
    pub project_root: String,
    /// Active or last-used model identifier.
    pub model: String,
    /// Persisted take state (`idle`, `running`, `waiting`, `error`).
    pub state: String,
    /// Last update timestamp (Unix epoch milliseconds).
    pub updated_ms: i64,
    /// Running state from an active `runs` row, if one exists.
    pub active_run_state: Option<String>,
    /// Total input tokens reported (`None` when unknown, never `0`).
    pub input_tokens: Option<i64>,
    /// Total output tokens reported (`None` when unknown, never `0`).
    pub output_tokens: Option<i64>,
    /// Known spend in micro-USD (`None` when unpriced/unknown, never `0`).
    pub known_cost_micro_usd: Option<i64>,
}

/// Summary row for a single tool invocation recorded in `tool_calls`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ToolCallSnapshot {
    /// Run identifier (`run_...`).
    pub run_id: String,
    /// Take identifier (`tk_...`).
    pub take_id: String,
    /// Tool name.
    pub tool: String,
    /// Declared effect class (`read_only`, `idempotent_effect`, `non_idempotent_effect`).
    pub effect: String,
    /// Outcome (`None` while in-flight, or `ok`, `error`, `retry`, `applied`, `failed`).
    pub outcome: Option<String>,
    /// When the tool call was initiated (Unix epoch milliseconds).
    pub intent_ms: i64,
    /// Elapsed milliseconds (`None` if still running or unmeasured).
    pub duration_ms: Option<i64>,
}

/// Aggregated failure counts per tool across `tool_calls`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FailureHotspot {
    /// Tool name.
    pub tool: String,
    /// Number of calls ending in `error`, `failed`, or `retry`.
    pub failures: u64,
    /// Total recorded calls for this tool.
    pub total_calls: u64,
    /// Most recent failed timestamp (Unix epoch milliseconds).
    pub last_failed_ms: i64,
}

/// Recent failed run entry from `runs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunErrorSnapshot {
    /// Failed run identifier.
    pub run_id: String,
    /// Owning take identifier.
    pub take_id: String,
    /// Structured error code, if any.
    pub error_code: Option<String>,
    /// Human-readable error message, if any.
    pub error_message: Option<String>,
    /// Completion timestamp (Unix epoch milliseconds).
    pub ended_ms: Option<i64>,
}

/// Complete read-only monitor snapshot extracted from `recode.db`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StoreMonitorSnapshot {
    /// Recent and active takes.
    pub agents: Vec<AgentSnapshot>,
    /// Most recent tool invocations across all runs.
    pub recent_tools: Vec<ToolCallSnapshot>,
    /// Tools with recorded errors, ordered by failure count then recency.
    pub failure_hotspots: Vec<FailureHotspot>,
    /// Recent failed runs.
    pub recent_run_errors: Vec<RunErrorSnapshot>,
    /// Count of currently running runs (`state = 'running'`).
    pub active_runs: u64,
    /// Count of in-flight tool calls (`outcome IS NULL`).
    pub open_tool_calls: u64,
}

/// Inspect `recode.db` strictly read-only without creating or migrating the database.
///
/// Returns `Ok(None)` when `path` does not exist on disk.
pub fn monitor_snapshot(path: &Path, limit: usize) -> Result<Option<StoreMonitorSnapshot>> {
    if !path.is_file() {
        return Ok(None);
    }

    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(MONITOR_BUSY_TIMEOUT)?;

    let row_limit = i64::try_from(limit.clamp(1, MAX_SNAPSHOT_ROWS)).unwrap_or(50);

    let active_runs: u64 = conn.query_row(
        "SELECT COUNT(*) FROM runs WHERE state = 'running'",
        [],
        |r| r.get(0),
    )?;
    let open_tool_calls: u64 = conn.query_row(
        "SELECT COUNT(*) FROM tool_calls WHERE outcome IS NULL",
        [],
        |r| r.get(0),
    )?;

    let mut agents_stmt = conn.prepare(
        "SELECT
             t.id,
             t.title,
             t.project_root,
             t.model,
             t.state,
             t.updated_ms,
             (SELECT r.state FROM runs r
              WHERE r.take_id = t.id AND r.state = 'running'
              ORDER BY r.seq DESC LIMIT 1) AS active_run_state,
             t.input_tokens,
             t.output_tokens,
             t.known_cost_micro_usd
         FROM takes t
         ORDER BY (CASE WHEN t.state IN ('running', 'waiting') THEN 0 ELSE 1 END), t.updated_ms DESC
         LIMIT ?1",
    )?;
    let agents = agents_stmt
        .query_map([row_limit], |r| {
            Ok(AgentSnapshot {
                take_id: r.get(0)?,
                title: r.get(1)?,
                project_root: r.get(2)?,
                model: r.get(3)?,
                state: r.get(4)?,
                updated_ms: r.get(5)?,
                active_run_state: r.get(6)?,
                input_tokens: r.get(7)?,
                output_tokens: r.get(8)?,
                known_cost_micro_usd: r.get(9)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut tools_stmt = conn.prepare(
        "SELECT run_id, take_id, tool, effect, outcome, intent_ms, duration_ms
         FROM tool_calls
         ORDER BY intent_ms DESC, seq DESC
         LIMIT ?1",
    )?;
    let recent_tools = tools_stmt
        .query_map([row_limit], |r| {
            Ok(ToolCallSnapshot {
                run_id: r.get(0)?,
                take_id: r.get(1)?,
                tool: r.get(2)?,
                effect: r.get(3)?,
                outcome: r.get(4)?,
                intent_ms: r.get(5)?,
                duration_ms: r.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let hotspot_limit = i64::try_from(MAX_HOTSPOT_ROWS).unwrap_or(12);
    let mut hotspots_stmt = conn.prepare(
        "SELECT
             tool,
             SUM(CASE WHEN outcome IN ('error', 'failed', 'retry') THEN 1 ELSE 0 END) AS failures,
             COUNT(*) AS total_calls,
             MAX(CASE WHEN outcome IN ('error', 'failed', 'retry') THEN COALESCE(ended_ms, intent_ms) ELSE 0 END) AS last_failed_ms
         FROM tool_calls
         GROUP BY tool
         HAVING failures > 0
         ORDER BY failures DESC, last_failed_ms DESC
         LIMIT ?1",
    )?;
    let failure_hotspots = hotspots_stmt
        .query_map([hotspot_limit], |r| {
            Ok(FailureHotspot {
                tool: r.get(0)?,
                failures: r.get(1)?,
                total_calls: r.get(2)?,
                last_failed_ms: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let error_limit = i64::try_from(MAX_RUN_ERROR_ROWS).unwrap_or(10);
    let mut errors_stmt = conn.prepare(
        "SELECT id, take_id, error_code, error_message, ended_ms
         FROM runs
         WHERE state = 'failed'
         ORDER BY COALESCE(ended_ms, started_ms) DESC
         LIMIT ?1",
    )?;
    let recent_run_errors = errors_stmt
        .query_map([error_limit], |r| {
            Ok(RunErrorSnapshot {
                run_id: r.get(0)?,
                take_id: r.get(1)?,
                error_code: r.get(2)?,
                error_message: r.get(3)?,
                ended_ms: r.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(Some(StoreMonitorSnapshot {
        agents,
        recent_tools,
        failure_hotspots,
        recent_run_errors,
        active_runs,
        open_tool_calls,
    }))
}

#[cfg(test)]
mod tests {
    use super::monitor_snapshot;
    use crate::Store;
    use rusqlite::Connection;

    #[test]
    fn missing_db_returns_none_without_creating_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("missing.db");
        let snap = monitor_snapshot(&db, 20).expect("missing db should not error");
        assert!(snap.is_none());
        assert!(!db.exists());
    }

    #[test]
    fn populated_db_reports_active_runs_hotspots_and_unknown_metrics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("recode.db");
        let store = Store::open(&db).expect("open store");
        drop(store);

        let conn = Connection::open(&db).expect("open raw sqlite");
        conn.execute_batch(
            "
            INSERT INTO takes (
                id, title, cwd, project_root, gain, model, kind,
                state, created_ms, updated_ms, input_tokens, output_tokens, known_cost_micro_usd
            ) VALUES
                ('tk_1', 'Fix parser', '/tmp/p', '/tmp/p', 'warm', 'claude-sonnet-5-5', 'main', 'running', 1000, 2000, NULL, NULL, NULL),
                ('tk_2', 'Idle thread', '/tmp/p', '/tmp/p', 'clean', 'gpt-6-sol', 'main', 'idle', 500, 1500, 1200, 300, 4500);

            INSERT INTO runs (id, take_id, seq, owner, state, started_ms, ended_ms) VALUES
                ('run_1', 'tk_1', 1, 'pid1', 'running', 1500, NULL),
                ('run_2', 'tk_2', 1, 'pid1', 'failed', 600, 900);

            UPDATE runs SET error_code = 'rate_limit', error_message = '429 throttled' WHERE id = 'run_2';

            INSERT INTO tool_calls (run_id, call_id, take_id, seq, tool, input_hash, effect, intent_ms, outcome, duration_ms, ended_ms) VALUES
                ('run_1', 'c1', 'tk_1', 1, 'shell', 'h1', 'non_idempotent_effect', 1600, 'error', 42, 1642),
                ('run_1', 'c2', 'tk_1', 2, 'shell', 'h2', 'non_idempotent_effect', 1700, 'failed', 55, 1755),
                ('run_1', 'c3', 'tk_1', 3, 'read_file', 'h3', 'read_only', 1800, 'ok', 4, 1804),
                ('run_1', 'c4', 'tk_1', 4, 'read_file', 'h4', 'read_only', 1900, NULL, NULL, NULL);
            ",
        )
        .expect("insert fixture rows");
        drop(conn);

        let snap = monitor_snapshot(&db, 20)
            .expect("query snapshot")
            .expect("snapshot present");

        assert_eq!(snap.active_runs, 1);
        assert_eq!(snap.open_tool_calls, 1);
        assert_eq!(snap.agents.len(), 2);
        assert_eq!(snap.agents[0].take_id, "tk_1");
        assert_eq!(snap.agents[0].active_run_state.as_deref(), Some("running"));
        // Unknown token/cost values must remain None, never zero.
        assert_eq!(snap.agents[0].input_tokens, None);
        assert_eq!(snap.agents[0].known_cost_micro_usd, None);

        assert_eq!(snap.recent_tools.len(), 4);
        assert_eq!(snap.recent_tools[0].call_id_or_tool(), "read_file");

        assert_eq!(snap.failure_hotspots.len(), 1);
        assert_eq!(snap.failure_hotspots[0].tool, "shell");
        assert_eq!(snap.failure_hotspots[0].failures, 2);
        assert_eq!(snap.failure_hotspots[0].total_calls, 2);

        assert_eq!(snap.recent_run_errors.len(), 1);
        assert_eq!(
            snap.recent_run_errors[0].error_code.as_deref(),
            Some("rate_limit")
        );
    }

    trait ToolExt {
        fn call_id_or_tool(&self) -> &str;
    }

    impl ToolExt for super::ToolCallSnapshot {
        fn call_id_or_tool(&self) -> &str {
            &self.tool
        }
    }
}
