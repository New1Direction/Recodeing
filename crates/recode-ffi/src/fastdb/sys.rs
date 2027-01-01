//! Raw C11 ABI bindings for fastDB (`engine/third_party/fastdb/fastdb_c.h`).

use std::ffi::{c_char, c_int, c_void};
use std::ptr;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RawSync {
    Full = 0,
    Normal = 1,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct RawOptions {
    pub(super) sync: RawSync,
    pub(super) map_size: u64,
    pub(super) checkpoint_bytes: u64,
    pub(super) memory_limit: u64,
    pub(super) check_on_open: c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct RawStats {
    pub(super) version: u64,
    pub(super) pages: u64,
    pub(super) free_pages: u64,
    pub(super) log_bytes: u64,
    pub(super) checkpoints: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct RawSlice {
    pub(super) data: *const c_char,
    pub(super) len: usize,
}

#[repr(C)]
pub(super) struct RawPutOptions {
    pub(super) has_expected_revision: c_int,
    pub(super) expected_revision: u64,
    pub(super) expires_at: u64,
    pub(super) model: RawSlice,
    pub(super) embedding: *const f32,
    pub(super) embedding_len: usize,
    pub(super) source_run: RawSlice,
    pub(super) source_sequence: u64,
}

#[repr(C)]
pub(super) struct RawRecord {
    pub(super) scope: RawSlice,
    pub(super) key: RawSlice,
    pub(super) value: RawSlice,
    pub(super) revision: u64,
    pub(super) updated_at: u64,
    pub(super) expires_at: u64,
    pub(super) model: RawSlice,
    pub(super) embedding: *const f32,
    pub(super) embedding_len: usize,
    pub(super) source_run: RawSlice,
    pub(super) source_sequence: u64,
}

#[repr(C)]
pub(super) struct RawEvent {
    pub(super) scope: RawSlice,
    pub(super) run: RawSlice,
    pub(super) sequence: u64,
    pub(super) time: u64,
    pub(super) kind: RawSlice,
    pub(super) payload: RawSlice,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct RawBatch {
    pub(super) first: u64,
    pub(super) last: u64,
    pub(super) inserted: u64,
}

#[repr(C)]
pub(super) struct RawRun {
    pub(super) scope: RawSlice,
    pub(super) run: RawSlice,
    pub(super) last: u64,
    pub(super) pruned: u64,
}

#[repr(C)]
pub(super) struct FastDbRaw {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct ReadTxnRaw {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct WriteTxnRaw {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct StoreRaw {
    _private: [u8; 0],
}

pub(super) type RecordCb = unsafe extern "C" fn(*const RawRecord, *mut c_void) -> c_int;
pub(super) type EventCb = unsafe extern "C" fn(*const RawEvent, *mut c_void) -> c_int;

unsafe extern "C" {
    pub(super) fn fastdb_options_default() -> RawOptions;
    pub(super) fn fastdb_open(
        path: *const c_char,
        opt: *const RawOptions,
        out: *mut *mut FastDbRaw,
    ) -> c_int;
    pub(super) fn fastdb_open_readonly_checkpoint(
        path: *const c_char,
        opt: *const RawOptions,
        out: *mut *mut FastDbRaw,
    ) -> c_int;
    pub(super) fn fastdb_close(db: *mut FastDbRaw);
    pub(super) fn fastdb_checkpoint(db: *mut FastDbRaw) -> c_int;
    pub(super) fn fastdb_verify(db: *mut FastDbRaw) -> c_int;
    pub(super) fn fastdb_stats(db: *mut FastDbRaw, out: *mut RawStats) -> c_int;

    pub(super) fn fastdb_read_begin(db: *mut FastDbRaw) -> *mut ReadTxnRaw;
    pub(super) fn fastdb_read_end(r: *mut ReadTxnRaw);

    pub(super) fn fastdb_write_begin(db: *mut FastDbRaw) -> *mut WriteTxnRaw;
    pub(super) fn fastdb_write_commit(w: *mut WriteTxnRaw) -> c_int;
    pub(super) fn fastdb_write_abort(w: *mut WriteTxnRaw);

    pub(super) fn fastdb_store_open(
        db: *mut FastDbRaw,
        name: *const c_char,
        name_len: usize,
        out: *mut *mut StoreRaw,
    ) -> c_int;
    pub(super) fn fastdb_store_open_readonly(
        db: *mut FastDbRaw,
        name: *const c_char,
        name_len: usize,
        out: *mut *mut StoreRaw,
    ) -> c_int;
    pub(super) fn fastdb_store_close(store: *mut StoreRaw);

    pub(super) fn fastdb_store_put(
        store: *const StoreRaw,
        w: *mut WriteTxnRaw,
        scope: RawSlice,
        key: RawSlice,
        value: RawSlice,
        now: u64,
        opt: *const RawPutOptions,
        out_revision: *mut u64,
    ) -> c_int;
    pub(super) fn fastdb_store_get(
        store: *const StoreRaw,
        r: *const ReadTxnRaw,
        scope: RawSlice,
        key: RawSlice,
        now: u64,
        out: *mut RawRecord,
    ) -> c_int;
    pub(super) fn fastdb_store_prefix(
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
    pub(super) fn fastdb_store_append_batch(
        store: *const StoreRaw,
        w: *mut WriteTxnRaw,
        events: *const RawEvent,
        count: usize,
        out: *mut RawBatch,
    ) -> c_int;
    pub(super) fn fastdb_store_run(
        store: *const StoreRaw,
        r: *const ReadTxnRaw,
        scope: RawSlice,
        run: RawSlice,
        out: *mut RawRun,
    ) -> c_int;
    pub(super) fn fastdb_store_replay(
        store: *const StoreRaw,
        r: *const ReadTxnRaw,
        scope: RawSlice,
        run: RawSlice,
        after: u64,
        limit: usize,
        cb: EventCb,
        ctx: *mut c_void,
    ) -> c_int;
    pub(super) fn fastdb_store_verify(store: *const StoreRaw, r: *const ReadTxnRaw) -> c_int;
}

pub(super) fn empty_slice() -> RawSlice {
    RawSlice {
        data: ptr::null(),
        len: 0,
    }
}

pub(super) fn slice_from_bytes(bytes: &[u8]) -> RawSlice {
    if bytes.is_empty() {
        empty_slice()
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
pub(super) unsafe fn slice_to_vec(raw: RawSlice) -> Vec<u8> {
    if raw.len == 0 || raw.data.is_null() {
        return Vec::new();
    }
    // SAFETY: caller guarantees `raw.data` points to `raw.len` readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(raw.data.cast::<u8>(), raw.len) };
    bytes.to_vec()
}
