//! [`Store`]: one open database.
//!
//! # Limits
//!
//! - One connection per store. Calls made through the same store wait for each other.
//! - The owner lock needs a file system with working `flock`-style locks; without one, opening
//!   fails instead of running with no way to tell a crashed process from a busy one.
//! - A process that crashes with no unfinished work leaves an empty lock file in
//!   `<database>.owners/`. Nothing sweeps those: a file there may belong to a store that is
//!   still opening, and only owners that appear in the journal are safe to probe.
//! - `<database>.owners/` sits beside the real database file: symbolic links in the path are
//!   resolved first, so stores that reach one file under different names see each other. Hard
//!   links are not resolved. Two hard-linked names for one database get two lock directories,
//!   and a store on one name takes the other's in-flight work for abandoned.
//! - Deleting `<database>.owners/` while stores are open has the same effect: their work looks
//!   abandoned to the next [`Store::recover`].

use crate::error::StoreError;
use crate::flush::{CommitCounts, Db, Flush};
use crate::schema::{self, AppliedMigration};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// The result of a store operation.
pub type Result<T> = std::result::Result<T, StoreError>;

/// How long a write waits for another process to release the database before it fails with
/// [`StoreError::Busy`], in milliseconds.
pub const BUSY_TIMEOUT_MS: u64 = 10_000;

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

fn system_clock() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn io_error(path: &Path, error: &std::io::Error) -> StoreError {
    StoreError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    }
}

/// The file lock that says "the process that opened this store is still alive".
///
/// Each open store creates `<database>.owners/<owner>.lock` and holds an exclusive lock on it for
/// as long as it lives. The operating system drops the lock when the process dies, however it
/// dies, so another process can tell a crashed owner from a busy one without heartbeats or
/// timeouts: if the lock can be taken, nobody is holding it.
struct OwnerLock {
    /// The database file with every symbolic link resolved. Lock files live beside this path,
    /// so every store on the same file looks in the same directory whatever name it opened.
    database: PathBuf,
    path: PathBuf,
    /// Held for its lock. Never read.
    _file: File,
}

impl OwnerLock {
    fn dir(database: &Path) -> PathBuf {
        let mut name = database
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(".owners");
        database.with_file_name(name)
    }

    fn acquire(database: &Path, owner: &str) -> Result<OwnerLock> {
        let dir = OwnerLock::dir(database);
        std::fs::create_dir_all(&dir).map_err(|error| io_error(&dir, &error))?;
        let path = dir.join(format!("{owner}.lock"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| io_error(&path, &error))?;
        match file.try_lock() {
            Ok(()) => Ok(OwnerLock {
                database: database.to_path_buf(),
                path,
                _file: file,
            }),
            // The name is 80 random bits; nobody else can be holding it.
            Err(TryLockError::WouldBlock) => Err(StoreError::Io {
                path: path.display().to_string(),
                message: "the owner lock is already held".to_string(),
            }),
            Err(TryLockError::Error(error)) => Err(io_error(&path, &error)),
        }
    }

    /// Whether the store that created `owner`'s lock is still open somewhere.
    fn is_alive(database: &Path, owner: &str) -> bool {
        let path = OwnerLock::dir(database).join(format!("{owner}.lock"));
        let file = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => file,
            // A store removes its lock file when it closes cleanly.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            // Cannot tell. Saying "alive" leaves its work alone, which is the safe mistake.
            Err(_) => return true,
        };
        match file.try_lock() {
            Ok(()) => {
                // Nobody holds it: the owner is gone. Tidy up; the lock ends when `file` drops.
                let _ = std::fs::remove_file(&path);
                false
            }
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Error(_)) => true,
        }
    }
}

impl Drop for OwnerLock {
    fn drop(&mut self) {
        // Remove the name first; the lock itself ends when the file closes right after.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// One open database.
///
/// Every method blocks: call them from `tokio::task::spawn_blocking` when on an async thread.
/// A `Store` is `Send + Sync`; share it with `Arc<Store>`. Reads see a consistent snapshot, and
/// every write is a single `BEGIN IMMEDIATE` transaction that either happens whole or not at all.
///
/// Keep the same `Store` open for as long as the process drives takes: while it is open, other
/// processes' [`Store::recover`] leaves its unfinished runs and model calls alone.
pub struct Store {
    db: Mutex<Db>,
    path: Option<PathBuf>,
    owner: String,
    lock: Option<OwnerLock>,
    clock: Clock,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Open the database at `path`, creating the file and its directory if they are missing, and
    /// apply any migrations it has not seen.
    ///
    /// Fails with [`StoreError::NewerSchema`] if a newer build wrote the file, and with
    /// [`StoreError::NotAStore`] if the file is some other program's. Neither changes the file.
    /// A new file, or an empty one that was already there, is made readable and writable by its
    /// owner only (on Unix). A database that already holds data keeps the mode it has.
    pub fn open(path: impl AsRef<Path>) -> Result<Store> {
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| io_error(parent, &error))?;
        }
        let mut conn = Connection::open(path)?;
        // An empty file is a database with nothing in it yet, whether SQLite made it a moment
        // ago or it was already there (a process that died between creating the file and
        // restricting it leaves exactly that). Either way it is about to hold conversations,
        // so it becomes private now, before the log files that copy its mode exist.
        let empty = std::fs::metadata(path)
            .map(|meta| meta.len() == 0)
            .map_err(|error| io_error(path, &error))?;
        if empty {
            restrict_to_owner(path)?;
        }
        let label = path.display().to_string();
        schema::prepare(&mut conn, &label, system_clock())?;
        let owner = new_owner(&conn)?;
        // The lock goes beside the real file, not beside the name it was opened by. SQLite
        // follows a symbolic link to the database; if the lock directory did not, a store that
        // came in through a link would look for the other stores' locks in the wrong place,
        // find none, and declare their in-flight work abandoned.
        let real = std::fs::canonicalize(path).map_err(|error| io_error(path, &error))?;
        let lock = OwnerLock::acquire(&real, &owner)?;
        Ok(Store {
            db: Mutex::new(Db::new(conn)),
            path: Some(path.to_path_buf()),
            owner,
            lock: Some(lock),
            clock: Arc::new(system_clock),
        })
    }

    /// A private database that lives in memory and vanishes when the store is dropped. For tests
    /// and throwaway runs. No other store can see it, so there is nothing for it to recover.
    pub fn open_in_memory() -> Result<Store> {
        let mut conn = Connection::open_in_memory()?;
        schema::prepare(&mut conn, ":memory:", system_clock())?;
        let owner = new_owner(&conn)?;
        Ok(Store {
            db: Mutex::new(Db::new(conn)),
            path: None,
            owner,
            lock: None,
            clock: Arc::new(system_clock),
        })
    }

    /// Replace the clock every timestamp comes from. For tests and deterministic replays; the
    /// default is the system clock. The function returns milliseconds since the Unix epoch.
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Store {
        self.clock = Arc::new(clock);
        self
    }

    /// Where the database file is. `None` for an in-memory store.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The name this open store writes on the runs and calls it starts, for example
    /// `own_3f9a...`. Unique per open; it is how [`Store::recover`] tells whose work is whose.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The schema version of the open database. Always [`crate::SCHEMA_VERSION`] after a
    /// successful open.
    pub fn schema_version(&self) -> Result<i64> {
        self.read(schema::version)
    }

    /// The migrations that have been applied, oldest first, with the time each ran.
    pub fn applied_migrations(&self) -> Result<Vec<AppliedMigration>> {
        self.read(schema::applied)
    }

    /// The current time from this store's clock, in milliseconds since the Unix epoch.
    pub fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    /// How many commits this open store has made so far, and how many of them were synced at once.
    pub fn commit_counts(&self) -> CommitCounts {
        self.db().commits
    }

    fn db(&self) -> MutexGuard<'_, Db> {
        // A poisoned mutex means a thread panicked while holding the connection. Its transaction
        // was rolled back as the stack unwound (rusqlite's `Transaction` does that on drop), so
        // the connection is idle again and safe to keep using.
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep at most `kib` KiB of the database in memory. For a store that stays open and is asked
    /// for little at a time.
    pub fn keep_at_most(&self, kib: u32) -> Result<()> {
        let size = -i64::from(kib);
        Ok(self.db().conn.pragma_update(None, "cache_size", size)?)
    }

    /// Run `work` against one snapshot of the database. Statements inside all see the same data
    /// even while other processes write.
    pub(crate) fn read<T>(&self, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let db = self.db();
        let tx = db.conn.unchecked_transaction()?;
        let value = work(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Run `work` in one `BEGIN IMMEDIATE` transaction. The write lock is taken before the first
    /// statement, so nothing read inside can be stale by the time it is written. An error rolls
    /// everything back. The commit is on disk before this returns.
    pub(crate) fn write<T>(&self, work: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        self.write_flushed(|_| Ok(Flush::Now), work)
    }

    /// Like [`Store::write`], with the commit left for the next synced one ([`Flush::WithNext`]).
    /// Only for writes nothing outside the database depends on yet, before a synced write follows.
    pub(crate) fn write_deferred<T>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        self.write_flushed(|_| Ok(Flush::WithNext), work)
    }

    /// Like [`Store::write`], with `flush` choosing when the commit has to be on disk. It is asked
    /// before the transaction opens, because the level cannot change inside one, so it may only
    /// read what never changes once written, such as a tool call's effect.
    pub(crate) fn write_flushed<T>(
        &self,
        flush: impl FnOnce(&Connection) -> Result<Flush>,
        work: impl FnOnce(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut db = self.db();
        let flush = flush(&db.conn)?;
        db.set_flush(flush)?;
        let tx = db
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = work(&tx)?;
        tx.commit()?;
        match flush {
            Flush::Now => db.commits.synced += 1,
            Flush::WithNext => db.commits.deferred += 1,
        }
        Ok(value)
    }

    /// Whether the store that wrote `owner` on a row is still open in some process.
    pub(crate) fn owner_is_alive(&self, owner: &str) -> bool {
        if owner == self.owner {
            return true;
        }
        match &self.lock {
            Some(lock) => OwnerLock::is_alive(&lock.database, owner),
            // An in-memory database has no other owners.
            None => false,
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = db.conn.execute_batch("PRAGMA optimize;");
    }
}

/// A name no other open store has: `own_` and 80 random bits in hex. SQLite supplies the
/// randomness, which saves a dependency.
fn new_owner(conn: &Connection) -> Result<String> {
    let random: String =
        conn.query_row("SELECT lower(hex(randomblob(10)))", [], |row| row.get(0))?;
    Ok(format!("own_{random}"))
}

#[cfg(unix)]
fn restrict_to_owner(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| io_error(path, &error))
}

#[cfg(not(unix))]
fn restrict_to_owner(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_can_be_shared_between_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Store>();
    }

    #[test]
    fn the_clock_can_be_replaced() {
        let store = Store::open_in_memory().unwrap().with_clock(|| 42);
        assert_eq!(store.now_ms(), 42);
        assert!(store.path().is_none());
        assert!(store.owner().starts_with("own_"));
        assert_eq!(store.owner().len(), 4 + 20);
    }

    #[test]
    fn in_memory_stores_know_only_themselves() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.owner_is_alive(store.owner()));
        assert!(!store.owner_is_alive("own_someone_else"));
    }

    #[test]
    fn a_store_keeps_as_much_in_memory_as_it_was_told() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path().join("recode.db")).unwrap();
        let size = || {
            let ask = |conn: &rusqlite::Connection| {
                Ok(conn.query_row("PRAGMA cache_size", [], |row| row.get::<_, i64>(0))?)
            };
            store.read(ask).unwrap()
        };
        assert_eq!(size(), -16_384);
        store.keep_at_most(2_048).unwrap();
        assert_eq!(size(), -2_048);
    }
}
