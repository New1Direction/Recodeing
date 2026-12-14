//! Metadata-validated per-file code-graph parse cache and fast PATH lookup helpers.

use crate::graph::{Lang, RawRef};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

/// Parameters for `code_graph`.
pub(crate) struct GraphOptions {
    pub(crate) query: Option<String>,
    pub(crate) limit: usize,
}

impl GraphOptions {
    pub fn parse(input: &Map<String, Value>) -> Result<Self, String> {
        let query = match input.get("query") {
            None => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("`query` must be a non-empty string".into());
                }
                if trimmed.len() > 128 {
                    return Err("`query` exceeds 128 bytes".into());
                }
                Some(trimmed.to_owned())
            }
            Some(_) => return Err("`query` must be a string".into()),
        };

        let limit = match input.get("limit") {
            None => 120,
            Some(value) => value
                .as_u64()
                .filter(|v| (1..=200).contains(v))
                .ok_or("`limit` must be an integer between 1 and 200")?
                as usize,
        };

        Ok(Self { query, limit })
    }
}

const MAX_CACHED_FILES: usize = 4_096;
const FRESH_WINDOW_NANOS: i128 = 2_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub len: u64,
    pub mtime_nanos: Option<i128>,
    pub ctime_nanos: Option<i128>,
    pub ino: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct CachedParse {
    stamp: FileStamp,
    pub lang: Lang,
    pub syms: usize,
    pub refs: Vec<RawRef>,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, CachedParse>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedParse>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn now_unix_nanos() -> Option<i128> {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos() as i128)
}

pub(crate) fn file_stamp(meta: &Metadata) -> FileStamp {
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128);
    #[cfg(unix)]
    let (ctime_nanos, ino) = {
        use std::os::unix::fs::MetadataExt;
        let ctime = (meta.ctime() as i128) * 1_000_000_000 + (meta.ctime_nsec() as i128);
        (Some(ctime), Some(meta.ino()))
    };
    #[cfg(not(unix))]
    let (ctime_nanos, ino) = (None, None);
    FileStamp {
        len: meta.len(),
        mtime_nanos,
        ctime_nanos,
        ino,
    }
}

/// Whether `stamp` is stable enough to trust metadata equality without re-reading file bytes.
pub(crate) fn is_cacheable(stamp: FileStamp, now_nanos: Option<i128>) -> bool {
    let Some(now) = now_nanos else {
        return false;
    };
    let Some(ctime) = stamp.ctime_nanos else {
        return false;
    };
    let Some(mtime) = stamp.mtime_nanos else {
        return false;
    };
    // Avoid trusting files modified within the last 2s or on coarse 1s filesystems.
    (ctime % 1_000_000_000 != 0 || mtime % 1_000_000_000 != 0)
        && now.saturating_sub(ctime) >= FRESH_WINDOW_NANOS
        && now.saturating_sub(mtime) >= FRESH_WINDOW_NANOS
}

pub(crate) fn get_cached(
    path: &Path,
    meta: &Metadata,
    lang: Lang,
    now_nanos: Option<i128>,
) -> Option<(usize, Vec<RawRef>)> {
    let stamp = file_stamp(meta);
    if !is_cacheable(stamp, now_nanos) {
        return None;
    }
    let guard = cache().lock().ok()?;
    let entry = guard.get(path)?;
    if entry.stamp == stamp && entry.lang == lang {
        Some((entry.syms, entry.refs.clone()))
    } else {
        None
    }
}

pub(crate) fn put_cached(
    path: &Path,
    meta: &Metadata,
    lang: Lang,
    syms: usize,
    refs: &[RawRef],
    now_nanos: Option<i128>,
) {
    let stamp = file_stamp(meta);
    if !is_cacheable(stamp, now_nanos) {
        return;
    }
    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= MAX_CACHED_FILES && !guard.contains_key(path) {
            guard.clear();
        }
        guard.insert(
            path.to_path_buf(),
            CachedParse {
                stamp,
                lang,
                syms,
                refs: refs.to_vec(),
            },
        );
    }
}

/// Streaming FNV-1a hash of a bounded file using a caller-owned buffer (zero per-file allocs).
pub(crate) fn fnv1a_file(path: &Path, max_bytes: usize, buf: &mut [u8; 4096]) -> Option<u64> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut total = 0usize;
    loop {
        let n = file.read(buf).ok()?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n);
        if total > max_bytes {
            return None;
        }
        for &byte in &buf[..n] {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    Some(hash)
}

/// Fast check whether an executable exists in the current `PATH` without spawning a shell.
pub(crate) fn tool_on_path(binary: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if std::fs::metadata(&candidate)
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
                {
                    return true;
                }
            }
            #[cfg(not(unix))]
            {
                return true;
            }
        }
    }
    false
}
