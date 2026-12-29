//! Which commits wait for the disk, and which leave that to the next one.
//!
//! # Limits
//!
//! - A power cut or a system crash can lose the commits since the last synced one. They are the
//!   newest ones, and only of the kinds listed at [`Flush::WithNext`].
//! - The level is a setting of one connection. Another process that writes the same database syncs
//!   its own commits, and with them every earlier one.

use crate::journal::parse_effect;
use crate::messages::{IndexText, StoredMessage, append_in, require_seq};
use crate::store::{Result, Store};
use crate::takes::{
    NewTake, Take, TakeState, Totals, check_ids, check_model, check_shape, clean_title,
    insert_take, normalize_tags, require_take_exists,
};
use recode_core::{Effect, Message, RunId, TakeId};
use rusqlite::{Connection, OptionalExtension, params};

/// When a commit has to be on disk.
///
/// The rule: a commit is on disk before anything outside the database depends on it. A request
/// must not leave before the row that announces it is safe, and a tool that can change something
/// must not start before its intent is. Nothing depends on the row of a read-only call, so its
/// commit waits for the next one that is synced.
///
/// The write-ahead log makes the waiting safe. It is one file, written in commit order, so a sync
/// covers every commit before it, and a power cut can only take the newest unsynced ones: never
/// one out of the middle, never half of one. A crash of this process alone loses nothing either
/// way, as the operating system has the writes already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flush {
    /// On disk before the call returns (`synchronous=FULL`).
    Now,
    /// On disk with the next commit that is [`Flush::Now`], here or in another process, or when
    /// the log is copied into the database, whichever is first (`synchronous=NORMAL`).
    WithNext,
}

/// How many commits an open store has made, by when each had to be on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitCounts {
    /// Commits synced before the call returned: one `fsync` of the log each.
    pub synced: u64,
    /// Commits left for the next synced one.
    pub deferred: u64,
}

/// The connection, and what it is set to do now.
pub(crate) struct Db {
    pub(crate) conn: Connection,
    /// The level `PRAGMA synchronous` was last set to. [`schema::prepare`] leaves it at `Now`.
    flush: Flush,
    pub(crate) commits: CommitCounts,
}

impl Db {
    pub(crate) fn new(conn: Connection) -> Self {
        Self {
            conn,
            flush: Flush::Now,
            commits: CommitCounts::default(),
        }
    }

    /// Set the level the next commit runs at. If it cannot be set the write fails before it
    /// starts, so no commit runs at a weaker level than it asked for.
    pub(crate) fn set_flush(&mut self, flush: Flush) -> Result<()> {
        if self.flush != flush {
            let level = match flush {
                Flush::Now => "FULL",
                Flush::WithNext => "NORMAL",
            };
            self.conn.pragma_update(None, "synchronous", level)?;
            self.flush = flush;
        }
        Ok(())
    }
}

/// When the rows of a tool call with this effect have to be on disk.
pub(crate) fn flush_for(effect: Effect) -> Flush {
    match effect {
        Effect::ReadOnly => Flush::WithNext,
        Effect::IdempotentEffect | Effect::NonIdempotentEffect => Flush::Now,
    }
}

/// The same for a call that is in the journal. A call that is not there is synced: the write that
/// follows refuses it.
pub(crate) fn flush_for_call(conn: &Connection, run: &RunId, call_id: &str) -> Result<Flush> {
    let effect: Option<String> = conn
        .query_row(
            "SELECT effect FROM tool_calls WHERE run_id = ?1 AND call_id = ?2",
            params![run.as_str(), call_id],
            |row| row.get(0),
        )
        .optional()?;
    effect.map_or(Ok(Flush::Now), |effect| {
        Ok(flush_for(parse_effect(&effect)?))
    })
}

impl Store {
    /// Create a take that a request is about to run in, right before that request is journaled
    /// ([`Store::model_call_sent`]). Unlike [`Store::create_take`] it does not wait for the disk:
    /// the request's own row (or [`Store::end_run`]) is synced and takes this take with it. Do not
    /// use it for an empty take that may wait before a turn starts.
    pub fn create_take_for_request(&self, new: &NewTake) -> Result<Take> {
        self.create_take_with(new, Flush::WithNext)
    }

    pub(crate) fn create_take_with(&self, new: &NewTake, flush: Flush) -> Result<Take> {
        check_shape(&new.cwd, &new.project_root, new.kind, new.parent.is_some())?;
        let tags = normalize_tags(&new.tags)?;
        let now = self.now_ms();
        let take = Take {
            id: new.id.clone().unwrap_or_default(),
            title: clean_title(new.title.as_deref()),
            cwd: new.cwd.clone(),
            project_root: new.project_root.clone(),
            gain: new.gain,
            model: new.model.clone(),
            kind: new.kind,
            parent: new.parent.clone(),
            tags,
            pinned: false,
            shelved: false,
            hold: None,
            share: new.share,
            state: TakeState::Idle,
            created_ms: now,
            updated_ms: now,
            message_count: 0,
            totals: Totals::default(),
        };
        check_ids(&take.id, take.parent.as_ref())?;
        check_model(&take.model)?;
        self.write_flushed(
            |_| Ok(flush),
            |tx| {
                if let Some(parent) = &take.parent {
                    require_take_exists(tx, &parent.take)?;
                    if let Some(message) = &parent.message {
                        require_seq(tx, &parent.take, message)?;
                    }
                }
                insert_take(tx, &take)
            },
        )?;
        Ok(take)
    }

    /// Append a message that the take's next request carries, right before that request is
    /// journaled ([`Store::model_call_sent`]). Unlike [`Store::append_message`] it does not wait
    /// for the disk: the request's own row is synced before the request leaves, and takes this
    /// message with it. Do not use it for anything that may be followed by a long wait.
    pub fn append_message_for_request(
        &self,
        take: &TakeId,
        message: &Message,
    ) -> Result<StoredMessage> {
        let now = self.now_ms();
        self.write_deferred(|tx| {
            require_take_exists(tx, take)?;
            append_in(tx, take.as_str(), message, &IndexText::Default, now)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;

    /// `PRAGMA synchronous`: 1 is NORMAL, 2 is FULL.
    fn level(store: &Store) -> i64 {
        store
            .read(|conn| Ok(conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?))
            .unwrap()
    }

    fn write(store: &Store, flush: Flush, fails: bool) -> Result<()> {
        store.write_flushed(
            |_| Ok(flush),
            |tx| {
                tx.execute(
                    "INSERT INTO kv (key, value, updated_ms) VALUES (?1, 'x', 0)",
                    [format!("{flush:?}{fails}{}", tx.last_insert_rowid())],
                )?;
                if fails {
                    return Err(StoreError::ClaimNotOpen {
                        claim: "1".into(),
                        state: "made up".into(),
                    });
                }
                Ok(())
            },
        )
    }

    #[test]
    fn a_write_that_must_be_on_disk_is_synced_whatever_came_before_it() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path().join("recode.db")).unwrap();
        assert_eq!(level(&store), 2, "a new store syncs every commit");

        write(&store, Flush::WithNext, false).unwrap();
        assert_eq!(level(&store), 1);
        // A deferred write that fails must not leave the next one unsynced either.
        write(&store, Flush::WithNext, true).unwrap_err();
        store
            .write(|tx| {
                let level: i64 = tx.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
                assert_eq!(level, 2, "the level is raised before the transaction opens");
                Ok(())
            })
            .unwrap();
        assert_eq!(level(&store), 2);
        assert_eq!(
            store.commit_counts(),
            CommitCounts {
                synced: 1,
                deferred: 1
            },
            "a write that failed is not a commit"
        );
    }
}
