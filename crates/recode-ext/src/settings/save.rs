//! Saving settings.
//!
//! A change is read, made and saved under a lock, so that of two at the same moment none is lost. That
//! holds for two threads and for two Recodeing processes. The lock is on the folder that the file is
//! in, so nothing but the file itself is ever made there, also in a project.
//!
//! # Limits
//!
//! - An editor does not take the lock.
//! - On a file system that cannot lock a folder, such as many network ones, and outside Unix, only the
//!   threads of one process are kept apart. On Unix the dashboard says so on its standard error.
//! - Two links to one file, in two folders, do not see each other's lock.

use super::{MAX_SETTINGS_BYTES, SettingsError};
use crate::fsutil::{self, ReadError};
use crate::jsonc::{self, JsoncError};
use crate::state_file;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The keys from the top down to one setting, and its new value, or `None` to remove it.
pub type Change<'a> = (Vec<&'a str>, Option<Value>);

/// Write one setting to a settings file, or remove it with `value: None`.
///
/// `key` names object keys from the top, for example `["mcp", "servers", "files", "disabled"]`.
/// See [`change_settings`].
///
/// Blocking: reads and writes one file.
pub fn write_setting(
    file: &Path,
    key: &[&str],
    value: Option<&Value>,
) -> Result<(), SettingsError> {
    change_settings(file, |_| vec![(key.to_vec(), value.cloned())])
}

/// Change several settings of a file in one step: either all are saved, or none. `decide` gets what
/// the file holds, `null` when that is nothing, and may be asked twice.
///
/// Comments, key order and layout in the rest of the file are kept. A missing file (and its
/// directory) is created. A file that is not valid JSONC is left untouched and reported as
/// [`SettingsError::Unparsable`]. A path that is not a regular file (a directory, a named pipe,
/// a device) or a file over 1 MiB is refused with [`SettingsError::Io`] and left as it is. When
/// every key already holds its value, the file stays untouched, byte for byte.
/// The new text is written to a temporary file next to the target
/// and renamed over it, so a crash never leaves half a file. A symlinked settings file is
/// written through to the file it points at, and the file's permissions are kept.
///
/// Blocking: reads and writes one file, and waits up to five seconds for another change of it.
pub fn change_settings<'a>(
    file: &Path,
    decide: impl Fn(&Value) -> Vec<Change<'a>>,
) -> Result<(), SettingsError> {
    if edited(file, &decide)?.is_none() {
        return Ok(());
    }
    let failed = |error: io::Error| refused(file, error.to_string());
    let folder = state_file::folder_of(file);
    std::fs::create_dir_all(folder).map_err(failed)?;
    let _lock = lock(folder, state_file::LOCK_WAIT)
        .map_err(failed)?
        .ok_or_else(|| refused(file, "something else is changing it".to_string()))?;
    // What it holds may have changed until now.
    let Some(new) = edited(file, &decide)? else {
        return Ok(());
    };
    // A settings file is often a symlink into a dotfiles repository. Write through the link to
    // the real file, so the link survives.
    let target = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    state_file::replace_keeping_access(&target, new.as_bytes()).map_err(failed)
}

/// The text of `file` with the changes made, or `None` when they change nothing.
fn edited<'a>(
    file: &Path,
    decide: &impl Fn(&Value) -> Vec<Change<'a>>,
) -> Result<Option<String>, SettingsError> {
    // Read the way `load` does: only a regular file, and only up to the size `load` accepts.
    let (old, existed) = match fsutil::read_text(file, MAX_SETTINGS_BYTES) {
        Ok(read) if read.truncated => {
            let why = format!(
                "the file is {} bytes; the limit is {} MiB",
                read.bytes,
                MAX_SETTINGS_BYTES / (1024 * 1024)
            );
            return Err(refused(file, why));
        }
        Ok(read) => (read.text, true),
        Err(ReadError::Io(error)) if error.kind() == ErrorKind::NotFound => (String::new(), false),
        Err(ReadError::Io(error)) => return Err(refused(file, error.to_string())),
        Err(ReadError::NotText) => {
            return Err(refused(file, "the file is not UTF-8 text".to_string()));
        }
    };
    let unparsable = |source: JsoncError| SettingsError::Unparsable {
        path: file.to_path_buf(),
        source,
    };
    let is_blank = jsonc::is_blank(&old).map_err(unparsable)?;
    let held = if is_blank {
        Value::Null
    } else {
        jsonc::parse(&old).map_err(unparsable)?
    };
    let mut new = old.clone();
    let mut has_value = false;
    for (key, value) in decide(&held) {
        if key.is_empty() || key.iter().any(|part| part.is_empty()) {
            return Err(SettingsError::EmptyKey);
        }
        has_value |= value.is_some();
        new = match &value {
            Some(value) => jsonc::set_value(&new, &key, value),
            None => jsonc::remove_value(&new, &key),
        }
        .map_err(unparsable)?;
    }
    let is_same = new == old && (existed || !has_value);
    Ok((!is_same).then_some(new))
}

fn refused(file: &Path, message: String) -> SettingsError {
    SettingsError::Io {
        path: file.to_path_buf(),
        message,
    }
}

/// The folders in which a thread of this process changes settings.
static CHANGING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static DONE: Condvar = Condvar::new();

/// No other thread of this process changes the settings of this folder until this is dropped.
struct Turn(PathBuf);

impl Turn {
    /// `None` when the change of another thread does not end by `end`.
    fn take(folder: PathBuf, end: Instant) -> Option<Self> {
        let left = end.saturating_duration_since(Instant::now());
        let (mut changing, waited) = DONE
            .wait_timeout_while(folders(), left, |changing| changing.contains(&folder))
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            return None;
        }
        changing.insert(folder.clone());
        Some(Self(folder))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        folders().remove(&self.0);
        DONE.notify_all();
    }
}

fn folders() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    CHANGING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Nobody else changes the settings of a folder until this is dropped.
struct Lock {
    _folder: Option<File>,
    _turn: Turn,
}

/// `None` when another change does not end in time. `longest` is all of the waiting.
fn lock(folder: &Path, longest: Duration) -> io::Result<Option<Lock>> {
    let end = Instant::now() + longest;
    let Some(turn) = Turn::take(std::fs::canonicalize(folder)?, end) else {
        return Ok(None);
    };
    let held = |folder| Lock {
        _folder: folder,
        _turn: turn,
    };
    if cfg!(not(unix)) {
        return Ok(Some(held(None)));
    }
    let folder = File::open(folder)?;
    match state_file::wait_until(&folder, end) {
        Ok(is_locked) => Ok(is_locked.then(|| held(Some(folder)))),
        Err(error) => {
            tracing::warn!("settings are saved without a lock for other processes: {error}");
            Ok(Some(held(None)))
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const LONGEST: Duration = Duration::from_secs(1);

    /// A folder whose settings another process is changing, for as long as the file is kept.
    fn taken() -> (tempfile::TempDir, File) {
        let folder = tempfile::tempdir().unwrap();
        let other = File::open(folder.path()).unwrap();
        other.lock().unwrap();
        (folder, other)
    }

    #[test]
    fn changes_that_wait_for_the_same_one_do_not_wait_one_after_the_other() {
        let (folder, _other) = taken();
        let started = Instant::now();
        std::thread::scope(|threads| {
            for _ in 0..4 {
                threads.spawn(|| assert!(lock(folder.path(), LONGEST).unwrap().is_none()));
            }
        });
        assert!(started.elapsed() < LONGEST * 3, "{:?}", started.elapsed());
    }

    #[test]
    fn a_change_in_another_folder_does_not_wait() {
        let (folder, _other) = taken();
        let elsewhere = tempfile::tempdir().unwrap();
        std::thread::scope(|threads| {
            let waits = threads.spawn(|| lock(folder.path(), LONGEST * 3).unwrap().is_none());
            // Until the other thread waits, which nothing tells.
            std::thread::sleep(LONGEST / 4);
            let started = Instant::now();
            assert!(lock(elsewhere.path(), LONGEST).unwrap().is_some());
            assert!(started.elapsed() < LONGEST, "{:?}", started.elapsed());
            assert!(
                waits.join().unwrap(),
                "it did not wait for the other process"
            );
        });
    }
}
