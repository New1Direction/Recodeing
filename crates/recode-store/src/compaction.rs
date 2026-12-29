//! Checked, append-only compaction primitives. This module does not generate or redact summaries.

use crate::StoreError;
use crate::messages::{BouncePoint, IndexText, StoredMessage, append_in, query_messages};
use crate::store::{Result, Store};
use crate::takes::require_take_exists;
use recode_core::{Block, Message, MessageKind, Role, RunId, TakeId};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// The maximum number of effective guidance messages preserved by checked compaction.
pub const MAX_COMPACTION_GUIDANCE_MESSAGES: usize = 8;
/// The maximum complete stored JSON bytes of preserved guidance.
pub const MAX_COMPACTION_GUIDANCE_BYTES: u64 = 256 * 1024;
/// The maximum UTF-8 bytes of text in a checked compaction summary.
pub const MAX_COMPACTION_SUMMARY_BYTES: usize = 64 * 1024;
const MAX_SUMMARY_BLOCKS: usize = 16;

/// Append-only sequence counters identifying a take's observed context and run journal.
///
/// This detects supported appends and new runs; it is not a signature, content hash, or proof
/// against external database modification. Zero means no corresponding row exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextRevision {
    /// The last stored message sequence, or zero when there are no messages.
    pub last_message_seq: u64,
    /// The latest bounce number, or zero when none exists.
    pub last_bounce_n: u64,
    /// The latest run sequence, or zero when none exists.
    pub last_run_seq: u64,
}

/// Metadata and effective guidance observed in a single read transaction.
///
/// Guidance is unredacted stored content. The caller must check it and the proposed summary for
/// secrets before hashing, displaying, or writing them elsewhere. This snapshot does not inspect
/// the rest of the conversation or prove that a proposed summary covers it.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionSnapshot {
    /// Revision to pass to [`Store::bounce_if_unchanged`].
    pub revision: ContextRevision,
    /// Number of messages currently in the effective model context.
    pub context_messages: u64,
    /// Effective, supported guidance messages, oldest first.
    pub guidance: Vec<StoredMessage>,
}

/// An idle context and its revision read together, before redaction or filtering.
///
/// Messages can include secrets, reasoning, attachments and provider-specific data. The caller
/// must filter and redact them before displaying, hashing, or sending them anywhere.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionSource {
    /// Revision and effective guidance observed with `messages` in one transaction.
    pub snapshot: CompactionSnapshot,
    /// The entire current model context, ordered as [`Store::context`] returns it.
    pub messages: Vec<StoredMessage>,
}

/// A bounded, ordered page of the effective context and its observed revision.
///
/// Messages and guidance are unredacted. The next offset is a position in model-context order,
/// not a stored message sequence; a bounce summary can precede retained older messages.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionSourcePage {
    /// The revision and effective guidance observed with this page.
    pub snapshot: CompactionSnapshot,
    /// The stored messages in this page, in effective-context order.
    pub messages: Vec<StoredMessage>,
    /// The logical offset requested for this page.
    pub offset: u64,
    /// The logical offset for the next page, or `None` at the end.
    pub next_offset: Option<u64>,
}

fn snapshot_in(conn: &Connection, take: &TakeId) -> Result<CompactionSnapshot> {
    checked_snapshot(conn, take, None)
}

// The only exception to idle-only compaction is the owner of this exact running
// turn, between completed steps. All calls still have to have settled.
fn checked_snapshot(
    conn: &Connection,
    take: &TakeId,
    active: Option<(&RunId, &str)>,
) -> Result<CompactionSnapshot> {
    require_take_exists(conn, take)?;
    let revision: ContextRevision = conn.query_row(
        "SELECT COALESCE((SELECT MAX(seq) FROM messages WHERE take_id = ?1), 0), \
                COALESCE((SELECT MAX(n) FROM bounces WHERE take_id = ?1), 0), \
                COALESCE((SELECT MAX(seq) FROM runs WHERE take_id = ?1), 0)",
        [take.as_str()],
        |row| {
            Ok(ContextRevision {
                last_message_seq: row.get(0)?,
                last_bounce_n: row.get(1)?,
                last_run_seq: row.get(2)?,
            })
        },
    )?;
    // A call that a dead process left open stays open: its outcome is unknown for good. Once a later
    // run has finished, the conversation has an answer to it and is as settled as any other.
    let (run, owner) = active.unzip();
    let unresolved: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE take_id = ?1 AND state = 'running' \
                        AND (?2 IS NULL OR id != ?2 OR owner != ?3)) \
          OR EXISTS(SELECT 1 FROM model_calls WHERE take_id = ?1 AND state = 'sent') \
          OR EXISTS(SELECT 1 FROM tool_calls JOIN runs ON runs.id = tool_calls.run_id \
                    WHERE tool_calls.take_id = ?1 AND outcome IS NULL \
                      AND runs.state != 'interrupted')",
        params![take.as_str(), run.map(RunId::as_str), owner],
        |row| row.get(0),
    )?;
    let latest_ok: Option<bool> = conn
        .query_row(
            "SELECT CASE WHEN ?2 IS NULL THEN state = 'finished' \
                         ELSE state = 'running' AND id = ?2 AND owner = ?3 END \
             FROM runs WHERE take_id = ?1 ORDER BY seq DESC LIMIT 1",
            params![take.as_str(), run.map(RunId::as_str), owner],
            |row| row.get(0),
        )
        .optional()?;
    if unresolved || !latest_ok.unwrap_or(active.is_none()) {
        return Err(StoreError::ContextNotIdle);
    }

    let latest_bounce: Option<(u64, u64)> = conn
        .query_row(
            "SELECT from_seq, summary_seq FROM bounces WHERE take_id = ?1 ORDER BY n DESC LIMIT 1",
            [take.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (from_seq, context_messages) = if let Some((from_seq, summary_seq)) = latest_bounce {
        if from_seq == 0 || from_seq > summary_seq || summary_seq > revision.last_message_seq {
            return Err(StoreError::Corrupt(
                "the current bounce points outside the conversation".into(),
            ));
        }
        let retained: u64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE take_id = ?1 AND seq >= ?2 \
             AND seq NOT IN (SELECT summary_seq FROM bounces WHERE take_id = ?1)",
            params![take.as_str(), from_seq],
            |row| row.get(0),
        )?;
        (
            from_seq,
            retained.checked_add(1).ok_or_else(|| {
                StoreError::Corrupt("the current context count is too large".into())
            })?,
        )
    } else {
        let count: u64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE take_id = ?1",
            [take.as_str()],
            |row| row.get(0),
        )?;
        (1, count)
    };

    let mut statement = conn.prepare(
        "SELECT seq, length(CAST(body AS BLOB)) FROM messages \
         WHERE take_id = ?1 AND seq >= ?2 AND kind = 'harness' ORDER BY seq LIMIT ?3",
    )?;
    let guidance_limit = u64::try_from(MAX_COMPACTION_GUIDANCE_MESSAGES + 1)
        .map_err(|_| StoreError::BadBounce("the guidance limit is invalid".into()))?;
    let mut rows = statement.query(params![take.as_str(), from_seq, guidance_limit])?;
    let mut sequences = Vec::new();
    let mut remaining = MAX_COMPACTION_GUIDANCE_BYTES;
    while let Some(row) = rows.next()? {
        let seq: u64 = row.get(0)?;
        let bytes: u64 = row.get(1)?;
        if sequences.len() >= MAX_COMPACTION_GUIDANCE_MESSAGES || bytes > remaining {
            return Err(StoreError::BadBounce(
                "effective guidance exceeds the checked compaction limits".into(),
            ));
        }
        remaining -= bytes;
        sequences.push(seq);
    }
    drop(rows);
    drop(statement);
    let guidance = if let (Some(&first), Some(&last)) = (sequences.first(), sequences.last()) {
        query_messages(
            conn,
            take.as_str(),
            "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq >= ?2 AND seq <= ?3 \
             AND kind = 'harness' ORDER BY seq",
            params![take.as_str(), first, last],
        )?
    } else {
        Vec::new()
    };
    if guidance.len() != sequences.len() {
        return Err(StoreError::Corrupt(
            "effective guidance changed during inspection".into(),
        ));
    }
    if guidance.iter().any(|entry| {
        entry.message.role != Role::User
            || entry.message.meta.kind != MessageKind::Harness
            || entry.message.origin.is_some()
            || entry
                .message
                .blocks
                .iter()
                .any(|block| !matches!(block, Block::Text { .. }))
    }) {
        return Err(StoreError::BadBounce(
            "effective guidance contains unsupported message content".into(),
        ));
    }
    Ok(CompactionSnapshot {
        revision,
        context_messages,
        guidance,
    })
}

fn check_summary(summary: &Message) -> Result<()> {
    if summary.role != Role::User
        || summary.meta.kind != MessageKind::BounceSummary
        || summary.origin.is_some()
        || summary.meta.created_ms != 0
        || summary.meta.usage.is_some()
        || summary.meta.stop.is_some()
        || summary.blocks.is_empty()
        || summary.blocks.len() > MAX_SUMMARY_BLOCKS
    {
        return Err(StoreError::BadBounce(
            "the summary must be a new user text message".into(),
        ));
    }
    let mut bytes = 0usize;
    let mut nonempty = false;
    for block in &summary.blocks {
        let Block::Text { text } = block else {
            return Err(StoreError::BadBounce(
                "the summary must contain only text".into(),
            ));
        };
        bytes = bytes
            .checked_add(text.len())
            .ok_or_else(|| StoreError::BadBounce("the summary exceeds the text limit".into()))?;
        nonempty |= !text.trim().is_empty();
    }
    if !nonempty || bytes > MAX_COMPACTION_SUMMARY_BYTES {
        return Err(StoreError::BadBounce(
            "the summary is empty or exceeds 64 KiB".into(),
        ));
    }
    Ok(())
}

impl Store {
    /// Inspect an idle, safely resumable take's context revision and bounded effective guidance.
    ///
    /// Guidance is unredacted. No model is contacted and no summary is generated. This method
    /// refuses active, failed or unresolved work, unsupported guidance and guidance above the
    /// limits. Database work and SQLite memory are not bounded by the guidance limits.
    pub fn compaction_snapshot(&self, take: &TakeId) -> Result<CompactionSnapshot> {
        self.read(|conn| snapshot_in(conn, take))
    }

    /// Checkpoint for the current turn only. Reject a different writer, any
    /// unresolved call, or a run that has already ended.
    pub fn compaction_snapshot_for_run(
        &self,
        take: &TakeId,
        run: &RunId,
    ) -> Result<CompactionSnapshot> {
        self.read(|conn| checked_snapshot(conn, take, Some((run, self.owner()))))
    }

    /// Read an idle context and revision in one transaction, refusing to truncate it.
    ///
    /// The complete serialized message bodies are bounded before loading. Returned data is
    /// unredacted and can contain tool traffic, reasoning, attachments and provider wire data.
    /// The caller chooses practical nonzero limits, filters and redacts it. SQLite work and memory
    /// are not bounded by these limits; the revision does not authenticate the database.
    pub fn compaction_source(
        &self,
        take: &TakeId,
        max_messages: u64,
        max_bytes: u64,
    ) -> Result<CompactionSource> {
        if max_messages == 0 || max_bytes == 0 {
            return Err(StoreError::BadBounce(
                "source limits must be nonzero".into(),
            ));
        }
        self.read(|conn| {
            let snapshot = snapshot_in(conn, take)?;
            if snapshot.context_messages > max_messages {
                return Err(StoreError::BadBounce("context exceeds the source message limit".into()));
            }
            let latest: Option<(u64, u64)> = conn
                .query_row(
                    "SELECT from_seq, summary_seq FROM bounces WHERE take_id = ?1 ORDER BY n DESC LIMIT 1",
                    [take.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let size: u64 = if let Some((from_seq, summary_seq)) = latest {
                conn.query_row(
                    "SELECT COALESCE(SUM(length(CAST(body AS BLOB))), 0) FROM messages \
                     WHERE take_id = ?1 AND (seq = ?3 OR (seq >= ?2 AND seq NOT IN \
                     (SELECT summary_seq FROM bounces WHERE take_id = ?1)))",
                    params![take.as_str(), from_seq, summary_seq],
                    |row| row.get(0),
                )?
            } else {
                conn.query_row(
                    "SELECT COALESCE(SUM(length(CAST(body AS BLOB))), 0) FROM messages WHERE take_id = ?1",
                    [take.as_str()],
                    |row| row.get(0),
                )?
            };
            if size > max_bytes {
                return Err(StoreError::BadBounce("context exceeds the source byte limit".into()));
            }
            let messages = if let Some((from_seq, summary_seq)) = latest {
                let mut context = query_messages(
                    conn,
                    take.as_str(),
                    "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq = ?2",
                    params![take.as_str(), summary_seq],
                )?;
                context.extend(query_messages(
                    conn,
                    take.as_str(),
                    "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq >= ?2 \
                     AND seq NOT IN (SELECT summary_seq FROM bounces WHERE take_id = ?1) ORDER BY seq",
                    params![take.as_str(), from_seq],
                )?);
                context
            } else {
                query_messages(
                    conn,
                    take.as_str(),
                    "SELECT seq, body FROM messages WHERE take_id = ?1 ORDER BY seq",
                    [take.as_str()],
                )?
            };
            if u64::try_from(messages.len()).ok() != Some(snapshot.context_messages) {
                return Err(StoreError::Corrupt("context count changed during inspection".into()));
            }
            Ok(CompactionSource { snapshot, messages })
        })
    }

    /// Read a page of the effective context with an optional revision from a prior page.
    ///
    /// The page is ordered like [`Store::context`], including a bounce summary before any
    /// retained tail. Complete stored JSON lengths are checked before loading. If the first
    /// message cannot fit, the call fails rather than skipping it. `expected` detects supported
    /// appends and runs but is not authentication. Returned messages and guidance are
    /// unredacted. Callers must use practical bounds and redact before display or transmission;
    /// SQLite work, internal memory and filesystem I/O are not bounded by these limits.
    pub fn compaction_source_page(
        &self,
        take: &TakeId,
        expected: Option<&ContextRevision>,
        offset: u64,
        max_messages: u32,
        max_bytes: u64,
    ) -> Result<CompactionSourcePage> {
        if max_messages == 0 || max_bytes == 0 {
            return Err(StoreError::BadBounce(
                "source limits must be nonzero".into(),
            ));
        }
        let sql_offset = i64::try_from(offset)
            .map_err(|_| StoreError::BadBounce("source page offset is invalid".into()))?;
        self.read(|conn| {
            let snapshot = snapshot_in(conn, take)?;
            if expected.is_some_and(|revision| *revision != snapshot.revision) {
                return Err(StoreError::ContextChanged);
            }
            if offset > snapshot.context_messages {
                return Err(StoreError::BadBounce("source page offset is outside the context".into()));
            }
            let latest: Option<(u64, u64)> = conn.query_row(
                "SELECT from_seq, summary_seq FROM bounces WHERE take_id = ?1 ORDER BY n DESC LIMIT 1",
                [take.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            if let Some((_, summary_seq)) = latest {
                let exists: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE take_id = ?1 AND seq = ?2)",
                    params![take.as_str(), summary_seq],
                    |row| row.get(0),
                )?;
                if !exists {
                    return Err(StoreError::Corrupt("the current bounce summary is missing".into()));
                }
            }
            let mut chosen = Vec::new();
            let mut remaining = max_bytes;
            let limit = u64::from(max_messages) + 1;
            let mut statement = if latest.is_some() {
                conn.prepare(
                    "SELECT seq, bytes FROM (\
                     SELECT 0 AS ordering, seq, length(CAST(body AS BLOB)) AS bytes \
                     FROM messages WHERE take_id = ?1 AND seq = ?3 \
                     UNION ALL \
                     SELECT 1 AS ordering, seq, length(CAST(body AS BLOB)) AS bytes \
                     FROM messages WHERE take_id = ?1 AND seq >= ?2 \
                     AND seq NOT IN (SELECT summary_seq FROM bounces WHERE take_id = ?1)) \
                     ORDER BY ordering, seq LIMIT ?4 OFFSET ?5",
                )?
            } else {
                conn.prepare(
                    "SELECT seq, length(CAST(body AS BLOB)) FROM messages WHERE take_id = ?1 \
                     ORDER BY seq LIMIT ?4 OFFSET ?5",
                )?
            };
            let (from_seq, summary_seq) = latest.unwrap_or((0, 0));
            let mut rows = statement.query(params![take.as_str(), from_seq, summary_seq, limit, sql_offset])?;
            while let Some(row) = rows.next()? {
                let seq: u64 = row.get(0)?;
                let bytes: u64 = row.get(1)?;
                if chosen.len() >= max_messages as usize || bytes > remaining {
                    if chosen.is_empty() {
                        return Err(StoreError::BadBounce("the next source message exceeds the page byte limit".into()));
                    }
                    break;
                }
                remaining -= bytes;
                chosen.push(seq);
            }
            drop(rows);
            drop(statement);
            let mut messages = Vec::with_capacity(chosen.len());
            for seq in chosen {
                let found = query_messages(
                    conn,
                    take.as_str(),
                    "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq = ?2",
                    params![take.as_str(), seq],
                )?;
                if found.len() != 1 {
                    return Err(StoreError::Corrupt("a source page message is missing".into()));
                }
                messages.extend(found);
            }
            let count = u64::try_from(messages.len())
                .map_err(|_| StoreError::Corrupt("source page count is too large".into()))?;
            let end = offset.checked_add(count)
                .ok_or_else(|| StoreError::Corrupt("source page offset overflowed".into()))?;
            if end > snapshot.context_messages || (end < snapshot.context_messages && count == 0) {
                return Err(StoreError::Corrupt("source page does not cover the context".into()));
            }
            let next_offset = (end < snapshot.context_messages).then_some(end);
            Ok(CompactionSourcePage {
                snapshot,
                messages,
                offset,
                next_offset,
            })
        })
    }

    /// Atomically append a summary and copies of effective guidance if the inspected revision
    /// is still current and the take remains safely resumable.
    ///
    /// No existing messages or bounce points are modified. The new effective context starts
    /// with the summary followed by copies of guidance; both are left out of the search index.
    /// The caller must inspect and redact the summary, and refuse guidance containing secrets,
    /// before calling: this store never redacts. The revision detects supported appends and new
    /// runs, not external database tampering, and does not prove the summary is complete or true.
    pub fn bounce_if_unchanged(
        &self,
        take: &TakeId,
        expected: &ContextRevision,
        summary: &Message,
    ) -> Result<BouncePoint> {
        self.bounce_if_unchanged_with_tokens(take, expected, summary, None, None)
    }

    /// Atomically append a summary and copies of effective guidance if the inspected revision
    /// is still current, recording optional before/after token counts on the bounce point.
    pub fn bounce_if_unchanged_with_tokens(
        &self,
        take: &TakeId,
        expected: &ContextRevision,
        summary: &Message,
        before_tokens: Option<u64>,
        after_tokens: Option<u64>,
    ) -> Result<BouncePoint> {
        self.commit_bounce(
            take,
            None,
            expected,
            summary,
            (before_tokens, after_tokens),
            &[],
        )
    }

    /// Commit an automatic checkpoint after a settled step or an idle turn.
    /// New notes and lessons replace their previous effective copies atomically.
    /// As with manual compaction, callers must screen all text for secrets.
    pub fn bounce_automatic(
        &self,
        take: &TakeId,
        run: Option<&RunId>,
        expected: &ContextRevision,
        summary: &Message,
        tokens: (u64, u64),
        refreshed: &[Message],
    ) -> Result<BouncePoint> {
        self.commit_bounce(
            take,
            run,
            expected,
            summary,
            (Some(tokens.0), Some(tokens.1)),
            refreshed,
        )
    }

    fn commit_bounce(
        &self,
        take: &TakeId,
        run: Option<&RunId>,
        expected: &ContextRevision,
        summary: &Message,
        (before_tokens, after_tokens): (Option<u64>, Option<u64>),
        refreshed: &[Message],
    ) -> Result<BouncePoint> {
        check_summary(summary)?;
        let mut replace = Vec::new();
        for message in refreshed {
            let text = message.text();
            let prefix = [
                "[Recodeing preserved notes]\n",
                "[Recodeing verified project lessons]\n",
            ]
            .into_iter()
            .find(|tag| text.starts_with(tag))
            .ok_or_else(|| StoreError::BadBounce("unknown guidance refresh".into()))?;
            if message.meta.kind != MessageKind::Harness || replace.contains(&prefix) {
                return Err(StoreError::BadBounce("invalid guidance refresh".into()));
            }
            replace.push(prefix);
        }
        let now = self.now_ms();
        self.write(|tx| {
            let current = checked_snapshot(tx, take, run.map(|id| (id, self.owner())))?;
            if current.revision != *expected {
                return Err(StoreError::ContextChanged);
            }
            if current.context_messages == 0 {
                return Err(StoreError::BadBounce(
                    "there is no conversation context to compact".into(),
                ));
            }
            let stored = append_in(tx, take.as_str(), summary, &IndexText::None, now)?;
            let n: u64 = tx.query_row(
                "INSERT INTO bounces (take_id, n, from_seq, summary_seq, created_ms, \
                 before_tokens, after_tokens) \
                 SELECT ?1, COALESCE(MAX(n), 0) + 1, ?2, ?2, ?3, ?4, ?5 \
                 FROM bounces WHERE take_id = ?1 RETURNING n",
                params![take.as_str(), stored.seq, now, before_tokens, after_tokens],
                |row| row.get(0),
            )?;
            for original in current.guidance {
                if replace
                    .iter()
                    .any(|tag| original.message.text().starts_with(tag))
                {
                    continue;
                }
                let copy =
                    Message::user_blocks(original.message.blocks).with_kind(MessageKind::Harness);
                append_in(tx, take.as_str(), &copy, &IndexText::None, now)?;
            }
            if !refreshed.is_empty() {
                for message in refreshed {
                    append_in(tx, take.as_str(), message, &IndexText::None, now)?;
                }
                // Reject unsupported blocks or excessive guidance before committing.
                checked_snapshot(tx, take, run.map(|id| (id, self.owner())))?;
            }
            Ok(BouncePoint {
                n,
                from_seq: stored.seq,
                summary_seq: stored.seq,
                created_ms: now,
                before_tokens,
                after_tokens,
            })
        })
    }
}
