//! All events of a conversation, ready to be looked at.
//!
//! An index is a SQLite file beside the recording. It is made when somebody looks at the conversation for the first
//! time, from the recording and from the journal, and reads on from where it stopped the next time. Nothing is in it
//! that is not in those two, so it can be deleted at any time. A new one is made beside its place and moved there when
//! it has everything.
//!
//! The journal is believed about how something ended, about tokens and about cost, and the recording about when. What
//! the recording does not have, such as everything from before there was one, comes from the journal alone.
//!
//! # Limits
//!
//! - A run that was not recorded has times in milliseconds, no questions, no helpers, no first words, and not what an
//!   answer that broke off had said.
//! - What the recording and the journal both lack is not in the index. [`Summary`] says how much is known to be missing.
//! - One [`Index`] is for one thread at a time. Two processes can keep the same index up to date.

mod chain;
mod context;
mod detail;
mod effects;
mod files;
mod findings;
mod journal;
mod lines;
mod path;
mod profile;
mod trail;
mod view;
mod write;

pub use context::{
    Became, Carried, Difference, Given, Group, Instruction, Item, Offered, Piece, Source,
};
pub use detail::{Body, Call, Command, RestOf};
pub use effects::{Beyond, Reach};
pub use files::{Gap, Later, Moment, Part, Touched};
pub use findings::{Finding, Wrong};
pub use path::{Path as CriticalPath, Step, Together, What as Doing};
pub use profile::{Disk, More, Profile, Repeated, Share, Spread, Waits};
pub use trail::{Answer, Link, Said, Suspect, Suspects, Trail};
pub use view::{Agent, Filter, List, Name, Numbers, Sent, Size, Summary, Totals, Window};

use crate::trace::{self, Reading, TraceError};
use recode_core::{Coded, TakeId};
use recode_store::{Store, StoreError};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use write::{Live, Writer};

/// The name of the file in the folder of its conversation.
pub const FILE: &str = "index.db";
const VERSION: &str = "recode-debugger-index@v1";
const SCHEMA: &str = include_str!("index/schema.sql");
/// How long a step of reading holds others off, and after how many lines it looks at the time.
const STEP_TIME: Duration = Duration::from_millis(40);
const LINES_AT_ONCE: usize = 64;

/// Why there is no index, or no answer from it.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("the index of this conversation cannot be used: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("the folder of this conversation cannot be used: {0}")]
    Files(#[from] std::io::Error),
    #[error(transparent)]
    Recording(#[from] TraceError),
    #[error(transparent)]
    Journal(#[from] StoreError),
}

impl Coded for IndexError {
    fn code(&self) -> &'static str {
        match self {
            Self::Database(_) => "debugger_index",
            Self::Files(_) => "debugger_files",
            Self::Recording(error) => error.code(),
            Self::Journal(error) => error.code(),
        }
    }
}

type Result<T> = std::result::Result<T, IndexError>;

/// What reading on brought.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// Whether there is more to read already.
    pub is_behind: bool,
    /// The events that are new or different, unless they are too many to be named.
    pub events: Vec<i64>,
    pub too_many: bool,
}

/// The index of one conversation.
pub struct Index {
    db: Connection,
    folder: PathBuf,
    take: TakeId,
    live: Live,
    /// Where it is until it has everything for the first time.
    unfinished: Option<PathBuf>,
}

impl Drop for Index {
    fn drop(&mut self) {
        if let Some(path) = &self.unfinished {
            let _ = fs::remove_file(path);
        }
    }
}

impl Index {
    /// The index in the folder of the conversation, or an empty one when there is none that can be read.
    pub fn open(folder: &Path, take: &TakeId) -> Result<Self> {
        trace::private_folder(folder)?;
        // What nobody looks at goes first when the recordings take too much room ([`crate::room`]).
        let _ = File::open(folder.join(trace::FILE))
            .and_then(|recording| recording.set_modified(SystemTime::now()));
        let _alone = only_one(folder)?;
        let (db, unfinished) = match ready(&folder.join(FILE), take) {
            Ok(Some(db)) => (db, None),
            Err(IndexError::Database(error)) if is_busy(&error) => return Err(error.into()),
            _ => {
                let path = beside(folder);
                (made(&path, take)?, Some(path))
            }
        };
        let live = Live::load(&db)?;
        Ok(Self {
            db,
            folder: folder.to_path_buf(),
            take: take.clone(),
            live,
            unfinished,
        })
    }

    /// A second look at this index, so that what takes long does not hold up whoever uses the first. `None` as long as
    /// this one has not taken its place.
    pub fn beside(&self) -> Result<Option<Self>> {
        if self.unfinished.is_some() {
            return Ok(None);
        }
        let _alone = only_one(&self.folder)?;
        let Some(db) = ready(&self.folder.join(FILE), &self.take)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            live: Live::load(&db)?,
            db,
            folder: self.folder.clone(),
            take: self.take.clone(),
            unfinished: None,
        }))
    }

    /// Delete the index in the folder of a conversation. The next one is made from the beginning.
    pub fn discard(folder: &Path) -> Result<()> {
        let _alone = only_one(folder)?;
        remove(folder)
    }

    /// Read what is new in the recording and in `journal`.
    pub fn catch_up(&mut self, journal: &Store) -> Result<Changed> {
        // It was put in its place, and then it could not be opened there.
        if self.db.path().is_none_or(str::is_empty) {
            *self = Self::open(&self.folder, &self.take)?;
        }
        if self.is_of_another_recording()? {
            let path = beside(&self.folder);
            self.db = made(&path, &self.take)?;
            self.unfinished = Some(path);
            self.live = Live::load(&self.db)?;
        }
        let write = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        // Another process may have read on meanwhile.
        if Live::stamp_in(&write)? != self.live.stamp() {
            self.live = Live::load(&write)?;
        }
        let mut writer = Writer {
            db: &write,
            live: &mut self.live,
            journal,
            take: &self.take,
        };
        let read = writer.read_on(&self.folder.join(trace::FILE));
        match read.and_then(|changed| Ok((changed, write.commit()?))) {
            Ok((changed, ())) => {
                if !changed.is_behind {
                    self.finish()?;
                }
                Ok(changed)
            }
            Err(error) => {
                self.live = Live::load(&self.db)?;
                Err(error)
            }
        }
    }

    /// How many bytes of the recording have been read.
    pub fn has_read(&self) -> u64 {
        self.live.offset()
    }

    /// Put an index that is whole now in its place. As long as that fails, it stays where it is.
    fn finish(&mut self) -> Result<()> {
        let Some(path) = &self.unfinished else {
            return Ok(());
        };
        // This waits until the disk has all of it, so what is found by the name later is whole.
        self.db
            .execute_batch("PRAGMA synchronous = NORMAL; PRAGMA journal_mode = WAL;")?;
        let _alone = only_one(&self.folder)?;
        remove(&self.folder)?;
        // SQLite must not have it open while it gets another name.
        self.db = Connection::open_in_memory()?;
        let place = self.folder.join(FILE);
        fs::rename(path, &place)?;
        self.unfinished = None;
        self.db = connected(&place)?;
        Ok(())
    }

    fn is_of_another_recording(&self) -> Result<bool> {
        let read = self.live.offset();
        if read == 0 {
            return Ok(false);
        }
        let path = self.folder.join(trace::FILE);
        let length = match fs::metadata(&path) {
            Ok(about) => about.len(),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error.into()),
        };
        Ok(length < read || trace::made(&path)? != self.live.made())
    }
}

/// Holds off every other process that opens the index in `folder` or puts one there.
fn only_one(folder: &Path) -> Result<File> {
    let folder = File::open(folder)?;
    folder.lock()?;
    Ok(folder)
}

/// Where an index is made before it takes the place of the last one.
fn beside(folder: &Path) -> PathBuf {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let number = MADE.fetch_add(1, Ordering::Relaxed);
    folder.join(format!("{FILE}.{}-{number}", std::process::id()))
}

/// Remove the index in `folder`, with what SQLite keeps beside it.
fn remove(folder: &Path) -> Result<()> {
    for end in ["", "-wal", "-shm"] {
        match fs::remove_file(folder.join(format!("{FILE}{end}"))) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

fn is_busy(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    matches!(
        error.sqlite_error_code(),
        Some(DatabaseBusy | DatabaseLocked)
    )
}

/// The index at `path`, when it is one of this version and conversation.
fn ready(path: &Path, take: &TakeId) -> Result<Option<Connection>> {
    if !path.exists() {
        return Ok(None);
    }
    let db = connected(path)?;
    let about = |name| -> rusqlite::Result<Option<String>> {
        let sql = "SELECT value FROM about WHERE name = ?1";
        db.query_row(sql, [name], |row| row.get(0)).optional()
    };
    let is_right = about("version")?.as_deref() == Some(VERSION)
        && about("take")?.as_deref() == Some(take.as_str());
    Ok(is_right.then_some(db))
}

/// The database at `path`. A larger cache makes neither reading on nor looking faster, however long the conversation is.
fn opened(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.set_prepared_statement_cache_capacity(64);
    db.execute_batch("PRAGMA cache_size = -4000;")?;
    Ok(db)
}

fn connected(path: &Path) -> Result<Connection> {
    let db = opened(path)?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    Ok(db)
}

/// A new, empty index at `path`. Nobody else knows of it, and what a power cut leaves of it is never read, so nothing
/// waits for the disk.
fn made(path: &Path, take: &TakeId) -> Result<Connection> {
    let _ = fs::remove_file(path);
    let mut options = File::options();
    options.write(true).create_new(true);
    // SQLite gives what it keeps beside a database the bits of that.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?;
    let db = opened(path)?;
    db.execute_batch("PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF;")?;
    let write = Transaction::new_unchecked(&db, TransactionBehavior::Immediate)?;
    write.execute_batch(SCHEMA)?;
    write.execute(
        "INSERT INTO about (name, value) VALUES ('version', ?1), ('take', ?2)",
        params![VERSION, take.as_str()],
    )?;
    write.commit()?;
    Ok(db)
}

#[cfg(test)]
mod tests;
