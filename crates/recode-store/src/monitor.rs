//! Read-only monitor snapshots for active takes, recent tool calls, failure hotspots, and
//! failed runs in `recode.db`.

use crate::messages::StoredMessage;
use crate::store::{Result, Store};
use recode_core::{Message, TakeId};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    /// Total prompt-cache read tokens across recorded calls (`None` when unknown).
    pub cache_read_tokens: Option<i64>,
    /// Total prompt-cache write tokens across recorded calls (`None` when unknown).
    pub cache_write_tokens: Option<i64>,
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

/// Aggregated model spend and prompt-cache metrics per channel (e.g. `main`, `helper`, `compaction`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChannelSpendSnapshot {
    /// Call channel name recorded on `model_calls`.
    pub channel: String,
    /// Total model call count recorded for this channel.
    pub calls: u64,
    /// Total non-cached input tokens (`None` when unknown).
    pub input_tokens: Option<i64>,
    /// Total output tokens (`None` when unknown).
    pub output_tokens: Option<i64>,
    /// Total prompt-cache read tokens (`None` when unknown).
    pub cache_read_tokens: Option<i64>,
    /// Total prompt-cache write tokens (`None` when unknown).
    pub cache_write_tokens: Option<i64>,
    /// Total known spend in micro-USD (`None` when unpriced).
    pub cost_micro_usd: Option<i64>,
}

/// Aggregate spend and prompt-cache summary across `model_calls`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CostSummarySnapshot {
    /// Total known spend across all recorded model calls (`None` when unknown).
    pub total_cost_micro_usd: Option<i64>,
    /// Total known spend in the last hour (`None` when no priced calls exist in the window).
    pub recent_1h_cost_micro_usd: Option<i64>,
    /// Total non-cached input tokens (`None` when unknown).
    pub total_input_tokens: Option<i64>,
    /// Total output tokens (`None` when unknown).
    pub total_output_tokens: Option<i64>,
    /// Total prompt-cache read tokens (`None` when unknown).
    pub total_cache_read_tokens: Option<i64>,
    /// Total prompt-cache write tokens (`None` when unknown).
    pub total_cache_write_tokens: Option<i64>,
    /// Per-channel breakdown ordered by spend then call count.
    pub by_channel: Vec<ChannelSpendSnapshot>,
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
    /// Aggregate spend and prompt-cache telemetry across model calls.
    pub cost: CostSummarySnapshot,
    /// Count of currently running runs (`state = 'running'`).
    pub active_runs: u64,
    /// Count of in-flight tool calls: no outcome yet, in a run that is running. One that a dead
    /// process left without an outcome is not in flight.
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
        "SELECT COUNT(*) FROM tool_calls JOIN runs ON runs.id = tool_calls.run_id \
         WHERE outcome IS NULL AND runs.state = 'running'",
        [],
        |r| r.get(0),
    )?;

    let mut agents_stmt = conn.prepare(
        "WITH top_takes AS (
             SELECT
                 id, title, project_root, model, state, updated_ms,
                 input_tokens, output_tokens, known_cost_micro_usd
             FROM takes
             ORDER BY (CASE WHEN state IN ('running', 'waiting') THEN 0 ELSE 1 END), updated_ms DESC
             LIMIT ?1
         ),
         call_cache AS (
             SELECT
                 take_id,
                 SUM(cache_read_tokens) AS cache_read_tokens,
                 SUM(cache_write_tokens) AS cache_write_tokens
             FROM model_calls
             WHERE take_id IN (SELECT id FROM top_takes)
             GROUP BY take_id
         )
         SELECT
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
             t.known_cost_micro_usd,
             cc.cache_read_tokens,
             cc.cache_write_tokens
         FROM top_takes t
         LEFT JOIN call_cache cc ON cc.take_id = t.id
         ORDER BY (CASE WHEN t.state IN ('running', 'waiting') THEN 0 ELSE 1 END), t.updated_ms DESC",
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
                cache_read_tokens: r.get(10)?,
                cache_write_tokens: r.get(11)?,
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

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let cutoff_1h_ms = now_ms.saturating_sub(3_600_000);

    let (
        total_cost_micro_usd,
        recent_1h_cost_micro_usd,
        total_input_tokens,
        total_output_tokens,
        total_cache_read_tokens,
        total_cache_write_tokens,
    ) = conn.query_row(
        "SELECT
             SUM(cost_micro_usd),
             SUM(CASE WHEN sent_ms >= ?1 THEN cost_micro_usd END),
             SUM(input_tokens),
             SUM(output_tokens),
             SUM(cache_read_tokens),
             SUM(cache_write_tokens)
         FROM model_calls",
        [cutoff_1h_ms],
        |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        },
    )?;

    let mut channel_stmt = conn.prepare(
        "SELECT
             channel,
             COUNT(*),
             SUM(input_tokens),
             SUM(output_tokens),
             SUM(cache_read_tokens),
             SUM(cache_write_tokens),
             SUM(cost_micro_usd)
         FROM model_calls
         GROUP BY channel
         ORDER BY COALESCE(SUM(cost_micro_usd), 0) DESC, COUNT(*) DESC
         LIMIT 8",
    )?;
    let by_channel = channel_stmt
        .query_map([], |r| {
            Ok(ChannelSpendSnapshot {
                channel: r.get(0)?,
                calls: r.get(1)?,
                input_tokens: r.get(2)?,
                output_tokens: r.get(3)?,
                cache_read_tokens: r.get(4)?,
                cache_write_tokens: r.get(5)?,
                cost_micro_usd: r.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let cost = CostSummarySnapshot {
        total_cost_micro_usd,
        recent_1h_cost_micro_usd,
        total_input_tokens,
        total_output_tokens,
        total_cache_read_tokens,
        total_cache_write_tokens,
        by_channel,
    };

    Ok(Some(StoreMonitorSnapshot {
        agents,
        recent_tools,
        failure_hotspots,
        recent_run_errors,
        cost,
        active_runs,
        open_tool_calls,
    }))
}

/// What one model was asked and what it cost, over all recorded calls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModelSpendSnapshot {
    /// The model that was asked for.
    pub model: String,
    /// Recorded calls.
    pub calls: u64,
    /// Calls of which the cost is not known. The cost below leaves them out.
    pub unpriced_calls: u64,
    /// Total non-cached input tokens (`None` when unknown).
    pub input_tokens: Option<i64>,
    /// Total output tokens (`None` when unknown).
    pub output_tokens: Option<i64>,
    /// Total known spend in micro-USD (`None` when no call has a price).
    pub cost_micro_usd: Option<i64>,
}

/// Spend by model, the most first, read-only like [`monitor_snapshot`]. Empty when there is no database.
pub fn model_spend(path: &Path) -> Result<Vec<ModelSpendSnapshot>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(MONITOR_BUSY_TIMEOUT)?;
    let mut stmt = conn.prepare(
        "SELECT model, COUNT(*), SUM(cost_micro_usd IS NULL), SUM(input_tokens), SUM(output_tokens),
                SUM(cost_micro_usd)
         FROM model_calls
         GROUP BY model
         ORDER BY COALESCE(SUM(cost_micro_usd), 0) DESC, COUNT(*) DESC, model
         LIMIT 20",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ModelSpendSnapshot {
            model: r.get(0)?,
            calls: r.get(1)?,
            unpriced_calls: r.get(2)?,
            input_tokens: r.get(3)?,
            output_tokens: r.get(4)?,
            cost_micro_usd: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// How each of `takes` began: the text of its first message by the person, as it is stored. For a list that
/// has no title to show. A take without one, or whose message cannot be read, is left out.
pub fn first_messages<'a>(
    path: &Path,
    takes: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, String>> {
    let mut found = HashMap::new();
    if !path.is_file() {
        return Ok(found);
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(MONITOR_BUSY_TIMEOUT)?;
    for take in takes {
        if let Some(first) = first_message(&conn, take)? {
            found.insert(take.to_owned(), first.message.text());
        }
    }
    Ok(found)
}

/// The first message that the person wrote in `take`. It is looked for among the first ones only, which begin with
/// what Recodeing itself tells the model.
fn first_message(conn: &Connection, take: &str) -> Result<Option<StoredMessage>> {
    let mut stmt = conn.prepare_cached(
        "SELECT seq, body FROM messages WHERE take_id = ?1 AND role = 'user' ORDER BY seq LIMIT 8",
    )?;
    let rows = stmt.query_map([take], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (seq, body) = row?;
        let message = serde_json::from_str::<Message>(&body).ok();
        if let Some(message) = message.filter(|m| m.meta.kind.is_written_by_person()) {
            return Ok(Some(StoredMessage { seq, message }));
        }
    }
    Ok(None)
}

impl Store {
    /// How `take` began: its first message by the person, for a list of conversations. `None` when there is none
    /// among the first ones, or when it cannot be read.
    pub fn first_message(&self, take: &TakeId) -> Result<Option<StoredMessage>> {
        self.read(|conn| first_message(conn, take.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::monitor_snapshot;
    use crate::{NewTake, RunOutcome, Store, ToolIntent};
    use recode_core::{Effect, Gain, ModelRef, RunId, StopReason};
    use rusqlite::Connection;

    /// A process that dies during a tool call leaves the call without an outcome for good. That is
    /// a record of not knowing, not of something running, and it does not hold up compaction once
    /// a later run has finished.
    #[test]
    fn a_call_left_by_a_dead_process_is_neither_in_flight_nor_unsettled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("recode.db");
        let model = ModelRef::new("mock", "m");
        let new = NewTake::new("/w", "/w", Gain::Hot, model);
        let in_flight = || monitor_snapshot(&db, 5).unwrap().unwrap().open_tool_calls;
        let take = {
            let doomed = Store::open(&db).unwrap();
            let (take, run) = (doomed.create_take(&new).unwrap().id, RunId::new());
            doomed.start_run(&take, &run).unwrap();
            let intent = ToolIntent {
                call_id: "c1".into(),
                tool: "execute_command".into(),
                input_hash: "h".into(),
                effect: Effect::NonIdempotentEffect,
            };
            doomed.tool_intent(&run, &intent).unwrap();
            assert_eq!(in_flight(), 1);
            take
        };
        let store = Store::open(&db).unwrap();
        assert_eq!(store.recover().unwrap().open_tool_calls.len(), 1);
        assert_eq!(in_flight(), 0);
        assert!(store.compaction_snapshot(&take).is_err());
        let (run, stop) = (RunId::new(), StopReason::EndTurn);
        store.start_run(&take, &run).unwrap();
        store.end_run(&run, &RunOutcome::Finished { stop }).unwrap();
        store.compaction_snapshot(&take).unwrap();
        assert_eq!(store.open_tool_calls(Some(&take)).unwrap().len(), 1);
    }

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

            INSERT INTO model_calls (
                run_id, take_id, step, owner, channel, model, request_hash, state, sent_ms, ended_ms,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_micro_usd
            ) VALUES
                ('run_1', 'tk_1', 1, 'pid1', 'main', 'claude-sonnet-5-5', 'rh1', 'completed', CAST(unixepoch('now') * 1000 AS INTEGER), CAST(unixepoch('now') * 1000 AS INTEGER) + 100, 1000, 200, 8000, 1000, 4200),
                ('run_2', 'tk_2', 1, 'pid1', 'helper', 'gpt-6-sol', 'rh2', 'completed', 1000, 1200, 200, 50, NULL, NULL, 300),
                ('run_2', 'tk_2', 2, 'pid1', 'compaction', 'gpt-6-sol', 'rh3', 'completed', CAST(unixepoch('now') * 1000 AS INTEGER), CAST(unixepoch('now') * 1000 AS INTEGER) + 50, NULL, NULL, NULL, NULL, NULL);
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
        assert_eq!(snap.agents[0].cache_read_tokens, Some(8000));
        assert_eq!(snap.agents[0].cache_write_tokens, Some(1000));
        assert_eq!(snap.agents[1].cache_read_tokens, None);

        assert_eq!(snap.cost.total_cost_micro_usd, Some(4500));
        assert_eq!(snap.cost.recent_1h_cost_micro_usd, Some(4200));
        assert_eq!(snap.cost.total_input_tokens, Some(1200));
        assert_eq!(snap.cost.total_output_tokens, Some(250));
        assert_eq!(snap.cost.total_cache_read_tokens, Some(8000));
        assert_eq!(snap.cost.total_cache_write_tokens, Some(1000));
        assert_eq!(snap.cost.by_channel.len(), 3);
        assert_eq!(snap.cost.by_channel[0].channel, "main");
        assert_eq!(snap.cost.by_channel[0].cost_micro_usd, Some(4200));
        assert_eq!(snap.cost.by_channel[1].channel, "helper");
        assert_eq!(snap.cost.by_channel[2].channel, "compaction");
        assert_eq!(snap.cost.by_channel[2].cost_micro_usd, None);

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
