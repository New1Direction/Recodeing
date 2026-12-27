//! Durable Walk Away run state, deterministic checkpoints, and append-only telemetry log.
//!
//! Every Walk Away state transition (`RUNNING`, `FUSE_BLOWN`, `RESUMED`, `COMPLETED`, `FAILED`,
//! `CANCELLED`), spend tick, cap bump, egress/gate audit entry, checkpoint flush, and policy
//! override is appended to `walkaway_events` (guarded by `BEFORE UPDATE`/`BEFORE DELETE` SQLite
//! triggers) so quitting and reopening Field restores exact state.

use crate::error::StoreError;
use crate::store::{Result, Store};
use recode_core::walkaway::{
    EgressProfile, ProofCardPayload, RaceComparisonPayload, RunCheckpoint, RunEvent,
    WalkAwayRunState,
};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Persisted snapshot of one unattended Walk Away run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredWalkAwayRun {
    /// Unique run identifier (e.g. `wa-<hex>`).
    pub id: String,
    /// Optional batch group identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    /// Optional 2-model Race Mode group identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub race_id: Option<String>,
    /// Optional saved conversation take id for full resume hydration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_id: Option<String>,
    /// Canonical repository root path.
    pub project_root: String,
    /// Deterministic zero-LLM sidebar title.
    pub title: String,
    /// Original user prompt.
    pub prompt: String,
    /// Provider name (e.g. `anthropic`, `claude-agent`, `codex`, `mock`).
    pub provider: String,
    /// Model identifier.
    pub model: String,
    /// Isolated Git worktree branch name.
    pub branch: String,
    /// Isolated Git worktree directory path.
    pub worktree_path: String,
    /// Base HEAD commit SHA when the worktree was provisioned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    /// Whether this run uses an isolated Git worktree.
    pub isolated_worktree: bool,
    /// Current lifecycle state (`RUNNING`, `FUSE_BLOWN`, `RESUMED`, `COMPLETED`, `FAILED`, `CANCELLED`).
    pub state: WalkAwayRunState,
    /// Authoritative hard spend ceiling in micro-dollars.
    pub spend_cap_micro_usd: u64,
    /// Measured spend in micro-dollars (`None` when unknown).
    pub spent_micro_usd: Option<u64>,
    /// Worst-case in-flight estimate held by `recode-kernel`.
    pub in_flight_estimate_micro_usd: u64,
    /// Active `orbd` egress profile.
    pub egress_profile: EgressProfile,
    /// Active allowlisted host suffixes (profile + custom + run-scoped overrides).
    pub egress_allowlist: Vec<String>,
    /// Total allowed outbound requests recorded by `orbd`.
    pub egress_allowed: u64,
    /// Total blocked outbound requests recorded by `orbd`.
    pub egress_blocked: u64,
    /// Total gated/clipped actions recorded by `recode-gate`.
    pub gate_blocked: u64,
    /// Last completed tool call recorded before halt/completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_call: Option<String>,
    /// Persisted deterministic checkpoint for clean resume after `FUSE_BLOWN`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<RunCheckpoint>,
    /// Auto-generated Proof Card payload once assembled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_card: Option<ProofCardPayload>,
    /// Climb Race Mode comparison payload when part of a race.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub race: Option<RaceComparisonPayload>,
    /// Last error detail, if failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Soft-archived flag (preserves append-only event log integrity).
    pub archived: bool,
    /// Creation timestamp in Unix ms.
    pub created_ms: u64,
    /// Last update timestamp in Unix ms.
    pub updated_ms: u64,
}

/// One append-only Walk Away event row as read back from SQLite.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredWalkAwayEvent {
    /// Run identifier.
    pub run_id: String,
    /// Monotonic 1-based per-run sequence number assigned by SQLite.
    pub seq: u64,
    /// Short event kind string.
    pub kind: String,
    /// Event creation time in Unix ms.
    pub created_ms: u64,
    /// Typed event payload.
    pub event: RunEvent,
}

fn parse_optional_json<T: serde::de::DeserializeOwned>(
    raw: Option<String>,
    label: &str,
) -> Result<Option<T>> {
    match raw {
        None => Ok(None),
        Some(text) if text.trim().is_empty() => Ok(None),
        Some(text) => serde_json::from_str::<T>(&text)
            .map(Some)
            .map_err(|err| StoreError::Corrupt(format!("invalid {label} JSON: {err}"))),
    }
}

fn read_run_row(row: &Row<'_>) -> rusqlite::Result<Result<StoredWalkAwayRun>> {
    let state_raw: String = row.get(13)?;
    let profile_raw: String = row.get(17)?;
    let allowlist_raw: String = row.get(18)?;
    let checkpoint_raw: Option<String> = row.get(23)?;
    let proof_raw: Option<String> = row.get(24)?;
    let race_raw: Option<String> = row.get(25)?;
    let isolated_int: i64 = row.get(12)?;
    let archived_int: i64 = row.get(27)?;
    let built = (|| -> Result<StoredWalkAwayRun> {
        let state = WalkAwayRunState::parse(&state_raw).ok_or_else(|| {
            StoreError::Corrupt(format!("unknown walkaway run state `{state_raw}`"))
        })?;
        let egress_profile = EgressProfile::parse(&profile_raw).unwrap_or(EgressProfile::Offline);
        let egress_allowlist: Vec<String> = serde_json::from_str(&allowlist_raw)
            .map_err(|err| StoreError::Corrupt(format!("invalid egress allowlist JSON: {err}")))?;
        Ok(StoredWalkAwayRun {
            id: row.get(0)?,
            batch_id: row.get(1)?,
            race_id: row.get(2)?,
            take_id: row.get(3)?,
            project_root: row.get(4)?,
            title: row.get(5)?,
            prompt: row.get(6)?,
            provider: row.get(7)?,
            model: row.get(8)?,
            branch: row.get(9)?,
            worktree_path: row.get(10)?,
            base_commit: row.get(11)?,
            isolated_worktree: isolated_int != 0,
            state,
            spend_cap_micro_usd: row.get(14)?,
            spent_micro_usd: row.get(15)?,
            in_flight_estimate_micro_usd: row.get(16)?,
            egress_profile,
            egress_allowlist,
            egress_allowed: row.get(19)?,
            egress_blocked: row.get(20)?,
            gate_blocked: row.get(21)?,
            last_tool_call: row.get(22)?,
            checkpoint: parse_optional_json(checkpoint_raw, "checkpoint")?,
            proof_card: parse_optional_json(proof_raw, "proof_card")?,
            race: parse_optional_json(race_raw, "race")?,
            error_message: row.get(26)?,
            archived: archived_int != 0,
            created_ms: row.get(28)?,
            updated_ms: row.get(29)?,
        })
    })();
    Ok(built)
}

const SELECT_RUN_COLUMNS: &str = "id, batch_id, race_id, take_id, project_root, title, prompt, \
    provider, model, branch, worktree_path, base_commit, isolated_worktree, state, \
    spend_cap_micro_usd, spent_micro_usd, in_flight_estimate_micro_usd, egress_profile, \
    egress_allowlist_json, egress_allowed, egress_blocked, gate_blocked, last_tool_call, \
    checkpoint_json, proof_card_json, race_json, error_message, archived, created_ms, updated_ms";

const UPSERT_RUN_SQL: &str = "INSERT INTO walkaway_runs (
    id, batch_id, race_id, take_id, project_root, title, prompt,
    provider, model, branch, worktree_path, base_commit, isolated_worktree,
    state, spend_cap_micro_usd, spent_micro_usd, in_flight_estimate_micro_usd,
    egress_profile, egress_allowlist_json, egress_allowed, egress_blocked,
    gate_blocked, last_tool_call, checkpoint_json, proof_card_json, race_json,
    error_message, archived, created_ms, updated_ms
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
    ?8, ?9, ?10, ?11, ?12, ?13,
    ?14, ?15, ?16, ?17,
    ?18, ?19, ?20, ?21,
    ?22, ?23, ?24, ?25, ?26,
    ?27, ?28, ?29, ?30
)
ON CONFLICT(id) DO UPDATE SET
    batch_id = excluded.batch_id,
    race_id = excluded.race_id,
    take_id = excluded.take_id,
    title = excluded.title,
    branch = excluded.branch,
    worktree_path = excluded.worktree_path,
    base_commit = excluded.base_commit,
    isolated_worktree = excluded.isolated_worktree,
    state = excluded.state,
    spend_cap_micro_usd = excluded.spend_cap_micro_usd,
    spent_micro_usd = excluded.spent_micro_usd,
    in_flight_estimate_micro_usd = excluded.in_flight_estimate_micro_usd,
    egress_profile = excluded.egress_profile,
    egress_allowlist_json = excluded.egress_allowlist_json,
    egress_allowed = excluded.egress_allowed,
    egress_blocked = excluded.egress_blocked,
    gate_blocked = excluded.gate_blocked,
    last_tool_call = excluded.last_tool_call,
    checkpoint_json = excluded.checkpoint_json,
    proof_card_json = excluded.proof_card_json,
    race_json = excluded.race_json,
    error_message = excluded.error_message,
    archived = MAX(archived, excluded.archived),
    updated_ms = excluded.updated_ms";

impl Store {
    /// Insert or update a Walk Away run snapshot in one atomic write transaction.
    /// An archived run stays archived: its program may still be ending, and what it saves then comes later.
    pub fn upsert_walkaway_run(&self, run: &StoredWalkAwayRun) -> Result<()> {
        let allowlist_json = serde_json::to_string(&run.egress_allowlist)
            .map_err(|err| StoreError::Corrupt(err.to_string()))?;
        let checkpoint_json = run
            .checkpoint
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|err| StoreError::Corrupt(err.to_string()))?;
        let proof_card_json = run
            .proof_card
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|err| StoreError::Corrupt(err.to_string()))?;
        let race_json = run
            .race
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|err| StoreError::Corrupt(err.to_string()))?;
        self.write(|tx| {
            tx.execute(
                UPSERT_RUN_SQL,
                params![
                    run.id,
                    run.batch_id,
                    run.race_id,
                    run.take_id,
                    run.project_root,
                    run.title,
                    run.prompt,
                    run.provider,
                    run.model,
                    run.branch,
                    run.worktree_path,
                    run.base_commit,
                    i64::from(run.isolated_worktree),
                    run.state.as_str(),
                    run.spend_cap_micro_usd,
                    run.spent_micro_usd,
                    run.in_flight_estimate_micro_usd,
                    run.egress_profile.as_str(),
                    allowlist_json,
                    run.egress_allowed,
                    run.egress_blocked,
                    run.gate_blocked,
                    run.last_tool_call,
                    checkpoint_json,
                    proof_card_json,
                    race_json,
                    run.error_message,
                    i64::from(run.archived),
                    run.created_ms,
                    run.updated_ms,
                ],
            )?;
            Ok(())
        })
    }

    /// Append one immutable [`RunEvent`] into `walkaway_events`, allocating the next monotonic
    /// per-run `seq` atomically inside SQLite and returning it.
    pub fn append_walkaway_event(&self, event: &RunEvent) -> Result<u64> {
        let payload =
            serde_json::to_string(event).map_err(|err| StoreError::Corrupt(err.to_string()))?;
        let run_id = event.run_id().to_string();
        let kind = event.kind().to_string();
        let ts = event.timestamp_ms();
        self.write(|tx| {
            let seq: u64 = tx.query_row(
                "INSERT INTO walkaway_events (run_id, seq, kind, created_ms, payload)
                 VALUES (
                    ?1,
                    COALESCE((SELECT MAX(seq) FROM walkaway_events WHERE run_id = ?1), 0) + 1,
                    ?2,
                    ?3,
                    ?4
                 )
                 RETURNING seq",
                params![run_id, kind, ts, payload],
                |row| row.get(0),
            )?;
            Ok(seq)
        })
    }

    /// Read one stored Walk Away run by id.
    pub fn get_walkaway_run(&self, run_id: &str) -> Result<Option<StoredWalkAwayRun>> {
        self.read(|conn| {
            let sql = format!("SELECT {SELECT_RUN_COLUMNS} FROM walkaway_runs WHERE id = ?1");
            let found = conn.query_row(&sql, [run_id], read_run_row).optional()?;
            found.transpose()
        })
    }

    /// List non-archived Walk Away runs (optionally filtered by `project_root`), most recently
    /// updated first.
    pub fn list_walkaway_runs(
        &self,
        project_root: Option<&str>,
        include_archived: bool,
        limit: usize,
    ) -> Result<Vec<StoredWalkAwayRun>> {
        let cap = i64::try_from(limit.clamp(1, 500)).unwrap_or(100);
        self.read(|conn| {
            let sql = format!(
                "SELECT {SELECT_RUN_COLUMNS} FROM walkaway_runs
                 WHERE (?1 IS NULL OR project_root = ?1)
                   AND (?2 = 1 OR archived = 0)
                 ORDER BY updated_ms DESC, id DESC
                 LIMIT ?3"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(
                params![project_root, i64::from(include_archived), cap],
                read_run_row,
            )?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row??);
            }
            Ok(out)
        })
    }

    /// Read append-only Walk Away events for `run_id` strictly after `after_seq`, oldest first.
    pub fn list_walkaway_events(
        &self,
        run_id: &str,
        after_seq: u64,
        limit: usize,
    ) -> Result<Vec<StoredWalkAwayEvent>> {
        let cap = i64::try_from(limit.clamp(1, 2000)).unwrap_or(500);
        self.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT run_id, seq, kind, created_ms, payload
                 FROM walkaway_events
                 WHERE run_id = ?1 AND seq > ?2
                 ORDER BY seq ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![run_id, after_seq, cap], |row| {
                let payload_str: String = row.get(4)?;
                let run_id: String = row.get(0)?;
                let seq: u64 = row.get(1)?;
                let kind: String = row.get(2)?;
                let created_ms: u64 = row.get(3)?;
                Ok((run_id, seq, kind, created_ms, payload_str))
            })?;
            let mut out = Vec::new();
            for item in rows {
                let (run_id, seq, kind, created_ms, payload_str) = item?;
                let event: RunEvent = serde_json::from_str(&payload_str)
                    .map_err(|err| StoreError::Corrupt(format!("corrupt walkaway event: {err}")))?;
                out.push(StoredWalkAwayEvent {
                    run_id,
                    seq,
                    kind,
                    created_ms,
                    event,
                });
            }
            Ok(out)
        })
    }

    /// Atomically persist a coalesced batch of run snapshots, append-only events, and archive
    /// flags inside ONE `BEGIN IMMEDIATE` transaction (1 fsync instead of `N` sequential fsyncs).
    pub fn record_walkaway_batch(
        &self,
        runs: &[StoredWalkAwayRun],
        events: &[RunEvent],
        archive_ids: &[String],
    ) -> Result<()> {
        if runs.is_empty() && events.is_empty() && archive_ids.is_empty() {
            return Ok(());
        }
        // Keep only the latest snapshot per run_id in this batch to avoid redundant upserts.
        let mut latest_runs: HashMap<&str, &StoredWalkAwayRun> = HashMap::with_capacity(runs.len());
        for run in runs {
            latest_runs.insert(run.id.as_str(), run);
        }
        let mut encoded_runs = Vec::with_capacity(latest_runs.len());
        for run in latest_runs.into_values() {
            let allowlist_json = serde_json::to_string(&run.egress_allowlist)
                .map_err(|err| StoreError::Corrupt(err.to_string()))?;
            let checkpoint_json = run
                .checkpoint
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|err| StoreError::Corrupt(err.to_string()))?;
            let proof_card_json = run
                .proof_card
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|err| StoreError::Corrupt(err.to_string()))?;
            let race_json = run
                .race
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|err| StoreError::Corrupt(err.to_string()))?;
            encoded_runs.push((
                run,
                allowlist_json,
                checkpoint_json,
                proof_card_json,
                race_json,
            ));
        }

        let mut encoded_events = Vec::with_capacity(events.len());
        for ev in events {
            let payload =
                serde_json::to_string(ev).map_err(|err| StoreError::Corrupt(err.to_string()))?;
            encoded_events.push((ev.run_id(), ev.kind(), ev.timestamp_ms(), payload));
        }
        let now = self.now_ms();

        self.write(|tx| {
            if !encoded_runs.is_empty() {
                let mut upsert_stmt = tx.prepare_cached(UPSERT_RUN_SQL)?;
                for (run, allowlist_json, checkpoint_json, proof_card_json, race_json) in
                    &encoded_runs
                {
                    upsert_stmt.execute(params![
                        run.id,
                        run.batch_id,
                        run.race_id,
                        run.take_id,
                        run.project_root,
                        run.title,
                        run.prompt,
                        run.provider,
                        run.model,
                        run.branch,
                        run.worktree_path,
                        run.base_commit,
                        i64::from(run.isolated_worktree),
                        run.state.as_str(),
                        run.spend_cap_micro_usd,
                        run.spent_micro_usd,
                        run.in_flight_estimate_micro_usd,
                        run.egress_profile.as_str(),
                        allowlist_json,
                        run.egress_allowed,
                        run.egress_blocked,
                        run.gate_blocked,
                        run.last_tool_call,
                        checkpoint_json,
                        proof_card_json,
                        race_json,
                        run.error_message,
                        i64::from(run.archived),
                        run.created_ms,
                        run.updated_ms,
                    ])?;
                }
            }

            if !encoded_events.is_empty() {
                let mut max_seq_stmt = tx.prepare_cached(
                    "SELECT COALESCE(MAX(seq), 0) FROM walkaway_events WHERE run_id = ?1",
                )?;
                let mut insert_ev_stmt = tx.prepare_cached(
                    "INSERT INTO walkaway_events (run_id, seq, kind, created_ms, payload)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                let mut next_seq_by_run: HashMap<&str, u64> = HashMap::new();
                for (run_id, kind, ts, payload) in &encoded_events {
                    let seq_entry = match next_seq_by_run.get_mut(*run_id) {
                        Some(v) => v,
                        None => {
                            let cur: u64 = max_seq_stmt.query_row([*run_id], |r| r.get(0))?;
                            next_seq_by_run.entry(*run_id).or_insert(cur)
                        }
                    };
                    *seq_entry += 1;
                    let seq = *seq_entry;
                    insert_ev_stmt.execute(params![run_id, seq, kind, ts, payload])?;
                }
            }

            if !archive_ids.is_empty() {
                let mut arch_stmt = tx.prepare_cached(
                    "UPDATE walkaway_runs SET archived = 1, updated_ms = ?2 WHERE id = ?1",
                )?;
                for run_id in archive_ids {
                    arch_stmt.execute(params![run_id, now])?;
                }
            }
            Ok(())
        })
    }

    /// Read append-only Walk Away events for a set of runs inside ONE snapshot transaction
    /// (eliminates startup N+1 queries during crash/relaunch hydration).
    pub fn list_walkaway_events_batch(
        &self,
        run_ids: &[String],
        per_run_limit: usize,
    ) -> Result<HashMap<String, Vec<StoredWalkAwayEvent>>> {
        let mut out: HashMap<String, Vec<StoredWalkAwayEvent>> =
            HashMap::with_capacity(run_ids.len());
        if run_ids.is_empty() {
            return Ok(out);
        }
        let cap = i64::try_from(per_run_limit.clamp(1, 2000)).unwrap_or(1000);
        self.read(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT run_id, seq, kind, created_ms, payload
                 FROM walkaway_events
                 WHERE run_id = ?1
                 ORDER BY seq ASC
                 LIMIT ?2",
            )?;
            for id in run_ids {
                let rows = stmt.query_map(params![id, cap], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, u64>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })?;
                let mut vec = Vec::new();
                for item in rows {
                    let (run_id, seq, kind, created_ms, payload_str) = item?;
                    let event: RunEvent = serde_json::from_str(&payload_str).map_err(|err| {
                        StoreError::Corrupt(format!("corrupt walkaway event: {err}"))
                    })?;
                    vec.push(StoredWalkAwayEvent {
                        run_id,
                        seq,
                        kind,
                        created_ms,
                        event,
                    });
                }
                out.insert(id.clone(), vec);
            }
            Ok(out)
        })
    }

    /// Soft-archive a Walk Away run while keeping its append-only audit log intact.
    pub fn archive_walkaway_run(&self, run_id: &str) -> Result<bool> {
        let now = self.now_ms();
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE walkaway_runs SET archived = 1, updated_ms = ?2 WHERE id = ?1",
                params![run_id, now],
            )?;
            Ok(changed > 0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::walkaway::{OverrideScope, SpendFuseState};

    fn sample_run(id: &str) -> StoredWalkAwayRun {
        StoredWalkAwayRun {
            id: id.to_string(),
            batch_id: None,
            race_id: None,
            take_id: Some("tk_01".to_string()),
            project_root: "/tmp/project".to_string(),
            title: "Fix retry bug".to_string(),
            prompt: "Fix retry bug".to_string(),
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
            branch: "recode/fix-retry-bug-01".to_string(),
            worktree_path: "/tmp/project/.recode/worktrees/wa-01".to_string(),
            base_commit: Some("deadbeef".to_string()),
            isolated_worktree: true,
            state: WalkAwayRunState::FuseBlown,
            spend_cap_micro_usd: 100_000,
            spent_micro_usd: Some(100_000),
            in_flight_estimate_micro_usd: 0,
            egress_profile: EgressProfile::Offline,
            egress_allowlist: Vec::new(),
            egress_allowed: 1,
            egress_blocked: 2,
            gate_blocked: 1,
            last_tool_call: Some("execute_command".to_string()),
            checkpoint: Some(RunCheckpoint {
                run_id: id.to_string(),
                take_id: Some("tk_01".to_string()),
                worktree_path: "/tmp/project/.recode/worktrees/wa-01".to_string(),
                branch: "recode/fix-retry-bug-01".to_string(),
                base_commit: Some("deadbeef".to_string()),
                spent_micro_usd: Some(100_000),
                cap_micro_usd: 100_000,
                completed_requests: 3,
                failed_requests: 0,
                requested_output_tokens: 1200,
                last_tool_call: Some("execute_command".to_string()),
                transcript_len: 14,
                saved_ms: 1_700_000_000_000,
            }),
            proof_card: None,
            race: None,
            error_message: None,
            archived: false,
            created_ms: 1_700_000_000_000,
            updated_ms: 1_700_000_000_500,
        }
    }

    #[test]
    fn walkaway_runs_and_events_survive_store_reopen_and_stay_append_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("recode.db");
        {
            let store = Store::open(&db).unwrap();
            let run = sample_run("wa-01");
            store.upsert_walkaway_run(&run).unwrap();
            let seq1 = store
                .append_walkaway_event(&RunEvent::StateChanged {
                    run_id: "wa-01".into(),
                    seq: 1,
                    timestamp_ms: 1_700_000_000_000,
                    from: None,
                    to: WalkAwayRunState::Running,
                    reason: None,
                })
                .unwrap();
            let seq2 = store
                .append_walkaway_event(&RunEvent::PolicyOverride {
                    run_id: "wa-01".into(),
                    seq: 2,
                    timestamp_ms: 1_700_000_000_100,
                    source: "orbd".into(),
                    target: "docs.rs".into(),
                    scope: OverrideScope::AllowOnce,
                })
                .unwrap();
            let seq3 = store
                .append_walkaway_event(&RunEvent::SpendTick {
                    run_id: "wa-01".into(),
                    seq: 3,
                    timestamp_ms: 1_700_000_000_200,
                    fuse: SpendFuseState {
                        spent_micro_usd: Some(100_000),
                        cap_micro_usd: 100_000,
                        in_flight_estimate_micro_usd: 0,
                        remaining_micro_usd: Some(0),
                        burn_rate_micro_usd_per_min: Some(60_000),
                        tripped: true,
                        trip_reason: Some("spend_limit".into()),
                        last_tool_call: Some("execute_command".into()),
                        spend_ticks_micro_usd: vec![50_000, 100_000],
                    },
                })
                .unwrap();
            assert_eq!((seq1, seq2, seq3), (1, 2, 3));
        }

        // Reopen fresh store (simulates quitting and reopening Field).
        let reopened = Store::open(&db).unwrap();
        let loaded = reopened.get_walkaway_run("wa-01").unwrap().unwrap();
        assert_eq!(loaded.state, WalkAwayRunState::FuseBlown);
        assert_eq!(loaded.spend_cap_micro_usd, 100_000);
        assert_eq!(loaded.egress_allowed, 1);
        assert_eq!(loaded.egress_blocked, 2);
        assert!(loaded.checkpoint.is_some());

        let events = reopened.list_walkaway_events("wa-01", 0, 100).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].kind, "state_changed");
        assert_eq!(events[1].kind, "policy_override");
        assert_eq!(events[2].kind, "spend_tick");

        // Archiving hides from default list without deleting immutable events.
        assert!(reopened.archive_walkaway_run("wa-01").unwrap());
        assert!(
            reopened
                .list_walkaway_runs(Some("/tmp/project"), false, 50)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            reopened
                .list_walkaway_runs(Some("/tmp/project"), true, 50)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            reopened
                .list_walkaway_events("wa-01", 0, 100)
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn batch_commit_and_batch_hydration_preserve_monotonic_seq_across_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("batch.db")).unwrap();
        let r1 = sample_run("wa-b1");
        let r2 = sample_run("wa-b2");
        let events = vec![
            RunEvent::StateChanged {
                run_id: "wa-b1".into(),
                seq: 1,
                timestamp_ms: 100,
                from: None,
                to: WalkAwayRunState::Running,
                reason: None,
            },
            RunEvent::StateChanged {
                run_id: "wa-b2".into(),
                seq: 1,
                timestamp_ms: 101,
                from: None,
                to: WalkAwayRunState::Running,
                reason: None,
            },
            RunEvent::StateChanged {
                run_id: "wa-b1".into(),
                seq: 2,
                timestamp_ms: 102,
                from: Some(WalkAwayRunState::Running),
                to: WalkAwayRunState::Completed,
                reason: None,
            },
        ];
        store
            .record_walkaway_batch(&[r1.clone(), r1, r2], &events, &[])
            .unwrap();
        let map = store
            .list_walkaway_events_batch(&["wa-b1".into(), "wa-b2".into()], 100)
            .unwrap();
        assert_eq!(map["wa-b1"].len(), 2);
        assert_eq!((map["wa-b1"][0].seq, map["wa-b1"][1].seq), (1, 2));
        assert_eq!(map["wa-b2"].len(), 1);
        assert_eq!(map["wa-b2"][0].seq, 1);
    }
}
