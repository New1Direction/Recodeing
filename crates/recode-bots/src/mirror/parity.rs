//! Parity verification between SQLite `bots.db` and the opt-in `bots.fastdb` shadow mirror.

use super::{EVENT_CHUNK_LIMIT, FastDbMirror, MirroredEventPayload, SCOPE_EVENTS, SCOPE_RUNS};
use crate::error::{BotsError, Result};
use crate::model::{Event, Run};
use crate::store::runs;
use rusqlite::{Connection, Row, params};
use serde::Serialize;
use std::collections::BTreeMap;

/// Result of comparing SQLite `bots.db` against `bots.fastdb`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ParityReport {
    pub ok: bool,
    pub bots_checked: usize,
    pub events_checked: usize,
    pub runs_checked: usize,
    pub mismatches: Vec<String>,
}

impl FastDbMirror {
    /// Verify 100% parity between committed SQLite `bot_events` + `bot_runs` and `bots.fastdb`.
    pub fn verify_parity(&self, conn: &Connection) -> Result<ParityReport> {
        #[cfg(not(unix))]
        {
            let _ = conn;
            Err(BotsError::FastDb(
                "fastDB shadow mirror is only supported on Unix".to_owned(),
            ))
        }

        #[cfg(unix)]
        {
            let inner = self
                .inner
                .lock()
                .map_err(|_| BotsError::FastDb("mirror mutex poisoned".to_owned()))?;
            let db = inner.store.db();
            db.verify()
                .map_err(|e| BotsError::FastDb(format!("fastdb verify: {e}")))?;
            let r = db
                .read()
                .map_err(|e| BotsError::FastDb(format!("fastdb read: {e}")))?;
            inner
                .store
                .verify(&r)
                .map_err(|e| BotsError::FastDb(format!("fastdb store verify: {e}")))?;

            let mut report = ParityReport {
                ok: true,
                ..ParityReport::default()
            };

            // 1. Compare all bot_events with seq > start_sqlite_seq grouped by bot_id, including
            //    bots with zero SQLite events (detects any phantom events in fastDB).
            let mut sqlite_by_bot: BTreeMap<String, Vec<Event>> = BTreeMap::new();
            {
                let mut stmt = conn.prepare("SELECT id FROM bots")?;
                let bot_ids = stmt.query_map([], |row| row.get::<_, String>(0))?;
                for bot_id in bot_ids {
                    sqlite_by_bot.entry(bot_id?).or_default();
                }
            }
            let mut cursor = inner.cursor.start_sqlite_seq;
            loop {
                let page = fetch_events_after(conn, cursor, EVENT_CHUNK_LIMIT)?;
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
                        .map_err(|e| BotsError::FastDb(format!("fastdb replay({bot_id}): {e}")))?;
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
                        report
                            .mismatches
                            .push(format!("bot {bot_id} seq {}: kind mismatch", sq.seq));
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
                                report
                                    .mismatches
                                    .push(format!("bot {bot_id} seq {}: payload mismatch", sq.seq));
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
            let sqlite_runs = runs::list_all(conn)?;
            let mut fastdb_runs: BTreeMap<String, Run> = BTreeMap::new();
            let mut after: Vec<u8> = Vec::new();
            loop {
                let page = inner
                    .store
                    .prefix(&r, SCOPE_RUNS, b"", 0, 512, &after)
                    .map_err(|e| BotsError::FastDb(format!("fastdb prefix(bot_runs): {e}")))?;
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
                    Some(_) => report.mismatches.push(format!(
                        "run {key}: fields differ between sqlite and fastdb"
                    )),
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

pub(super) fn fetch_events_after(
    conn: &Connection,
    after_seq: i64,
    limit: i64,
) -> Result<Vec<Event>> {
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
