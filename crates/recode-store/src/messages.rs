//! Messages and bounce points.
//!
//! A take's history is append-only. A message gets the next sequence number of its take at the
//! moment it is stored, and from then on the row is never updated or deleted; the schema refuses
//! both. Sequence numbers start at 1 and have no gaps.
//!
//! A **bounce point** says: from message `from_seq` on, the model's context starts with the
//! summary stored at `summary_seq`. [`Store::context`] applies the latest one and leaves every
//! earlier summary out; [`Store::messages`] ignores them all and returns the whole history.
//!
//! # Limits
//!
//! - A message is read and written whole; large bodies are not streamed.
//! - The store does not judge whether a context is one a provider will accept, for example
//!   whether a kept tail starts with tool results whose calls were summarized away. Choosing
//!   `keep_from_seq` well is the caller's job.

use crate::error::{LARGEST_STORED, StoreError, shown};
use crate::reel::index_put;
use crate::store::{Result, Store};
use crate::takes::{is_message_id, parse_message_id, require_take_exists};
use recode_core::{Message, MessageId, MessageKind, TakeId};
use rusqlite::{Connection, OptionalExtension, Params, Transaction, params};
use serde::{Deserialize, Serialize};

/// What text of a message goes into the search index.
///
/// The index holds exactly this text and nothing else. The store never indexes reasoning, tool
/// inputs, tool results, attachments or the provider's raw reply on its own initiative.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexText {
    /// The message's text blocks, joined with newlines ([`Message::text`]). A message with no
    /// text is not indexed.
    #[default]
    Default,
    /// Do not index this message.
    None,
    /// Index this text instead, for example a redacted or shortened version.
    Custom(String),
}

/// A message with its place in the take.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredMessage {
    /// Position in the take, from 1.
    pub seq: u64,
    /// The message as stored, with `meta.created_ms` filled in.
    pub message: Message,
}

/// A record that the model's context was cut over to a summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BouncePoint {
    /// Which bounce of the take this is, from 1.
    pub n: u64,
    /// The context keeps every message from this sequence number on.
    pub from_seq: u64,
    /// The sequence number of the summary message, which the context puts first.
    pub summary_seq: u64,
    /// When the bounce was recorded, in milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// Context size before the bounce, when the caller measured it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_tokens: Option<u64>,
    /// Context size after the bounce, when the caller measured it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_tokens: Option<u64>,
}

/// The snake_case name serde gives a unit enum value, for the `role` and `kind` columns.
fn serde_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        _ => "unknown".to_string(),
    }
}

fn encode(message: &Message) -> Result<String> {
    serde_json::to_string(message)
        .map_err(|error| StoreError::Corrupt(format!("a message could not be written: {error}")))
}

fn decode(take: &str, seq: u64, body: &str) -> Result<StoredMessage> {
    let message = serde_json::from_str(body).map_err(|error| {
        // Not the JSON reader's own words: for a value of the wrong type they quote the value,
        // and what a message holds has no business in an error or a log. Where and what kind
        // is enough to find the row.
        let kind = match error.classify() {
            serde_json::error::Category::Data => "it does not have the shape of a message",
            serde_json::error::Category::Eof => "it is cut short",
            serde_json::error::Category::Syntax | serde_json::error::Category::Io => {
                "it is not valid JSON"
            }
        };
        StoreError::Corrupt(format!(
            "message {seq} of take `{take}` could not be read: {kind} (line {}, column {})",
            error.line(),
            error.column()
        ))
    })?;
    Ok(StoredMessage { seq, message })
}

/// The sequence number of a message, or [`StoreError::NoSuchMessage`].
pub(crate) fn require_seq(conn: &Connection, take: &TakeId, message: &MessageId) -> Result<u64> {
    conn.query_row(
        "SELECT seq FROM messages WHERE take_id = ?1 AND id = ?2",
        params![take.as_str(), message.as_str()],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| StoreError::NoSuchMessage {
        take: take.to_string(),
        message: message.to_string(),
    })
}

/// Refuse a message this store could not give back: one whose id is not a message id (possible
/// only for an id deserialized from outside, which serde does not check), or whose timestamp is
/// more than the database can hold.
///
/// The id matters beyond this row. It is read back as a [`MessageId`] by search, by the journal
/// and by every take that names the message as its branch point, and each of those would fail on
/// an id that does not parse.
pub(crate) fn check_message(message: &Message) -> Result<()> {
    if !is_message_id(&message.id) {
        return Err(StoreError::BadMessage(format!(
            "`{}` is not a message id",
            shown(message.id.as_str())
        )));
    }
    if message.meta.created_ms > LARGEST_STORED {
        return Err(StoreError::BadMessage(format!(
            "its time, {} ms, is more than the database can hold",
            message.meta.created_ms
        )));
    }
    Ok(())
}

/// Put `text` in the index for message `seq`, unless there is nothing to index.
fn index_message(tx: &Transaction<'_>, take: &str, seq: u64, text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    index_put(tx, take, seq, "", text)
}

/// Append one message inside an open write transaction. The take must exist.
pub(crate) fn append_in(
    tx: &Transaction<'_>,
    take: &str,
    message: &Message,
    index: &IndexText,
    now_ms: u64,
) -> Result<StoredMessage> {
    check_message(message)?;
    let duplicate = tx
        .query_row(
            "SELECT 1 FROM messages WHERE take_id = ?1 AND id = ?2",
            params![take, message.id.as_str()],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if duplicate {
        return Err(StoreError::DuplicateMessage {
            take: take.to_string(),
            message: message.id.to_string(),
        });
    }

    // `created_ms == 0` means "not stamped yet" (see `MessageMeta`). Stamping happens before the
    // row is written, so the stored message is still never changed afterwards.
    let mut stored = message.clone();
    if stored.meta.created_ms == 0 {
        stored.meta.created_ms = now_ms;
    }
    let body = encode(&stored)?;

    // The sequence number is chosen by the INSERT itself, under the write lock this transaction
    // already holds, so two writers can never be handed the same one.
    let seq: u64 = tx.query_row(
        "INSERT INTO messages (take_id, seq, id, role, kind, created_ms, body) \
         SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6 \
         FROM messages WHERE take_id = ?1 \
         RETURNING seq",
        params![
            take,
            stored.id.as_str(),
            serde_name(&stored.role),
            serde_name(&stored.meta.kind),
            stored.meta.created_ms,
            body,
        ],
        |row| row.get(0),
    )?;

    match index {
        IndexText::Default => index_message(tx, take, seq, &stored.text())?,
        IndexText::Custom(text) => index_message(tx, take, seq, text)?,
        IndexText::None => {}
    }

    tx.execute(
        "UPDATE takes SET message_count = message_count + 1, updated_ms = MAX(updated_ms, ?2) \
         WHERE id = ?1",
        params![take, now_ms],
    )?;
    Ok(StoredMessage {
        seq,
        message: stored,
    })
}

/// Write a message at a sequence number chosen by the caller. Only for building a take that no
/// one else can see yet (an import); never for a live take.
pub(crate) fn insert_at(
    tx: &Transaction<'_>,
    take: &str,
    seq: u64,
    message: &Message,
    index: &IndexText,
) -> Result<()> {
    check_message(message)?;
    tx.execute(
        "INSERT INTO messages (take_id, seq, id, role, kind, created_ms, body) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            take,
            seq,
            message.id.as_str(),
            serde_name(&message.role),
            serde_name(&message.meta.kind),
            message.meta.created_ms,
            encode(message)?,
        ],
    )?;
    match index {
        IndexText::Default => index_message(tx, take, seq, &message.text()),
        IndexText::Custom(text) => index_message(tx, take, seq, text),
        IndexText::None => Ok(()),
    }
}

/// Run a query that selects `seq, body` and decode each row.
pub(crate) fn query_messages(
    conn: &Connection,
    take: &str,
    sql: &str,
    params: impl Params,
) -> Result<Vec<StoredMessage>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map(params, |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.iter()
        .map(|(seq, body)| decode(take, *seq, body))
        .collect()
}

pub(crate) fn load_messages(conn: &Connection, take: &str) -> Result<Vec<StoredMessage>> {
    query_messages(
        conn,
        take,
        "SELECT seq, body FROM messages WHERE take_id = ?1 ORDER BY seq",
        [take],
    )
}

pub(crate) fn load_bounces(conn: &Connection, take: &str) -> Result<Vec<BouncePoint>> {
    let mut statement = conn.prepare(
        "SELECT n, from_seq, summary_seq, created_ms, before_tokens, after_tokens \
         FROM bounces WHERE take_id = ?1 ORDER BY n",
    )?;
    let rows = statement
        .query_map([take], |row| {
            Ok(BouncePoint {
                n: row.get(0)?,
                from_seq: row.get(1)?,
                summary_seq: row.get(2)?,
                created_ms: row.get(3)?,
                before_tokens: row.get(4)?,
                after_tokens: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

impl Store {
    /// Append a message to a take and index its text ([`IndexText::Default`]).
    ///
    /// The message is stored exactly as given, except that `meta.created_ms` is filled in when it
    /// is `0`. The returned copy carries the stamp and the sequence number it was given.
    /// Appending the same message id to the same take twice fails with
    /// [`StoreError::DuplicateMessage`].
    pub fn append_message(&self, take: &TakeId, message: &Message) -> Result<StoredMessage> {
        self.append_message_indexed(take, message, &IndexText::Default)
    }

    /// Append a message, choosing what text of it is searchable.
    pub fn append_message_indexed(
        &self,
        take: &TakeId,
        message: &Message,
        index: &IndexText,
    ) -> Result<StoredMessage> {
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, take)?;
            append_in(tx, take.as_str(), message, index, now)
        })
    }

    /// Append several messages in one transaction: all of them are stored, in order and with
    /// consecutive sequence numbers, or none is.
    pub fn append_messages(
        &self,
        take: &TakeId,
        messages: &[Message],
    ) -> Result<Vec<StoredMessage>> {
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, take)?;
            messages
                .iter()
                .map(|message| append_in(tx, take.as_str(), message, &IndexText::Default, now))
                .collect()
        })
    }

    /// The whole history of a take, oldest first. Bounce points do not hide anything here.
    pub fn messages(&self, take: &TakeId) -> Result<Vec<StoredMessage>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            load_messages(conn, take.as_str())
        })
    }

    /// Up to `limit` messages with a sequence number above `after_seq`, oldest first. Pass `0` to
    /// start from the beginning, then the last `seq` you received to carry on.
    pub fn messages_after(
        &self,
        take: &TakeId,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<StoredMessage>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            query_messages(
                conn,
                take.as_str(),
                "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq > ?2 \
                 ORDER BY seq LIMIT ?3",
                params![take.as_str(), after_seq, limit],
            )
        })
    }

    /// Read a recent, contiguous suffix of messages within caller-supplied bounds.
    ///
    /// Returns messages oldest first and whether older messages were omitted. The byte bound
    /// counts UTF-8 bytes of the complete stored JSON, including attachments and provider wire
    /// data. It is checked in the database before message bodies are loaded into Rust. The
    /// newest message is not skipped when it exceeds the bound: the result is then empty and
    /// marked truncated. Callers must choose finite, practical limits and handle truncation.
    /// Both queries run in the same read transaction. This is not a bound on SQLite's internal
    /// memory or filesystem I/O.
    pub fn recent_messages_bounded(
        &self,
        take: &TakeId,
        max_messages: u32,
        max_bytes: u64,
    ) -> Result<(Vec<StoredMessage>, bool)> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            let mut statement = conn.prepare(
                "SELECT seq, length(CAST(body AS BLOB)) FROM messages WHERE take_id = ?1 \
                 ORDER BY seq DESC LIMIT ?2",
            )?;
            let mut rows = statement.query(params![take.as_str(), u64::from(max_messages) + 1])?;
            let mut chosen = Vec::new();
            let mut remaining = max_bytes;
            let mut truncated = false;
            while let Some(row) = rows.next()? {
                let seq: u64 = row.get(0)?;
                let bytes: u64 = row.get(1)?;
                if chosen.len() >= max_messages as usize || bytes > remaining {
                    truncated = true;
                    break;
                }
                remaining -= bytes;
                chosen.push(seq);
            }
            drop(rows);
            drop(statement);
            let (Some(&first), Some(&last)) = (chosen.last(), chosen.first()) else {
                return Ok((Vec::new(), truncated));
            };
            let messages = query_messages(
                conn,
                take.as_str(),
                "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq >= ?2 AND seq <= ?3 \
                 ORDER BY seq",
                params![take.as_str(), first, last],
            )?;
            if messages.len() != chosen.len() {
                return Err(StoreError::Corrupt(
                    "the bounded message window changed during the read".into(),
                ));
            }
            Ok((messages, truncated))
        })
    }

    /// Read a bounded forward page of a visible take in an exact project path.
    ///
    /// `None` means the take is missing, belongs to another stored project path, is shelved or
    /// held, or is an overdub. The visibility check and both message queries share a read
    /// transaction. The returned flag says that more stored messages exist; an empty page with
    /// that flag means the next message did not fit the caller's limit. Byte limits count each
    /// complete stored JSON message before bodies are loaded into Rust. Callers must choose
    /// practical bounds, redact text, and handle omitted data. This does not authenticate a path,
    /// hide specific message kinds, or bound SQLite's internal memory and I/O.
    pub fn project_messages_after_bounded(
        &self,
        take: &TakeId,
        project_root: &str,
        after_seq: u64,
        max_messages: u32,
        max_bytes: u64,
    ) -> Result<Option<(Vec<StoredMessage>, bool)>> {
        let now = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        self.read(|conn| {
            let visible: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM takes WHERE id = ?1 AND project_root = ?2 COLLATE BINARY \
                     AND shelved = 0 AND kind != 'overdub' AND \
                     (hold_kind IS NULL OR (hold_kind = 'time' AND hold_until_ms <= ?3))",
                    params![take.as_str(), project_root, now],
                    |row| row.get(0),
                )
                .optional()?;
            if visible.is_none() {
                return Ok(None);
            }
            let mut statement = conn.prepare(
                "SELECT seq, length(CAST(body AS BLOB)) FROM messages \
                 WHERE take_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            )?;
            let mut rows = statement.query(params![
                take.as_str(),
                after_seq,
                u64::from(max_messages) + 1
            ])?;
            let mut chosen = Vec::new();
            let mut remaining = max_bytes;
            let mut more = false;
            while let Some(row) = rows.next()? {
                let seq: u64 = row.get(0)?;
                let bytes: u64 = row.get(1)?;
                if chosen.len() >= max_messages as usize || bytes > remaining {
                    more = true;
                    break;
                }
                remaining -= bytes;
                chosen.push(seq);
            }
            drop(rows);
            drop(statement);
            let (Some(&first), Some(&last)) = (chosen.first(), chosen.last()) else {
                return Ok(Some((Vec::new(), more)));
            };
            let messages = query_messages(
                conn,
                take.as_str(),
                "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq >= ?2 AND seq <= ?3 \
                 ORDER BY seq",
                params![take.as_str(), first, last],
            )?;
            if messages.len() != chosen.len() {
                return Err(StoreError::Corrupt(
                    "the bounded message page changed during the read".into(),
                ));
            }
            Ok(Some((messages, more)))
        })
    }

    /// One message by id. Fails with [`StoreError::NoSuchMessage`] if the take does not hold it.
    pub fn message(&self, take: &TakeId, id: &MessageId) -> Result<StoredMessage> {
        self.read(|conn| {
            let found = query_messages(
                conn,
                take.as_str(),
                "SELECT seq, body FROM messages WHERE take_id = ?1 AND id = ?2",
                params![take.as_str(), id.as_str()],
            )?;
            found
                .into_iter()
                .next()
                .ok_or_else(|| StoreError::NoSuchMessage {
                    take: take.to_string(),
                    message: id.to_string(),
                })
        })
    }

    /// The newest message of a take, or `None` if it has none yet.
    pub fn last_message(&self, take: &TakeId) -> Result<Option<StoredMessage>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            let found = query_messages(
                conn,
                take.as_str(),
                "SELECT seq, body FROM messages WHERE take_id = ?1 ORDER BY seq DESC LIMIT 1",
                [take.as_str()],
            )?;
            Ok(found.into_iter().next())
        })
    }

    /// What the model should be sent: with no bounce point, the whole history; otherwise the
    /// latest bounce's summary message first, then every message from its `from_seq` on that is
    /// not itself a bounce summary.
    ///
    /// Summaries of earlier bounces never appear. A later summary is written from a context that
    /// began with the earlier one, so it stands in for it. This matters when a bounce keeps a
    /// message from before the previous summary: the old summary's sequence number then lies
    /// inside the kept range, and without this rule it would come back in the middle of the
    /// messages that followed it.
    pub fn context(&self, take: &TakeId) -> Result<Vec<StoredMessage>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            let latest: Option<(u64, u64)> = conn
                .query_row(
                    "SELECT from_seq, summary_seq FROM bounces WHERE take_id = ?1 \
                     ORDER BY n DESC LIMIT 1",
                    [take.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((from_seq, summary_seq)) = latest else {
                return load_messages(conn, take.as_str());
            };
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
                   AND seq NOT IN (SELECT summary_seq FROM bounces WHERE take_id = ?1) \
                 ORDER BY seq",
                params![take.as_str(), from_seq],
            )?);
            Ok(context)
        })
    }

    /// Return only the ordered message IDs that would appear in [`Store::context`], avoiding
    /// JSON body decoding when the caller only needs IDs or existence/count verification.
    pub fn context_message_ids(&self, take: &TakeId) -> Result<Vec<MessageId>> {
        fn query_ids(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<MessageId>> {
            let mut statement = conn.prepare(sql)?;
            let raw_ids = statement
                .query_map(params, |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            raw_ids.iter().map(|raw| parse_message_id(raw)).collect()
        }

        self.read(|conn| {
            require_take_exists(conn, take)?;
            let latest: Option<(u64, u64)> = conn
                .query_row(
                    "SELECT from_seq, summary_seq FROM bounces WHERE take_id = ?1 \
                     ORDER BY n DESC LIMIT 1",
                    [take.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((from_seq, summary_seq)) = latest else {
                return query_ids(
                    conn,
                    "SELECT id FROM messages WHERE take_id = ?1 ORDER BY seq",
                    [take.as_str()],
                );
            };
            let mut ids = query_ids(
                conn,
                "SELECT id FROM messages WHERE take_id = ?1 AND seq = ?2",
                params![take.as_str(), summary_seq],
            )?;
            ids.extend(query_ids(
                conn,
                "SELECT id FROM messages WHERE take_id = ?1 AND seq >= ?2 \
                   AND seq NOT IN (SELECT summary_seq FROM bounces WHERE take_id = ?1) \
                 ORDER BY seq",
                params![take.as_str(), from_seq],
            )?);
            Ok(ids)
        })
    }

    /// Bounce: store `summary` and record that the model's context now starts with it.
    ///
    /// `keep_from_seq` is the first earlier message the context still keeps after the summary;
    /// `None` keeps none, so the context becomes the summary alone plus whatever is appended
    /// later. The summary and the bounce point are written in one transaction. Nothing already
    /// stored is touched: [`Store::messages`] still returns everything.
    ///
    /// The summary must have kind [`MessageKind::BounceSummary`]. It is not put in the search
    /// index, because it only restates text that is already there. `keep_from_seq` must not
    /// reach back before an earlier bounce's cut. Either mistake fails with
    /// [`StoreError::BadBounce`].
    ///
    /// `None` means "nothing before the summary", counted when the bounce is written, not when
    /// the summary was composed. A message another writer appended in between is then cut away
    /// without being summarized. If anything else can append to the take while the summary is
    /// being written, pass `Some(n + 1)` where `n` is the last sequence number the summary
    /// covers: with no such message the result is the same, and with one it is kept.
    pub fn bounce(
        &self,
        take: &TakeId,
        summary: &Message,
        keep_from_seq: Option<u64>,
        before_tokens: Option<u64>,
        after_tokens: Option<u64>,
    ) -> Result<BouncePoint> {
        if summary.meta.kind != MessageKind::BounceSummary {
            return Err(StoreError::BadBounce(
                "the summary message must have kind `bounce_summary`".into(),
            ));
        }
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, take)?;
            let stored = append_in(tx, take.as_str(), summary, &IndexText::None, now)?;
            let from_seq = keep_from_seq.unwrap_or(stored.seq);
            if from_seq == 0 || from_seq > stored.seq {
                return Err(StoreError::BadBounce(format!(
                    "the context cannot keep messages from {from_seq}; the summary is message {}",
                    stored.seq
                )));
            }
            let earlier_cut: Option<u64> = tx.query_row(
                "SELECT MAX(from_seq) FROM bounces WHERE take_id = ?1",
                [take.as_str()],
                |row| row.get(0),
            )?;
            if let Some(cut) = earlier_cut.filter(|cut| from_seq < *cut) {
                return Err(StoreError::BadBounce(format!(
                    "an earlier bounce already cut the context at message {cut}; this one cannot keep messages from {from_seq}"
                )));
            }
            let n: u64 = tx.query_row(
                "INSERT INTO bounces (take_id, n, from_seq, summary_seq, created_ms, \
                   before_tokens, after_tokens) \
                 SELECT ?1, COALESCE(MAX(n), 0) + 1, ?2, ?3, ?4, ?5, ?6 \
                 FROM bounces WHERE take_id = ?1 \
                 RETURNING n",
                params![
                    take.as_str(),
                    from_seq,
                    stored.seq,
                    now,
                    before_tokens,
                    after_tokens
                ],
                |row| row.get(0),
            )?;
            Ok(BouncePoint {
                n,
                from_seq,
                summary_seq: stored.seq,
                created_ms: now,
                before_tokens,
                after_tokens,
            })
        })
    }

    /// Comp: record that the model's context is now exactly `marker` followed by `messages`.
    ///
    /// Used when the model edits its own context in unplugged mode. It works like a bounce that
    /// keeps nothing from before: `marker` is stored as the summary and the context starts there,
    /// then `messages` are appended after it. All of it is one transaction. Nothing already
    /// stored is touched, and [`Store::messages`] still returns everything, edits included.
    ///
    /// `messages` are copies of earlier messages, edited or not, so each needs a new id. They are
    /// not put in the search index, because their text is already there. `marker` must have kind
    /// [`MessageKind::BounceSummary`], or this fails with [`StoreError::BadBounce`].
    pub fn reframe_context(
        &self,
        take: &TakeId,
        marker: &Message,
        messages: &[Message],
    ) -> Result<BouncePoint> {
        if marker.meta.kind != MessageKind::BounceSummary {
            return Err(StoreError::BadBounce(
                "the marker message must have kind `bounce_summary`".into(),
            ));
        }
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, take)?;
            let stored = append_in(tx, take.as_str(), marker, &IndexText::None, now)?;
            let n: u64 = tx.query_row(
                "INSERT INTO bounces (take_id, n, from_seq, summary_seq, created_ms, \
                   before_tokens, after_tokens) \
                 SELECT ?1, COALESCE(MAX(n), 0) + 1, ?2, ?2, ?3, NULL, NULL \
                 FROM bounces WHERE take_id = ?1 \
                 RETURNING n",
                params![take.as_str(), stored.seq, now],
                |row| row.get(0),
            )?;
            for message in messages {
                append_in(tx, take.as_str(), message, &IndexText::None, now)?;
            }
            Ok(BouncePoint {
                n,
                from_seq: stored.seq,
                summary_seq: stored.seq,
                created_ms: now,
                before_tokens: None,
                after_tokens: None,
            })
        })
    }

    /// Every bounce point of a take, oldest first.
    pub fn bounces(&self, take: &TakeId) -> Result<Vec<BouncePoint>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            load_bounces(conn, take.as_str())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::Role;

    #[test]
    fn column_names_follow_serde() {
        assert_eq!(serde_name(&Role::Assistant), "assistant");
        assert_eq!(serde_name(&MessageKind::BounceSummary), "bounce_summary");
        assert_eq!(serde_name(&MessageKind::ToolResults), "tool_results");
    }

    #[test]
    fn index_text_has_a_stable_json_form() {
        assert_eq!(
            serde_json::to_string(&IndexText::Default).unwrap(),
            "\"default\""
        );
        assert_eq!(serde_json::to_string(&IndexText::None).unwrap(), "\"none\"");
        assert_eq!(
            serde_json::to_string(&IndexText::Custom("x".into())).unwrap(),
            r#"{"custom":"x"}"#
        );
    }

    #[test]
    fn reframe_context_replaces_the_context_and_keeps_every_stored_message() {
        use crate::takes::NewTake;
        use recode_core::{Gain, ModelRef};

        let store = Store::open_in_memory().unwrap();
        let take = store
            .create_take(&NewTake::new(
                "/w",
                "/w",
                Gain::Warm,
                ModelRef::parse("mock/m").unwrap(),
            ))
            .unwrap();
        let one = Message::user("one");
        let two = Message::assistant(vec![recode_core::Block::Text {
            text: "a long reply".into(),
        }]);
        store.append_message(&take.id, &one).unwrap();
        store.append_message(&take.id, &two).unwrap();

        let marker = Message::user("[Recodeing comp] edited").with_kind(MessageKind::BounceSummary);
        let mut kept = one.clone();
        kept.id = recode_core::MessageId::new();
        let mut shortened = Message::assistant(vec![recode_core::Block::Text {
            text: "short".into(),
        }]);
        shortened.meta = two.meta.clone();
        let point = store
            .reframe_context(&take.id, &marker, &[kept.clone(), shortened.clone()])
            .unwrap();
        assert_eq!(point.from_seq, point.summary_seq);

        let context: Vec<Message> = store
            .context(&take.id)
            .unwrap()
            .into_iter()
            .map(|stored| stored.message)
            .collect();
        assert_eq!(
            context.iter().map(|m| m.text()).collect::<Vec<_>>(),
            vec!["[Recodeing comp] edited", "one", "short"]
        );
        assert_eq!(store.messages(&take.id).unwrap().len(), 5);
        assert_eq!(
            store.context_message_ids(&take.id).unwrap(),
            vec![marker.id.clone(), kept.id.clone(), shortened.id.clone()]
        );

        // Messages appended later join the reframed context.
        let three = Message::user("three");
        store.append_message(&take.id, &three).unwrap();
        assert_eq!(store.context(&take.id).unwrap().len(), 4);

        // A marker of the wrong kind is refused, and a reused id fails the whole transaction.
        assert!(matches!(
            store.reframe_context(&take.id, &Message::user("x"), &[]),
            Err(StoreError::BadBounce(_))
        ));
        let again = Message::user("[Recodeing comp] again").with_kind(MessageKind::BounceSummary);
        assert!(store.reframe_context(&take.id, &again, &[three]).is_err());
        assert_eq!(store.context(&take.id).unwrap().len(), 4);
        assert_eq!(store.messages(&take.id).unwrap().len(), 6);
    }

    #[test]
    fn context_message_ids_matches_context_before_and_after_bounce() {
        use crate::takes::NewTake;
        use recode_core::{Gain, ModelRef};

        let store = Store::open_in_memory().unwrap();
        let take = store
            .create_take(&NewTake::new(
                "/w",
                "/w",
                Gain::Warm,
                ModelRef::parse("mock/m").unwrap(),
            ))
            .unwrap();
        let m1 = store
            .append_message(&take.id, &Message::user("one"))
            .unwrap();
        let m2 = store
            .append_message(
                &take.id,
                &Message::assistant(vec![recode_core::Block::Text { text: "two".into() }]),
            )
            .unwrap();
        let m3 = store
            .append_message(&take.id, &Message::user("three"))
            .unwrap();

        assert_eq!(
            store.context_message_ids(&take.id).unwrap(),
            vec![
                m1.message.id.clone(),
                m2.message.id.clone(),
                m3.message.id.clone()
            ]
        );

        let mut summary = Message::assistant(vec![recode_core::Block::Text {
            text: "summary".into(),
        }]);
        summary.meta.kind = MessageKind::BounceSummary;
        let _summary_stored = store
            .bounce(&take.id, &summary, Some(m3.seq), Some(100), Some(20))
            .unwrap();
        let m4 = store
            .append_message(&take.id, &Message::user("four"))
            .unwrap();

        let expected: Vec<MessageId> = store
            .context(&take.id)
            .unwrap()
            .into_iter()
            .map(|m| m.message.id)
            .collect();
        assert_eq!(expected.len(), 3);
        assert_eq!(expected[1], m3.message.id);
        assert_eq!(expected[2], m4.message.id);
        assert_eq!(store.context_message_ids(&take.id).unwrap(), expected);
    }
}
