//! Safe Rust bindings to fastDB (`fastdb_c.h`) for shadow mirroring and replay.
//!
//! # Limits
//! - One writable [`FastDb`] handle per database file per OS process (`LOCK_EX`); concurrent
//!   readers and serialized writers share one `Arc<FastDb>` inside the process.
//! - Other processes can inspect the last durable checkpoint without acquiring the writer lock via
//!   [`FastDb::open_readonly_checkpoint`].
//! - Only the `Db` and `local::Store` subset needed by Recodeing is wrapped here.

use std::ffi::{CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawSync {
    Full = 0,
    Normal = 1,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawOptions {
    sync: RawSync,
    map_size: u64,
    checkpoint_bytes: u64,
    memory_limit: u64,
    check_on_open: c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawStats {
    version: u64,
    pages: u64,
    free_pages: u64,
    log_bytes: u64,
    checkpoints: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawSlice {
    data: *const c_char,
    len: usize,
}

#[repr(C)]
struct RawPutOptions {
    has_expected_revision: c_int,
    expected_revision: u64,
    expires_at: u64,
    model: RawSlice,
    embedding: *const f32,
    embedding_len: usize,
    source_run: RawSlice,
    source_sequence: u64,
}

#[repr(C)]
struct RawRecord {
    scope: RawSlice,
    key: RawSlice,
    value: RawSlice,
    revision: u64,
    updated_at: u64,
    expires_at: u64,
    model: RawSlice,
    embedding: *const f32,
    embedding_len: usize,
    source_run: RawSlice,
    source_sequence: u64,
}

#[repr(C)]
struct RawEvent {
    scope: RawSlice,
    run: RawSlice,
    sequence: u64,
    time: u64,
    kind: RawSlice,
    payload: RawSlice,
}

#[repr(C)]
#[derive(Default)]
struct RawBatch {
    first: u64,
    last: u64,
    inserted: u64,
}

#[repr(C)]
struct RawRun {
    scope: RawSlice,
    run: RawSlice,
    last: u64,
    pruned: u64,
}

#[repr(C)]
struct FastDbRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct ReadTxnRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct WriteTxnRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct StoreRaw {
    _private: [u8; 0],
}

type RecordCb = unsafe extern "C" fn(*const RawRecord, *mut c_void) -> c_int;
type EventCb = unsafe extern "C" fn(*const RawEvent, *mut c_void) -> c_int;

unsafe extern "C" {
    fn fastdb_options_default() -> RawOptions;
    fn fastdb_open(
        path: *const c_char,
        opt: *const RawOptions,
        out: *mut *mut FastDbRaw,
    ) -> c_int;
    fn fastdb_open_readonly_checkpoint(
        path: *const c_char,
        opt: *const RawOptions,
        out: *mut *mut FastDbRaw,
    ) -> c_int;
    fn fastdb_close(db: *mut FastDbRaw);
    fn fastdb_checkpoint(db: *mut FastDbRaw) -> c_int;
    fn fastdb_verify(db: *mut FastDbRaw) -> c_int;
    fn fastdb_stats(db: *mut FastDbRaw, out: *mut RawStats) -> c_int;

    fn fastdb_read_begin(db: *mut FastDbRaw) -> *mut ReadTxnRaw;
    fn fastdb_read_end(r: *mut ReadTxnRaw);

    fn fastdb_write_begin(db: *mut FastDbRaw) -> *mut WriteTxnRaw;
    fn fastdb_write_commit(w: *mut WriteTxnRaw) -> c_int;
    fn fastdb_write_abort(w: *mut WriteTxnRaw);

    fn fastdb_store_open(
        db: *mut FastDbRaw,
        name: *const c_char,
        name_len: usize,
        out: *mut *mut StoreRaw,
    ) -> c_int;
    fn fastdb_store_open_readonly(
        db: *mut FastDbRaw,
        name: *const c_char,
        name_len: usize,
        out: *mut *mut StoreRaw,
    ) -> c_int;
    fn fastdb_store_close(store: *mut StoreRaw);

    fn fastdb_store_put(
        store: *const StoreRaw,
        w: *mut WriteTxnRaw,
        scope: RawSlice,
        key: RawSlice,
        value: RawSlice,
        now: u64,
        opt: *const RawPutOptions,
        out_revision: *mut u64,
    ) -> c_int;
    fn fastdb_store_get(
        store: *const StoreRaw,
        r: *const ReadTxnRaw,
        scope: RawSlice,
        key: RawSlice,
        now: u64,
        out: *mut RawRecord,
    ) -> c_int;
    fn fastdb_store_prefix(
        store: *const StoreRaw,
        r: *const ReadTxnRaw,
        scope: RawSlice,
        prefix: RawSlice,
        now: u64,
        limit: usize,
        after: RawSlice,
        cb: RecordCb,
        ctx: *mut c_void,
    ) -> c_int;
    fn fastdb_store_append_batch(
        store: *const StoreRaw,
        w: *mut WriteTxnRaw,
        events: *const RawEvent,
        count: usize,
        out: *mut RawBatch,
    ) -> c_int;
    fn fastdb_store_run(
        store: *const StoreRaw,
        r: *const ReadTxnRaw,
        scope: RawSlice,
        run: RawSlice,
        out: *mut RawRun,
    ) -> c_int;
    fn fastdb_store_replay(
        store: *const StoreRaw,
        r: *const ReadTxnRaw,
        scope: RawSlice,
        run: RawSlice,
        after: u64,
        limit: usize,
        cb: EventCb,
        ctx: *mut c_void,
    ) -> c_int;
    fn fastdb_store_verify(store: *const StoreRaw, r: *const ReadTxnRaw) -> c_int;
}

/// Durability mode for fastDB commits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FastDbSync {
    /// Flush every commit to durable media (`F_FULLFSYNC` on macOS, `fdatasync` on Linux).
    Full,
    /// Flush only at checkpoints (safe for shadow mirrors when SQLite already does full sync).
    #[default]
    Normal,
}

impl From<FastDbSync> for RawSync {
    fn from(value: FastDbSync) -> Self {
        match value {
            FastDbSync::Full => Self::Full,
            FastDbSync::Normal => Self::Normal,
        }
    }
}

/// Open options for [`FastDb`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FastDbOptions {
    pub sync: FastDbSync,
    pub map_size: u64,
    pub checkpoint_bytes: u64,
    pub memory_limit: u64,
    pub check_on_open: bool,
}

impl Default for FastDbOptions {
    fn default() -> Self {
        // SAFETY: `fastdb_options_default` is a pure function returning default POD options.
        let raw = unsafe { fastdb_options_default() };
        Self {
            sync: match raw.sync {
                RawSync::Full => FastDbSync::Full,
                RawSync::Normal => FastDbSync::Normal,
            },
            map_size: raw.map_size,
            checkpoint_bytes: raw.checkpoint_bytes,
            memory_limit: raw.memory_limit,
            check_on_open: raw.check_on_open != 0,
        }
    }
}

impl FastDbOptions {
    fn to_raw(self) -> RawOptions {
        RawOptions {
            sync: self.sync.into(),
            map_size: self.map_size,
            checkpoint_bytes: self.checkpoint_bytes,
            memory_limit: self.memory_limit,
            check_on_open: c_int::from(self.check_on_open),
        }
    }
}

/// Storage statistics from `fastdb_stats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct FastDbStats {
    pub version: u64,
    pub pages: u64,
    pub free_pages: u64,
    pub log_bytes: u64,
    pub checkpoints: u64,
}

/// Status code returned by fastDB C11 calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FastDbStatus {
    NotFound,
    Invalid,
    Full,
    Io,
    Corrupt,
    Locked,
    Exists,
    Schema,
    Conflict,
    Unknown(i32),
}

impl FastDbStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Invalid => "invalid",
            Self::Full => "full",
            Self::Io => "io",
            Self::Corrupt => "corrupt",
            Self::Locked => "locked",
            Self::Exists => "exists",
            Self::Schema => "schema",
            Self::Conflict => "conflict",
            Self::Unknown(_) => "unknown",
        }
    }

    fn from_raw(code: c_int) -> Result<(), FastDbError> {
        let status = match code {
            0 => return Ok(()),
            1 => Self::NotFound,
            2 => Self::Invalid,
            3 => Self::Full,
            4 => Self::Io,
            5 => Self::Corrupt,
            6 => Self::Locked,
            7 => Self::Exists,
            8 => Self::Schema,
            9 => Self::Conflict,
            other => Self::Unknown(other),
        };
        Err(FastDbError::Status(status))
    }
}

/// Error from a fastDB operation.
#[derive(Debug, thiserror::Error)]
pub enum FastDbError {
    #[error("fastDB status: {0:?}")]
    Status(FastDbStatus),
    #[error("fastDB path contains an interior NUL byte")]
    InvalidPath,
    #[error("fastDB failed to allocate a transaction")]
    TxnAlloc,
}

impl FastDbError {
    pub fn status(&self) -> Option<FastDbStatus> {
        match self {
            Self::Status(s) => Some(*s),
            Self::InvalidPath | Self::TxnAlloc => None,
        }
    }
}

impl recode_core::Coded for FastDbError {
    fn code(&self) -> &'static str {
        match self {
            Self::Status(FastDbStatus::Locked) => "fastdb_locked",
            Self::Status(FastDbStatus::Full) => "fastdb_full",
            Self::Status(FastDbStatus::Corrupt) => "fastdb_corrupt",
            Self::Status(_) => "fastdb_error",
            Self::InvalidPath => "fastdb_invalid_path",
            Self::TxnAlloc => "fastdb_txn_alloc",
        }
    }
}

fn slice_from_bytes(bytes: &[u8]) -> RawSlice {
    if bytes.is_empty() {
        RawSlice {
            data: ptr::null(),
            len: 0,
        }
    } else {
        RawSlice {
            data: bytes.as_ptr().cast::<c_char>(),
            len: bytes.len(),
        }
    }
}

/// Copy a `RawSlice` returned by fastDB into an owned `Vec<u8>`.
///
/// # Safety
/// `raw.data` must be valid for `raw.len` readable bytes (or `raw.len == 0`).
unsafe fn slice_to_vec(raw: RawSlice) -> Vec<u8> {
    if raw.len == 0 || raw.data.is_null() {
        return Vec::new();
    }
    // SAFETY: caller guarantees `raw.data` points to `raw.len` readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(raw.data.cast::<u8>(), raw.len) };
    bytes.to_vec()
}

/// Owned record copied out of a fastDB read transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FastDbRecord {
    pub scope: Vec<u8>,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub revision: u64,
    pub updated_at: u64,
    pub expires_at: u64,
}

/// Input event for [`FastDbStore::append_batch`].
#[derive(Clone, Copy, Debug)]
pub struct FastDbEventInput<'a> {
    pub scope: &'a [u8],
    pub run: &'a [u8],
    pub sequence: u64,
    pub time: u64,
    pub kind: &'a [u8],
    pub payload: &'a [u8],
}

/// Result of [`FastDbStore::append_batch`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FastDbBatchResult {
    pub first: u64,
    pub last: u64,
    pub inserted: u64,
}

/// Owned trace event copied out of [`FastDbStore::replay`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FastDbEvent {
    pub scope: Vec<u8>,
    pub run: Vec<u8>,
    pub sequence: u64,
    pub time: u64,
    pub kind: Vec<u8>,
    pub payload: Vec<u8>,
}

/// Summary of a trace run from [`FastDbStore::run_info`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FastDbRunInfo {
    pub last: u64,
    pub pruned: u64,
}

/// An opened fastDB database handle.
pub struct FastDb {
    raw: NonNull<FastDbRaw>,
}

// SAFETY: `fastdb::Db` is thread-safe for concurrent read transactions and internally serializes
// write transactions and checkpoints with mutexes and atomic snapshot pointers.
unsafe impl Send for FastDb {}
// SAFETY: Same as `Send`: all exposed `&self` methods map to thread-safe `fastdb::Db` operations.
unsafe impl Sync for FastDb {}

impl Drop for FastDb {
    fn drop(&mut self) {
        // SAFETY: `self.raw` came from `fastdb_open` or `fastdb_open_readonly_checkpoint` and is
        // closed exactly once here after all stores and transactions borrowing it have dropped.
        unsafe { fastdb_close(self.raw.as_ptr()) };
    }
}

impl FastDb {
    /// Open or create a writable fastDB database at `path`.
    pub fn open(path: &Path, options: FastDbOptions) -> Result<Arc<Self>, FastDbError> {
        let cpath =
            CString::new(path.as_os_str().as_bytes()).map_err(|_| FastDbError::InvalidPath)?;
        let raw_opt = options.to_raw();
        let mut out: *mut FastDbRaw = ptr::null_mut();
        // SAFETY: `cpath` is NUL-terminated, `raw_opt` is a valid `fastdb_options_t`, and `out`
        // receives an owned `fastdb_db_t*` when `FASTDB_OK` is returned.
        let rc = unsafe { fastdb_open(cpath.as_ptr(), &raw_opt, &mut out) };
        FastDbStatus::from_raw(rc)?;
        let raw = NonNull::new(out).ok_or(FastDbError::Status(FastDbStatus::Io))?;
        Ok(Arc::new(Self { raw }))
    }

    /// Open an isolated, CRC-verified read-only snapshot of the last durable checkpoint without
    /// acquiring the writer lock or touching WAL files.
    pub fn open_readonly_checkpoint(
        path: &Path,
        options: FastDbOptions,
    ) -> Result<Arc<Self>, FastDbError> {
        let cpath =
            CString::new(path.as_os_str().as_bytes()).map_err(|_| FastDbError::InvalidPath)?;
        let raw_opt = options.to_raw();
        let mut out: *mut FastDbRaw = ptr::null_mut();
        // SAFETY: `cpath` is NUL-terminated, `raw_opt` is valid, and `out` receives an owned
        // read-only `fastdb_db_t*` when `FASTDB_OK` is returned.
        let rc = unsafe { fastdb_open_readonly_checkpoint(cpath.as_ptr(), &raw_opt, &mut out) };
        FastDbStatus::from_raw(rc)?;
        let raw = NonNull::new(out).ok_or(FastDbError::Status(FastDbStatus::Io))?;
        Ok(Arc::new(Self { raw }))
    }

    /// Open or create a named `local::Store` inside this database.
    pub fn open_store(self: &Arc<Self>, name: &str) -> Result<FastDbStore, FastDbError> {
        let mut out: *mut StoreRaw = ptr::null_mut();
        let name_slice = slice_from_bytes(name.as_bytes());
        // SAFETY: `self.raw` is a live `fastdb_db_t*`, `name_slice` points to valid UTF-8 bytes
        // for the duration of the call, and `out` receives an owned `fastdb_store_t*` on success.
        let rc = unsafe {
            fastdb_store_open(self.raw.as_ptr(), name_slice.data, name_slice.len, &mut out)
        };
        FastDbStatus::from_raw(rc)?;
        let raw = NonNull::new(out).ok_or(FastDbError::Status(FastDbStatus::Io))?;
        Ok(FastDbStore {
            raw,
            db: Arc::clone(self),
        })
    }

    /// Open an existing named `local::Store` without creating or mutating tables.
    pub fn open_store_readonly(self: &Arc<Self>, name: &str) -> Result<FastDbStore, FastDbError> {
        let mut out: *mut StoreRaw = ptr::null_mut();
        let name_slice = slice_from_bytes(name.as_bytes());
        // SAFETY: `self.raw` is a live `fastdb_db_t*`, `name_slice` is valid for this call, and
        // `out` receives an owned `fastdb_store_t*` on success.
        let rc = unsafe {
            fastdb_store_open_readonly(self.raw.as_ptr(), name_slice.data, name_slice.len, &mut out)
        };
        FastDbStatus::from_raw(rc)?;
        let raw = NonNull::new(out).ok_or(FastDbError::Status(FastDbStatus::Io))?;
        Ok(FastDbStore {
            raw,
            db: Arc::clone(self),
        })
    }

    /// Begin a snapshot read transaction.
    pub fn read(&self) -> Result<FastDbReadTxn<'_>, FastDbError> {
        // SAFETY: `self.raw` is live for at least the lifetime `'_` of the returned transaction.
        let ptr = unsafe { fastdb_read_begin(self.raw.as_ptr()) };
        let raw = NonNull::new(ptr).ok_or(FastDbError::TxnAlloc)?;
        Ok(FastDbReadTxn { raw, _db: self })
    }

    /// Begin an exclusive write transaction. Aborts automatically on drop unless committed.
    pub fn write(&self) -> Result<FastDbWriteTxn<'_>, FastDbError> {
        // SAFETY: `self.raw` is live for at least the lifetime `'_` of the returned transaction.
        let ptr = unsafe { fastdb_write_begin(self.raw.as_ptr()) };
        let raw = NonNull::new(ptr).ok_or(FastDbError::TxnAlloc)?;
        Ok(FastDbWriteTxn {
            raw: Some(raw),
            _db: self,
        })
    }

    /// Flush the WAL into the main database file.
    pub fn checkpoint(&self) -> Result<(), FastDbError> {
        // SAFETY: `self.raw` is a live `fastdb_db_t*`.
        let rc = unsafe { fastdb_checkpoint(self.raw.as_ptr()) };
        FastDbStatus::from_raw(rc)
    }

    /// Run full structural B+tree verification.
    pub fn verify(&self) -> Result<(), FastDbError> {
        // SAFETY: `self.raw` is a live `fastdb_db_t*`.
        let rc = unsafe { fastdb_verify(self.raw.as_ptr()) };
        FastDbStatus::from_raw(rc)
    }

    /// Read current database statistics.
    pub fn stats(&self) -> Result<FastDbStats, FastDbError> {
        let mut raw = RawStats::default();
        // SAFETY: `self.raw` is a live `fastdb_db_t*` and `raw` is a valid out-pointer.
        let rc = unsafe { fastdb_stats(self.raw.as_ptr(), &mut raw) };
        FastDbStatus::from_raw(rc)?;
        Ok(FastDbStats {
            version: raw.version,
            pages: raw.pages,
            free_pages: raw.free_pages,
            log_bytes: raw.log_bytes,
            checkpoints: raw.checkpoints,
        })
    }
}

/// A read transaction borrowing a [`FastDb`].
pub struct FastDbReadTxn<'a> {
    raw: NonNull<ReadTxnRaw>,
    _db: &'a FastDb,
}

impl Drop for FastDbReadTxn<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.raw` was created by `fastdb_read_begin` on `self._db` and ends once here.
        unsafe { fastdb_read_end(self.raw.as_ptr()) };
    }
}

/// A write transaction borrowing a [`FastDb`].
pub struct FastDbWriteTxn<'a> {
    raw: Option<NonNull<WriteTxnRaw>>,
    _db: &'a FastDb,
}

impl FastDbWriteTxn<'_> {
    /// Commit the write transaction. Always consumes the underlying handle, even on error.
    pub fn commit(mut self) -> Result<(), FastDbError> {
        let Some(raw) = self.raw.take() else {
            return Err(FastDbError::Status(FastDbStatus::Invalid));
        };
        // SAFETY: `fastdb_write_commit` always consumes and frees `raw` (even on error), and
        // `self.raw.take()` ensures `Drop` will not touch it again.
        let rc = unsafe { fastdb_write_commit(raw.as_ptr()) };
        FastDbStatus::from_raw(rc)
    }

    fn as_ptr(&self) -> *mut WriteTxnRaw {
        self.raw.map_or(ptr::null_mut(), NonNull::as_ptr)
    }
}

impl Drop for FastDbWriteTxn<'_> {
    fn drop(&mut self) {
        if let Some(raw) = self.raw.take() {
            // SAFETY: `raw` was not committed and is aborted/freed exactly once here.
            unsafe { fastdb_write_abort(raw.as_ptr()) };
        }
    }
}

/// Handle to a named `fastdb::local::Store`.
///
/// Field drop order is significant: `raw` is closed in [`Drop`] while `db` is still alive.
pub struct FastDbStore {
    raw: NonNull<StoreRaw>,
    db: Arc<FastDb>,
}

// SAFETY: `fastdb::local::Store` holds immutable table handles and a `Db*`; all operations take a
// transaction created from the owning thread-safe `FastDb`.
unsafe impl Send for FastDbStore {}
// SAFETY: Same as `Send`.
unsafe impl Sync for FastDbStore {}

impl Drop for FastDbStore {
    fn drop(&mut self) {
        // SAFETY: `self.raw` was opened from `self.db` (still alive during `Drop::drop`) and is
        // freed exactly once here.
        unsafe { fastdb_store_close(self.raw.as_ptr()) };
    }
}

impl FastDbStore {
    /// The underlying database handle.
    pub fn db(&self) -> &Arc<FastDb> {
        &self.db
    }

    /// Upsert a scoped record inside an active write transaction.
    pub fn put(
        &self,
        txn: &mut FastDbWriteTxn<'_>,
        scope: &[u8],
        key: &[u8],
        value: &[u8],
        now: u64,
    ) -> Result<u64, FastDbError> {
        let mut rev: u64 = 0;
        // SAFETY: `self.raw` and `txn` are live; all input slices remain valid during the call.
        let rc = unsafe {
            fastdb_store_put(
                self.raw.as_ptr(),
                txn.as_ptr(),
                slice_from_bytes(scope),
                slice_from_bytes(key),
                slice_from_bytes(value),
                now,
                ptr::null(),
                &mut rev,
            )
        };
        FastDbStatus::from_raw(rc)?;
        Ok(rev)
    }

    /// Fetch a scoped record inside an active read transaction.
    pub fn get(
        &self,
        txn: &FastDbReadTxn<'_>,
        scope: &[u8],
        key: &[u8],
        now: u64,
    ) -> Option<FastDbRecord> {
        let mut raw = RawRecord {
            scope: RawSlice {
                data: ptr::null(),
                len: 0,
            },
            key: RawSlice {
                data: ptr::null(),
                len: 0,
            },
            value: RawSlice {
                data: ptr::null(),
                len: 0,
            },
            revision: 0,
            updated_at: 0,
            expires_at: 0,
            model: RawSlice {
                data: ptr::null(),
                len: 0,
            },
            embedding: ptr::null(),
            embedding_len: 0,
            source_run: RawSlice {
                data: ptr::null(),
                len: 0,
            },
            source_sequence: 0,
        };
        // SAFETY: `self.raw` and `txn.raw` are live; returned slice views stay valid until `txn`
        // ends, and we copy them out into owned `Vec<u8>` immediately.
        let found = unsafe {
            fastdb_store_get(
                self.raw.as_ptr(),
                txn.raw.as_ptr(),
                slice_from_bytes(scope),
                slice_from_bytes(key),
                now,
                &mut raw,
            )
        };
        if found == 0 {
            return None;
        }
        // SAFETY: `fastdb_store_get` returned 1, populating `raw` with views valid for `txn`.
        unsafe {
            Some(FastDbRecord {
                scope: slice_to_vec(raw.scope),
                key: slice_to_vec(raw.key),
                value: slice_to_vec(raw.value),
                revision: raw.revision,
                updated_at: raw.updated_at,
                expires_at: raw.expires_at,
            })
        }
    }

    /// List records in `scope` whose key starts with `prefix` (paginated after `after`).
    pub fn prefix(
        &self,
        txn: &FastDbReadTxn<'_>,
        scope: &[u8],
        prefix: &[u8],
        now: u64,
        limit: usize,
        after: &[u8],
    ) -> Result<Vec<FastDbRecord>, FastDbError> {
        unsafe extern "C" fn collect(rec: *const RawRecord, ctx: *mut c_void) -> c_int {
            if rec.is_null() || ctx.is_null() {
                return 1;
            }
            // SAFETY: `rec` points to a valid `fastdb_record_t` for the callback's duration, and
            // `ctx` is `&mut Vec<FastDbRecord>` passed directly from `prefix`.
            unsafe {
                let r = &*rec;
                let out = &mut *ctx.cast::<Vec<FastDbRecord>>();
                out.push(FastDbRecord {
                    scope: slice_to_vec(r.scope),
                    key: slice_to_vec(r.key),
                    value: slice_to_vec(r.value),
                    revision: r.revision,
                    updated_at: r.updated_at,
                    expires_at: r.expires_at,
                });
            }
            0
        }

        let mut out = Vec::new();
        // SAFETY: `self.raw` and `txn.raw` are live; `collect` copies slices without panicking.
        let rc = unsafe {
            fastdb_store_prefix(
                self.raw.as_ptr(),
                txn.raw.as_ptr(),
                slice_from_bytes(scope),
                slice_from_bytes(prefix),
                now,
                limit,
                slice_from_bytes(after),
                collect,
                (&raw mut out).cast::<c_void>(),
            )
        };
        FastDbStatus::from_raw(rc)?;
        Ok(out)
    }

    /// Append a batch of trace events for one `(scope, run)` inside an active write transaction.
    pub fn append_batch(
        &self,
        txn: &mut FastDbWriteTxn<'_>,
        events: &[FastDbEventInput<'_>],
    ) -> Result<FastDbBatchResult, FastDbError> {
        let raw_events: Vec<RawEvent> = events
            .iter()
            .map(|e| RawEvent {
                scope: slice_from_bytes(e.scope),
                run: slice_from_bytes(e.run),
                sequence: e.sequence,
                time: e.time,
                kind: slice_from_bytes(e.kind),
                payload: slice_from_bytes(e.payload),
            })
            .collect();
        let ptr = if raw_events.is_empty() {
            ptr::null()
        } else {
            raw_events.as_ptr()
        };
        let mut out = RawBatch::default();
        // SAFETY: `raw_events` and every borrowed slice in `events` stay alive for the call.
        let rc = unsafe {
            fastdb_store_append_batch(self.raw.as_ptr(), txn.as_ptr(), ptr, raw_events.len(), &mut out)
        };
        FastDbStatus::from_raw(rc)?;
        Ok(FastDbBatchResult {
            first: out.first,
            last: out.last,
            inserted: out.inserted,
        })
    }

    /// Return the trace run summary `(last, pruned)` if the run exists.
    pub fn run_info(
        &self,
        txn: &FastDbReadTxn<'_>,
        scope: &[u8],
        run: &[u8],
    ) -> Option<FastDbRunInfo> {
        let mut out = RawRun {
            scope: RawSlice {
                data: ptr::null(),
                len: 0,
            },
            run: RawSlice {
                data: ptr::null(),
                len: 0,
            },
            last: 0,
            pruned: 0,
        };
        // SAFETY: `self.raw` and `txn.raw` are live; `out` is a valid out-pointer.
        let found = unsafe {
            fastdb_store_run(
                self.raw.as_ptr(),
                txn.raw.as_ptr(),
                slice_from_bytes(scope),
                slice_from_bytes(run),
                &mut out,
            )
        };
        if found == 0 {
            None
        } else {
            Some(FastDbRunInfo {
                last: out.last,
                pruned: out.pruned,
            })
        }
    }

    /// Replay trace events for `(scope, run)` with `sequence > after`, up to `limit`.
    pub fn replay(
        &self,
        txn: &FastDbReadTxn<'_>,
        scope: &[u8],
        run: &[u8],
        after: u64,
        limit: usize,
    ) -> Result<Vec<FastDbEvent>, FastDbError> {
        unsafe extern "C" fn collect(ev: *const RawEvent, ctx: *mut c_void) -> c_int {
            if ev.is_null() || ctx.is_null() {
                return 1;
            }
            // SAFETY: `ev` points to a valid `fastdb_event_t` for the callback's duration, and
            // `ctx` is `&mut Vec<FastDbEvent>` passed directly from `replay`.
            unsafe {
                let e = &*ev;
                let out = &mut *ctx.cast::<Vec<FastDbEvent>>();
                out.push(FastDbEvent {
                    scope: slice_to_vec(e.scope),
                    run: slice_to_vec(e.run),
                    sequence: e.sequence,
                    time: e.time,
                    kind: slice_to_vec(e.kind),
                    payload: slice_to_vec(e.payload),
                });
            }
            0
        }

        let mut out = Vec::new();
        // SAFETY: `self.raw` and `txn.raw` are live; `collect` copies slices without panicking.
        let rc = unsafe {
            fastdb_store_replay(
                self.raw.as_ptr(),
                txn.raw.as_ptr(),
                slice_from_bytes(scope),
                slice_from_bytes(run),
                after,
                limit,
                collect,
                (&raw mut out).cast::<c_void>(),
            )
        };
        FastDbStatus::from_raw(rc)?;
        Ok(out)
    }

    /// Verify all `local::Store` invariants within `txn`.
    pub fn verify(&self, txn: &FastDbReadTxn<'_>) -> Result<(), FastDbError> {
        // SAFETY: `self.raw` and `txn.raw` are live.
        let rc = unsafe { fastdb_store_verify(self.raw.as_ptr(), txn.raw.as_ptr()) };
        FastDbStatus::from_raw(rc)
    }
}
