//! Going back in a conversation. Nothing stored is changed: the messages before the chosen one are
//! copied to a new take, and the old take stays as it is.

use crate::Result;
use crate::messages::{StoredMessage, query_messages};
use crate::store::Store;
use crate::takes::{NewTake, Take, TakeKind, parse_message_id, require_take_exists};
use recode_core::{MessageId, TakeId};
use rusqlite::{OptionalExtension, params};

impl Store {
    /// A new take with everything in `source` before `message`, linked to `source` as its parent.
    ///
    /// It is an [`Store::alt_take`] up to the message in front of it. Before the first message there
    /// is none, and the new take is empty.
    pub fn take_before(&self, source: &TakeId, message: &MessageId) -> Result<Take> {
        let last: Option<String> = self.read(|conn| {
            let seq = crate::messages::require_seq(conn, source, message)?;
            Ok(conn
                .query_row(
                    "SELECT id FROM messages WHERE take_id = ?1 AND seq < ?2 \
                     ORDER BY seq DESC LIMIT 1",
                    params![source.as_str(), seq],
                    |row| row.get(0),
                )
                .optional()?)
        })?;
        // Messages are never deleted, so the one just found is still there.
        if let Some(last) = last {
            return self.alt_take(source, &parse_message_id(&last)?, None);
        }
        let parent = self.take(source)?;
        let mut new = NewTake::new(parent.cwd, parent.project_root, parent.gain, parent.model)
            .with_tags(parent.tags)
            .child_of(TakeKind::Alt, source.clone(), None);
        new.title = parent.title;
        self.create_take(&new)
    }

    /// The person's message that began the newest turn with an answer in it, or `None` before the first answer. One that
    /// arrived in the middle of a turn began none.
    pub fn last_answered(&self, take: &TakeId) -> Result<Option<StoredMessage>> {
        self.read(|conn| {
            require_take_exists(conn, take)?;
            let found = query_messages(
                conn,
                take.as_str(),
                "SELECT seq, body FROM messages WHERE take_id = ?1 AND role = 'user' \
                 AND kind IN ('normal', 'line_up') AND seq < \
                 (SELECT max(seq) FROM messages WHERE take_id = ?1 AND role = 'assistant') \
                 ORDER BY seq DESC LIMIT 1",
                [take.as_str()],
            )?;
            Ok(found.into_iter().next())
        })
    }
}
