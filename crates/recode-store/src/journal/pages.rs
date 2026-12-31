//! A take's history piece by piece, for whoever keeps an index of it.
//!
//! Everything here reads on from a place that the caller remembers, so a long take is never read whole again to find
//! what is new in it.
//!
//! # Limits
//!
//! - A row can change after it was read: a run ends, a model call gets its answer. Read it again until it has ended.

use super::{CALL_COLUMNS, ModelCallRecord, RUN_COLUMNS, RunRecord, query_calls, query_runs};
use crate::store::{Result, Store};
use crate::takes::{parse_message_id, require_take_exists};
use recode_core::{MessageId, RunId, TakeId};
use rusqlite::params;

/// What is known of a stored message without reading it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageMark {
    /// Position in the take, from 1.
    pub seq: u64,
    /// The message's id.
    pub id: MessageId,
    /// Whether it has the role of the user, which tool results have too.
    pub is_user: bool,
    /// Why it exists, as [`recode_core::MessageKind`] is written.
    pub kind: String,
    /// When it was stored, in milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// How long its JSON is.
    pub bytes: u64,
}

impl Store {
    /// Every run of a take, oldest first.
    pub fn runs(&self, take: &TakeId) -> Result<Vec<RunRecord>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            query_runs(
                conn,
                &format!("SELECT {RUN_COLUMNS} FROM runs WHERE take_id = ?1 ORDER BY seq"),
                [take.as_str()],
            )
        })
    }

    /// The runs of a take after its run number `seq`, oldest first, at most `limit` of them.
    pub fn runs_after(&self, take: &TakeId, seq: u64, limit: u32) -> Result<Vec<RunRecord>> {
        self.read(|conn| {
            query_runs(
                conn,
                &format!(
                    "SELECT {RUN_COLUMNS} FROM runs WHERE take_id = ?1 AND seq > ?2 \
                     ORDER BY seq LIMIT ?3"
                ),
                params![take.as_str(), seq, limit],
            )
        })
    }

    /// Every model call of one run, oldest first.
    pub fn model_calls_of(&self, run: &RunId) -> Result<Vec<ModelCallRecord>> {
        self.read(|conn| {
            query_calls(
                conn,
                &format!("SELECT {CALL_COLUMNS} FROM model_calls WHERE run_id = ?1 ORDER BY step"),
                [run.as_str()],
            )
        })
    }

    /// Like [`Store::messages_after`], with what is known of each message without reading it.
    pub fn marks_after(
        &self,
        take: &TakeId,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<MessageMark>> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(
                "SELECT seq, id, role = 'user', kind, created_ms, octet_length(body) FROM messages \
                 WHERE take_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            )?;
            let mut rows = statement.query(params![take.as_str(), after_seq, limit])?;
            let mut marks = Vec::new();
            while let Some(row) = rows.next()? {
                marks.push(MessageMark {
                    seq: row.get(0)?,
                    id: parse_message_id(&row.get::<_, String>(1)?)?,
                    is_user: row.get(2)?,
                    kind: row.get(3)?,
                    created_ms: row.get(4)?,
                    bytes: row.get(5)?,
                });
            }
            Ok(marks)
        })
    }
}
