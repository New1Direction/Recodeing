//! A branch of a conversation: a take of its own that begins with a part of another one's history, and whose work goes on
//! in another folder.
//!
//! # Limits
//!
//! - The folder is stored as the text given. Nobody looks whether it is there or what is in it.
//! - Nothing in the new take leads back to the source. Who made the branch has to remember it.
//! - Runs, calls and what they cost are not copied: the journal of a branch begins with its own first turn.

use crate::error::StoreError;
use crate::messages::{IndexText, append_in, query_messages, require_seq};
use crate::reel::index_put;
use crate::store::{Result, Store};
use crate::takes::{
    Share, Take, TakeKind, TakeState, Totals, clean_title, insert_take, normalize_tags,
    require_take,
};
use recode_core::{Block, Message, MessageId, TakeId};
use rusqlite::{Connection, Transaction, params};
use std::path::Path;

impl Store {
    /// A new take for work that goes on from a point of `source` in `folder`, which is a copy of the project.
    ///
    /// It holds the messages of `source` up to and with `upto`, or none, with their bounce points and what a search finds
    /// them by. It is otherwise like a take that a person starts in `folder`: it has no parent and nothing spent, so that
    /// a ceiling counts only what it spends itself. When it has a history, a message of Recodeing follows that says where
    /// the work goes on.
    ///
    /// # Errors
    /// [`StoreError::BadTake`] when `folder` is not a whole path, or when the history would end with a call that has no
    /// result, which no model accepts.
    pub fn branch_take(
        &self,
        source: &TakeId,
        upto: Option<&MessageId>,
        folder: &str,
        title: Option<&str>,
        tag: &str,
    ) -> Result<Take> {
        if !Path::new(folder).is_absolute() {
            let why = format!("`{folder}` is not the whole path of a folder");
            return Err(StoreError::BadTake(why));
        }
        let tags = normalize_tags(&[tag])?;
        let now = self.now_ms();
        self.write(|tx| {
            let source = require_take(tx, source)?;
            let upto = match upto {
                None => 0,
                Some(message) => require_seq(tx, &source.id, message)?,
            };
            if let Some(call) = unanswered(tx, &source.id, upto)? {
                let why = format!("its history would end before the result of the call `{call}`");
                return Err(StoreError::BadTake(why));
            }
            let take = Take {
                id: TakeId::new(),
                title: clean_title(title),
                cwd: folder.to_string(),
                project_root: folder.to_string(),
                gain: source.gain,
                model: source.model,
                kind: TakeKind::Main,
                parent: None,
                tags: tags.clone(),
                pinned: false,
                shelved: false,
                hold: None,
                share: Share::Private,
                state: TakeState::Idle,
                created_ms: now,
                updated_ms: now,
                message_count: upto,
                totals: Totals::default(),
            };
            insert_take(tx, &take)?;
            if upto == 0 {
                return Ok(take);
            }
            copy_history(tx, &source.id, &take.id, upto)?;
            let note = Message::harness(format!(
                "From here on this conversation goes on in a copy of the project, at `{folder}`. Until here it was about \
                 the project at `{}`: a path in there now means the same file in the copy. Read, change and run things \
                 in the copy only.",
                source.project_root,
            ));
            append_in(tx, take.id.as_str(), &note, &IndexText::None, now)?;
            require_take(tx, &take.id)
        })
    }

    /// Whether the history of a branch can end with the message `upto` of `take`: every call until there has its result.
    pub fn is_answered(&self, take: &TakeId, upto: &MessageId) -> Result<bool> {
        self.read(|conn| {
            let upto = require_seq(conn, take, upto)?;
            Ok(unanswered(conn, take, upto)?.is_none())
        })
    }
}

/// Copies the messages of `source` up to the number `upto` to the new take `take`, with the bounce points among them and
/// what a search finds them by.
pub(crate) fn copy_history(
    tx: &Transaction<'_>,
    source: &TakeId,
    take: &TakeId,
    upto: u64,
) -> Result<()> {
    let which = params![take.as_str(), source.as_str(), upto];
    tx.execute(
        "INSERT INTO messages (take_id, seq, id, role, kind, created_ms, body) \
         SELECT ?1, seq, id, role, kind, created_ms, body FROM messages \
         WHERE take_id = ?2 AND seq <= ?3 ORDER BY seq",
        which,
    )?;
    tx.execute(
        "INSERT INTO bounces (take_id, n, from_seq, summary_seq, created_ms, before_tokens, after_tokens) \
         SELECT ?1, n, from_seq, summary_seq, created_ms, before_tokens, after_tokens \
         FROM bounces WHERE take_id = ?2 AND summary_seq <= ?3 ORDER BY n",
        which,
    )?;
    // The index entries are copied as they are: the same text the caller gave for the original message, never text
    // derived again from the stored body.
    let mut read = tx.prepare(
        "SELECT d.seq, search.body FROM search_docs d JOIN search ON search.rowid = d.id \
         WHERE d.take_id = ?1 AND d.seq BETWEEN 1 AND ?2 ORDER BY d.seq",
    )?;
    let indexed: Vec<(u64, String)> = read
        .query_map(params![source.as_str(), upto], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (seq, text) in indexed {
        index_put(tx, take.as_str(), seq, "", &text)?;
    }
    Ok(())
}

/// The first call in the messages up to the number `upto` that has no result there. Only one of the last reply can have
/// none: no model answers before it has the results of all its calls.
fn unanswered(tx: &Connection, take: &TakeId, upto: u64) -> Result<Option<String>> {
    let from_the_last_reply = query_messages(
        tx,
        take.as_str(),
        "SELECT seq, body FROM messages WHERE take_id = ?1 AND seq <= ?2 AND seq >= \
         (SELECT max(seq) FROM messages WHERE take_id = ?1 AND seq <= ?2 AND role = 'assistant') ORDER BY seq",
        params![take.as_str(), upto],
    )?;
    let blocks = from_the_last_reply
        .iter()
        .flat_map(|stored| &stored.message.blocks);
    let mut open: Vec<&str> = Vec::new();
    for block in blocks {
        match block {
            Block::ToolCall { id, .. } => open.push(id),
            Block::ToolResult { call_id, .. } => open.retain(|id| id != call_id),
            _ => {}
        }
    }
    Ok(open.first().map(ToString::to_string))
}
