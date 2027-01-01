//! Opt-in dual-write shadow mirror from `bots.db` (`bot_events` + `bot_runs`) to `fastDB`.
//!
//! SQLite remains the sole source of truth:
//! - Disabled by default (`RECODE_BOTS_FASTDB=0` or unset); when disabled, no `bots.fastdb` file
//!   is opened or created.
//! - Mirrors only committed SQLite rows post-commit, so rolled-back SQLite transactions never
//!   produce phantom entries in `fastDB` and redaction applied on SQLite insert is preserved.
//! - Strictly fail-open: every `fastDB` error is logged and counted without failing SQLite writes.
//! - Trips an in-process circuit breaker on `Corrupt`, `Full`, or repeated `Io` errors.

use crate::model::{Event, Run};
use crate::store::runs;
use rusqlite::{Connection, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[cfg(unix)]
use recode_ffi::fastdb::{
    FastDb, FastDbError, FastDbEventInput, FastDbOptions, FastDbStats, FastDbStatus, FastDbStore,
    FastDbSync,
};

const STORE_NAME: &str = "bots";
const SCOPE_EVENTS: &[u8] = b"bot_events";
const SCOPE_RUNS: &[u8] = b"bot_runs";
const SCOPE_META: &[u8] = b"mirror_meta";
const KEY_CURSOR: &[u8] = b"cursor";
const EVENT_CHUNK_LIMIT: i64 = 1000;
const MAX_CONSECUTIVE_IO_ERRORS: u32 = 5;
const MAX_LATENCY_SAMPLES: usize = 256;
const DEFAULT_MAP_SIZE: u64 = 256 << 20;
const DEFAULT_CHECKPOINT_BYTES: u64 = 4 << 20;

/// Sync durability setting for the shadow mirror.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorSync {
    /// Flush only at checkpoints (default; SQLite already does `synchronous=FULL`).
    #[default]
    Normal,
    /// Full flush (`F_FULLFSYNC` on macOS, `fdatasync` on Linux) on every mirror commit.
    Full,
}

impl MirrorSync {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Full => "full",
        }
    }

    #[cfg(unix)]
    fn to_fastdb(self) -> FastDbSync {
        match self {
            Self::Normal => FastDbSync::Normal,
            Self::Full => FastDbSync::Full,
        }
    }
}

/// Configuration for the fastDB shadow mirror, parsed from environment variables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorConfig {
    pub enabled: bool,
    pub sync: MirrorSync,
}

impl MirrorConfig {
    /// Parse `RECODE_BOTS_FASTDB` (default off) and `RECODE_BOTS_FASTDB_SYNC` (default `normal`).
    pub fn from_env() -> Self {
        let enabled = std::env::var("RECODE_BOTS_FASTDB").ok();
        let sync = std::env::var("RECODE_BOTS_FASTDB_SYNC").ok();
        Self::from_env_values(enabled.as_deref(), sync.as_deref())
    }

    /// Pure parser for testing without mutating process environment variables.
    pub fn from_env_values(enabled_val: Option<&str>, sync_val: Option<&str>) -> Self {
        let enabled = matches!(
            enabled_val.map(str::trim),
            Some("1" | "on" | "true" | "TRUE" | "yes")
        );
        let sync = match sync_val.map(str::trim) {
            Some("full" | "FULL") => MirrorSync::Full,
            _ => MirrorSync::Normal,
        };
        Self { enabled, sync }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct MirrorCursor {
    start_sqlite_seq: i64,
    last_sqlite_seq: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct MirroredEventPayload {
    sqlite_seq: i64,
    task_id: Option<String>,
    actor: String,
    text: String,
    data: serde_json::Value,
}

/// Rolling latency percentiles in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LatencySummaryUs {
    pub samples: usize,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub max: u64,
}

fn summarize_us(samples: &[u64]) -> LatencySummaryUs {
    if samples.is_empty() {
        return LatencySummaryUs::default();
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let pick = |p: f64| -> u64 {
        let idx = ((sorted.len() - 1) as f64 * p) as usize;
        sorted[idx.min(sorted.len() - 1)]
    };
    LatencySummaryUs {
        samples: sorted.len(),
        p50: pick(0.50),
        p95: pick(0.95),
        p99: pick(0.99),
        max: *sorted.last().unwrap_or(&0),
    }
}

fn push_bounded(buf: &mut Vec<u64>, val: u64) {
    if buf.len() >= MAX_LATENCY_SAMPLES {
        buf.remove(0);
    }
    buf.push(val);
}

/// Snapshot of mirror metrics for observability and benchmarking.
#[derive(Clone, Debug, Default, Serialize)]
pub struct MirrorMetricsSnapshot {
    pub sync_calls: u64,
    pub writes_ok: u64,
    pub writes_err: u64,
    pub skipped_locked: u64,
    pub events_mirrored: u64,
    pub runs_mirrored: u64,
    pub batches_written: u64,
    pub last_sqlite_seq: i64,
    pub start_sqlite_seq: i64,
    pub lag_events: i64,
    pub sqlite_read_us: LatencySummaryUs,
    pub fastdb_write_us: LatencySummaryUs,
    pub last_error: Option<String>,
}

/// Result of comparing SQLite `bots.db` against `bots.fastdb`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ParityReport {
    pub ok: bool,
    pub bots_checked: usize,
    pub events_checked: usize,
    pub runs_checked: usize,
    pub mismatches: Vec<String>,
}

#[derive(Default)]
struct MetricsState {
    sync_calls: u64,
    writes_ok: u64,
    writes_err: u64,
    skipped_locked: u64,
    events_mirrored: u64,
    runs_mirrored: u64,
    batches_written: u64,
    sqlite_read_us: Vec<u64>,
    fastdb_write_us: Vec<u64>,
    last_error: Option<String>,
}

#[cfg(unix)]
struct MirrorInner {
    store: FastDbStore,
    cursor: MirrorCursor,
    run_digests: HashMap<String, Vec<u8>>,
    consecutive_io_errors: u32,
    metrics: MetricsState,
}

/// Process-wide handle for mirroring `bots.db` runs and events into `bots.fastdb`.
pub struct FastDbMirror {
    path: PathBuf,
    sync_mode: MirrorSync,
    tripped: AtomicBool,
    #[cfg(unix)]
    inner: Mutex<MirrorInner>,
}

impl FastDbMirror {
    /// Open or create `<data_dir>/bots.fastdb` if `config.enabled` is true.
    ///
    /// Fail-open helper: returns `Ok(None)` when disabled; logs and returns `Err` only to the
    /// caller that decides whether to degrade gracefully.
    pub fn open(path: PathBuf, sync_mode: MirrorSync) -> std::result::Result<Self, String> {
        #[cfg(not(unix))]
        {
            let _ = (path, sync_mode);
            Err("fastDB shadow mirror is only supported on Unix".to_owned())
        }

        #[cfg(unix)]
        {
            let opts = FastDbOptions {
                sync: sync_mode.to_fastdb(),
                map_size: DEFAULT_MAP_SIZE,
                checkpoint_bytes: DEFAULT_CHECKPOINT_BYTES,
                memory_limit: 0,
                check_on_open: true,
            };
            let db = FastDb::open(&path, opts).map_err(|e| e.to_string())?;
            let store = db.open_store(STORE_NAME).map_err(|e| e.to_string())?;

            let (cursor, run_digests) = {
                let r = db.read().map_err(|e| e.to_string())?;
                let cursor = store
                    .get(&r, SCOPE_META, KEY_CURSOR, 0)
                    .and_then(|rec| serde_json::from_slice::<MirrorCursor>(&rec.value).ok())
                    .unwrap_or_default();

                let mut digests = HashMap::new();
                let mut after: Vec<u8> = Vec::new();
                loop {
                    let page = store
                        .prefix(&r, SCOPE_RUNS, b"", 0, 512, &after)
                        .map_err(|e| e.to_string())?;
                    if page.is_empty() {
                        break;
                    }
                    for rec in &page {
                        if let Ok(run) = serde_json::from_slice::<Run>(&rec.value) {
                            digests.insert(run.id, rec.value.clone());
                        }
                    }
                    if page.len() < 512 {
                        break;
                    }
                    after = page[page.len() - 1].key.clone();
                }
                (cursor, digests)
            };

            Ok(Self {
                path,
                sync_mode,
                tripped: AtomicBool::new(false),
                inner: Mutex::new(MirrorInner {
                    store,
                    cursor,
                    run_digests,
                    consecutive_io_errors: 0,
                    metrics: MetricsState::default(),
                }),
            })
        }
    }

    /// Path to `bots.fastdb`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the fail-safe circuit breaker has tripped.
    pub fn is_tripped(&self) -> bool {
        self.tripped.load(Ordering::Acquire)
    }

    /// Mirror any newly committed SQLite `bot_events` and updated `bot_runs` into `bots.fastdb`.
    ///
    /// Strictly fail-open: never returns an error and never mutates SQLite.
    pub fn sync_from_sqlite(&self, conn: &Connection) {
        if self.is_tripped() {
            return;
        }

        #[cfg(unix)]
        {
            let Ok(mut inner) = self.inner.lock() else {
                self.tripped.store(true, Ordering::Release);
                tracing::error!("fastDB mirror mutex poisoned; tripping circuit breaker");
                return;
            };
            inner.metrics.sync_calls = inner.metrics.sync_calls.saturating_add(1);

            if let Err(err) = self.sync_locked(&mut inner, conn) {
                self.record_error(&mut inner, err);
            }
        }
        #[cfg(not(unix))]
        let _ = conn;
    }

    #[cfg(unix)]
    fn sync_locked(
        &self,
        inner: &mut MirrorInner,
        conn: &Connection,
    ) -> std::result::Result<(), MirrorOpError> {
        let mut synced_runs = false;

        loop {
            let read_start = Instant::now();
            let new_events = fetch_events_after(conn, inner.cursor.last_sqlite_seq, EVENT_CHUNK_LIMIT)
                .map_err(MirrorOpError::Sqlite)?;

            let changed_runs: Vec<(String, String, u64, Vec<u8>)> = if !synced_runs {
                synced_runs = true;
                let all_runs = runs::list_all(conn).map_err(MirrorOpError::Sqlite)?;
                let mut diff = Vec::new();
                for run in all_runs {
                    let bytes = serde_json::to_vec(&run)
                        .map_err(|e| MirrorOpError::Encode(e.to_string()))?;
                    if inner.run_digests.get(&run.id).map(Vec::as_slice) != Some(bytes.as_slice()) {
                        let ts = run
                            .ended_at_ms
                            .unwrap_or(run.heartbeat_at_ms)
                            .max(run.started_at_ms)
                            .max(0) as u64;
                        let key = format!("{}/{}", run.bot_id, run.id);
                        diff.push((run.id, key, ts, bytes));
                    }
                }
                diff
            } else {
                Vec::new()
            };
            let read_us = read_start.elapsed().as_micros() as u64;
            push_bounded(&mut inner.metrics.sqlite_read_us, read_us);

            if new_events.is_empty() && changed_runs.is_empty() {
                break;
            }

            // Prepare payloads before starting the fastDB write transaction.
            let mut per_bot: BTreeMap<String, Vec<(u64, String, Vec<u8>)>> = BTreeMap::new();
            let mut next_seq = inner.cursor.last_sqlite_seq;
            for ev in &new_events {
                if ev.seq > next_seq {
                    next_seq = ev.seq;
                }
                let payload = MirroredEventPayload {
                    sqlite_seq: ev.seq,
                    task_id: ev.task_id.clone(),
                    actor: ev.actor.clone(),
                    text: ev.text.clone(),
                    data: ev.data.clone(),
                };
                let bytes = serde_json::to_vec(&payload)
                    .map_err(|e| MirrorOpError::Encode(e.to_string()))?;
                let ts = ev.created_at_ms.max(0) as u64;
                per_bot
                    .entry(ev.bot_id.clone())
                    .or_default()
                    .push((ts, ev.kind.clone(), bytes));
            }

            let next_cursor = MirrorCursor {
                start_sqlite_seq: inner.cursor.start_sqlite_seq,
                last_sqlite_seq: next_seq,
            };
            let cursor_bytes = serde_json::to_vec(&next_cursor)
                .map_err(|e| MirrorOpError::Encode(e.to_string()))?;

            let write_start = Instant::now();
            let db = inner.store.db().clone();
            let mut w = db.write().map_err(MirrorOpError::FastDb)?;

            let mut batches_this_txn: u64 = 0;
            let mut events_this_txn: u64 = 0;
            for (bot_id, items) in &per_bot {
                let batch_inputs: Vec<FastDbEventInput<'_>> = items
                    .iter()
                    .map(|(ts, kind, payload)| FastDbEventInput {
                        scope: SCOPE_EVENTS,
                        run: bot_id.as_bytes(),
                        sequence: 0,
                        time: *ts,
                        kind: kind.as_bytes(),
                        payload: payload.as_slice(),
                    })
                    .collect();
                let res = inner
                    .store
                    .append_batch(&mut w, &batch_inputs)
                    .map_err(MirrorOpError::FastDb)?;
                batches_this_txn = batches_this_txn.saturating_add(1);
                events_this_txn = events_this_txn.saturating_add(res.inserted);
            }

            for (_, key, ts, bytes) in &changed_runs {
                inner
                    .store
                    .put(&mut w, SCOPE_RUNS, key.as_bytes(), bytes, *ts)
                    .map_err(MirrorOpError::FastDb)?;
            }

            inner
                .store
                .put(
                    &mut w,
                    SCOPE_META,
                    KEY_CURSOR,
                    &cursor_bytes,
                    next_seq.max(0) as u64,
                )
                .map_err(MirrorOpError::FastDb)?;

            w.commit().map_err(MirrorOpError::FastDb)?;
            let write_us = write_start.elapsed().as_micros() as u64;

            // Commit succeeded: update in-memory cursor, digests, and metrics.
            inner.cursor = next_cursor;
            for (run_id, _, _, bytes) in changed_runs {
                inner.run_digests.insert(run_id, bytes);
                inner.metrics.runs_mirrored = inner.metrics.runs_mirrored.saturating_add(1);
            }
            inner.consecutive_io_errors = 0;
            inner.metrics.writes_ok = inner.metrics.writes_ok.saturating_add(1);
            inner.metrics.batches_written = inner
                .metrics
                .batches_written
                .saturating_add(batches_this_txn);
            inner.metrics.events_mirrored = inner
                .metrics
                .events_mirrored
                .saturating_add(events_this_txn);
            push_bounded(&mut inner.metrics.fastdb_write_us, write_us);

            if (new_events.len() as i64) < EVENT_CHUNK_LIMIT {
                break;
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    fn record_error(&self, inner: &mut MirrorInner, err: MirrorOpError) {
        inner.metrics.writes_err = inner.metrics.writes_err.saturating_add(1);
        inner.metrics.last_error = Some(err.to_string());

        if let MirrorOpError::FastDb(ref fdb_err) = err {
            match fdb_err.status() {
                Some(FastDbStatus::Locked) => {
                    inner.metrics.skipped_locked = inner.metrics.skipped_locked.saturating_add(1);
                    tracing::warn!(error = %err, "fastDB mirror skipped write (database locked)");
                    return;
                }
                Some(FastDbStatus::Corrupt | FastDbStatus::Full) => {
                    self.tripped.store(true, Ordering::Release);
                    tracing::error!(
                        error = %err,
                        "fastDB mirror hit fatal error; circuit breaker tripped, SQLite remains primary"
                    );
                    return;
                }
                Some(FastDbStatus::Io) => {
                    inner.consecutive_io_errors = inner.consecutive_io_errors.saturating_add(1);
                    if inner.consecutive_io_errors >= MAX_CONSECUTIVE_IO_ERRORS {
                        self.tripped.store(true, Ordering::Release);
                        tracing::error!(
                            error = %err,
                            consecutive = inner.consecutive_io_errors,
                            "fastDB mirror hit repeated I/O errors; circuit breaker tripped"
                        );
                        return;
                    }
                }
                _ => {}
            }
        }
        tracing::warn!(error = %err, "fastDB shadow mirror sync failed; SQLite remains primary");
    }

    /// Snapshot metrics, optionally computing event lag against `conn`.
    pub fn metrics(&self, conn: Option<&Connection>) -> MirrorMetricsSnapshot {
        #[cfg(not(unix))]
        {
            let _ = conn;
            MirrorMetricsSnapshot::default()
        }

        #[cfg(unix)]
        {
            let Ok(inner) = self.inner.lock() else {
                return MirrorMetricsSnapshot {
                    last_error: Some("mirror mutex poisoned".to_owned()),
                    ..MirrorMetricsSnapshot::default()
                };
            };
            let sqlite_max = conn
                .and_then(|c| {
                    c.query_row("SELECT COALESCE(MAX(seq), 0) FROM bot_events", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .ok()
                })
                .unwrap_or(inner.cursor.last_sqlite_seq);
            MirrorMetricsSnapshot {
                sync_calls: inner.metrics.sync_calls,
                writes_ok: inner.metrics.writes_ok,
                writes_err: inner.metrics.writes_err,
                skipped_locked: inner.metrics.skipped_locked,
                events_mirrored: inner.metrics.events_mirrored,
                runs_mirrored: inner.metrics.runs_mirrored,
                batches_written: inner.metrics.batches_written,
                last_sqlite_seq: inner.cursor.last_sqlite_seq,
                start_sqlite_seq: inner.cursor.start_sqlite_seq,
                lag_events: (sqlite_max - inner.cursor.last_sqlite_seq).max(0),
                sqlite_read_us: summarize_us(&inner.metrics.sqlite_read_us),
                fastdb_write_us: summarize_us(&inner.metrics.fastdb_write_us),
                last_error: inner.metrics.last_error.clone(),
            }
        }
    }

    /// Storage stats from `fastdb_stats`, if available.
    #[cfg(unix)]
    pub fn stats(&self) -> Option<FastDbStats> {
        let inner = self.inner.lock().ok()?;
        inner.store.db().stats().ok()
    }

    /// JSON health/metrics block for `/api/bots/status`.
    pub fn status_json(&self, conn: Option<&Connection>) -> serde_json::Value {
        let metrics = self.metrics(conn);
        let state = if self.is_tripped() {
            "tripped"
        } else {
            "active"
        };
        #[cfg(unix)]
        let stats = self.stats();
        #[cfg(not(unix))]
        let stats: Option<()> = None;

        json!({
            "enabled": true,
            "state": state,
            "sync": self.sync_mode.as_str(),
            "path": self.path.display().to_string(),
            "metrics": metrics,
            "stats": stats,
        })
    }

    /// Verify 100% parity between committed SQLite `bot_events` + `bot_runs` and `bots.fastdb`.
    pub fn verify_parity(&self, conn: &Connection) -> std::result::Result<ParityReport, String> {
        #[cfg(not(unix))]
        {
            let _ = conn;
            Err("fastDB shadow mirror is only supported on Unix".to_owned())
        }

        #[cfg(unix)]
        {
            let inner = self
                .inner
                .lock()
                .map_err(|_| "mirror mutex poisoned".to_owned())?;
            let db = inner.store.db();
            db.verify().map_err(|e| format!("fastdb verify: {e}"))?;
            let r = db.read().map_err(|e| format!("fastdb read: {e}"))?;
            inner
                .store
                .verify(&r)
                .map_err(|e| format!("fastdb store verify: {e}"))?;

            let mut report = ParityReport {
                ok: true,
                ..ParityReport::default()
            };

            // 1. Compare all bot_events with seq > start_sqlite_seq grouped by bot_id, including
            //    bots with zero SQLite events (detects any phantom events in fastDB).
            let mut sqlite_by_bot: BTreeMap<String, Vec<Event>> = BTreeMap::new();
            {
                let mut stmt = conn
                    .prepare("SELECT id FROM bots")
                    .map_err(|e| format!("sqlite bots read: {e}"))?;
                let bot_ids = stmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(|e| format!("sqlite bots query: {e}"))?;
                for bot_id in bot_ids {
                    let id = bot_id.map_err(|e| format!("sqlite bot id: {e}"))?;
                    sqlite_by_bot.entry(id).or_default();
                }
            }
            let mut cursor = inner.cursor.start_sqlite_seq;
            loop {
                let page = fetch_events_after(conn, cursor, EVENT_CHUNK_LIMIT)
                    .map_err(|e| format!("sqlite events read: {e}"))?;
                if page.is_empty() {
                    break;
                }
                for ev in page {
                    cursor = ev.seq;
                    sqlite_by_bot.entry(ev.bot_id.clone()).or_default().push(ev);
                }
            }

            report.bots_checked = sqlite_by_bot.len();
            for (bot_id, expected) in &sqlite_by_bot {
                let mut replayed = Vec::new();
                let mut after = 0u64;
                loop {
                    let page = inner
                        .store
                        .replay(&r, SCOPE_EVENTS, bot_id.as_bytes(), after, 512)
                        .map_err(|e| format!("fastdb replay({bot_id}): {e}"))?;
                    if page.is_empty() {
                        break;
                    }
                    after = page[page.len() - 1].sequence;
                    let page_len = page.len();
                    replayed.extend(page);
                    if page_len < 512 {
                        break;
                    }
                }
                if replayed.len() != expected.len() {
                    report.mismatches.push(format!(
                        "bot {bot_id}: event count mismatch (sqlite={}, fastdb={})",
                        expected.len(),
                        replayed.len()
                    ));
                    continue;
                }
                for (idx, (sq, fd)) in expected.iter().zip(replayed.iter()).enumerate() {
                    report.events_checked += 1;
                    let expected_seq = (idx as u64) + 1;
                    if fd.sequence != expected_seq {
                        report.mismatches.push(format!(
                            "bot {bot_id} idx {idx}: sequence {} != {}",
                            fd.sequence, expected_seq
                        ));
                    }
                    if fd.kind.as_slice() != sq.kind.as_bytes() {
                        report.mismatches.push(format!(
                            "bot {bot_id} seq {}: kind mismatch",
                            sq.seq
                        ));
                    }
                    if fd.time != sq.created_at_ms.max(0) as u64 {
                        report.mismatches.push(format!(
                            "bot {bot_id} seq {}: created_at_ms mismatch",
                            sq.seq
                        ));
                    }
                    match serde_json::from_slice::<MirroredEventPayload>(&fd.payload) {
                        Ok(parsed) => {
                            let expected_payload = MirroredEventPayload {
                                sqlite_seq: sq.seq,
                                task_id: sq.task_id.clone(),
                                actor: sq.actor.clone(),
                                text: sq.text.clone(),
                                data: sq.data.clone(),
                            };
                            if parsed != expected_payload {
                                report.mismatches.push(format!(
                                    "bot {bot_id} seq {}: payload mismatch",
                                    sq.seq
                                ));
                            }
                        }
                        Err(e) => report.mismatches.push(format!(
                            "bot {bot_id} seq {}: invalid payload json: {e}",
                            sq.seq
                        )),
                    }
                }
            }

            // 2. Compare all bot_runs.
            let sqlite_runs =
                runs::list_all(conn).map_err(|e| format!("sqlite runs read: {e}"))?;
            let mut fastdb_runs: BTreeMap<String, Run> = BTreeMap::new();
            let mut after: Vec<u8> = Vec::new();
            loop {
                let page = inner
                    .store
                    .prefix(&r, SCOPE_RUNS, b"", 0, 512, &after)
                    .map_err(|e| format!("fastdb prefix(bot_runs): {e}"))?;
                if page.is_empty() {
                    break;
                }
                for rec in &page {
                    let key = String::from_utf8_lossy(&rec.key).into_owned();
                    match serde_json::from_slice::<Run>(&rec.value) {
                        Ok(run) => {
                            fastdb_runs.insert(key, run);
                        }
                        Err(e) => report
                            .mismatches
                            .push(format!("run {key}: invalid json in fastdb: {e}")),
                    }
                }
                if page.len() < 512 {
                    break;
                }
                after = page[page.len() - 1].key.clone();
            }

            if fastdb_runs.len() != sqlite_runs.len() {
                report.mismatches.push(format!(
                    "bot_runs count mismatch (sqlite={}, fastdb={})",
                    sqlite_runs.len(),
                    fastdb_runs.len()
                ));
            }
            for sq_run in &sqlite_runs {
                report.runs_checked += 1;
                let key = format!("{}/{}", sq_run.bot_id, sq_run.id);
                match fastdb_runs.get(&key) {
                    Some(fd_run) if fd_run == sq_run => {}
                    Some(_) => report
                        .mismatches
                        .push(format!("run {key}: fields differ between sqlite and fastdb")),
                    None => report
                        .mismatches
                        .push(format!("run {key}: missing from fastdb")),
                }
            }

            report.ok = report.mismatches.is_empty();
            Ok(report)
        }
    }
}

#[cfg(unix)]
#[derive(Debug, thiserror::Error)]
enum MirrorOpError {
    #[error("sqlite read error: {0}")]
    Sqlite(crate::BotsError),
    #[error("fastDB error: {0}")]
    FastDb(FastDbError),
    #[error("json encode error: {0}")]
    Encode(String),
}

fn event_from_row(row: &Row<'_>) -> rusqlite::Result<(Event, String)> {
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

fn fetch_events_after(conn: &Connection, after_seq: i64, limit: i64) -> crate::Result<Vec<Event>> {
    let mut stmt = conn.prepare(
        "SELECT seq, bot_id, task_id, kind, actor, text, data_json, created_at_ms \
         FROM bot_events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![after_seq, limit], event_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        let (ev, data_json) = row?;
        let data = serde_json::from_str(&data_json)?;
        out.push(Event { data, ..ev });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_is_off_by_default_and_parses_overrides() {
        assert_eq!(
            MirrorConfig::from_env_values(None, None),
            MirrorConfig {
                enabled: false,
                sync: MirrorSync::Normal
            }
        );
        assert_eq!(
            MirrorConfig::from_env_values(Some("0"), Some("full")),
            MirrorConfig {
                enabled: false,
                sync: MirrorSync::Full
            }
        );
        assert_eq!(
            MirrorConfig::from_env_values(Some("1"), None),
            MirrorConfig {
                enabled: true,
                sync: MirrorSync::Normal
            }
        );
        assert_eq!(
            MirrorConfig::from_env_values(Some("true"), Some("full")),
            MirrorConfig {
                enabled: true,
                sync: MirrorSync::Full
            }
        );
    }
}
