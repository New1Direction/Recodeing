//! The JSON files Recodeing keeps its own state in: one way to read them and one way to change them.
//!
//! - A file that is not there is empty, and so is one of 0 bytes: a crash leaves such a file, and
//!   nothing in it can be lost. Any other file that cannot be read or understood is an error, and
//!   nothing is written over it, so what it holds can still be rescued.
//! - The way out of a damaged file is [`StateFile::set_aside`], which renames it when the person asks.
//! - A change is read, made and saved under a lock, so two at once cannot lose one of them. That
//!   holds for two threads and for two Recodeing processes.
//! - A save replaces the whole file in one step. A reader sees the old one or the new one.
//! - A file in the person's own folders keeps its access bits, and a new one gets those the umask
//!   gives. A read-only one is not changed.
//! - Nothing but the file itself is made in a project: the lock is in Recodeing's data folder, in
//!   `locks`, named by a hash of the file's real path. So a link that came with a cloned project cannot
//!   make a file appear somewhere else.
//!
//! # Limits
//!
//! - Every change reads and writes the whole file, and blocks the calling thread.
//! - Only code that uses [`StateFile::update`] or [`StateFile::hold`] takes the lock. An editor does not.
//! - The lock needs a file system with working `flock`-style locks. Without one, changes fail.
//! - A symbolic link in the file's place is read through, but a save replaces the link itself. When
//!   the folder it is in is a link, the file is read and saved where that points, also outside the
//!   project: people share such a folder between checkouts, and a save only makes the file or changes one
//!   that it understands. One that it does not understand may be another program's, so
//!   [`StateFile::set_aside`] refuses there.
//! - The lock is an empty file that is left there. Outside a project it is `.NAME.lock` beside the
//!   file. Without a data folder a project's files can be read but not changed.
//! - Two Recodeings with different data folders do not see each other's locks on a project's files.
//! - The owner, group and extra attributes of a saved file are those of a new file.

use recode_core::Coded;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod store;
pub use store::Store;

/// How long a change waits for another one to finish. One takes milliseconds.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_RETRY: Duration = Duration::from_millis(5);

const PRIVATE_FILE: u32 = 0o600;
const PRIVATE_FOLDER: u32 = 0o700;
/// In Recodeing's data folder.
const LOCKS: &str = "locks";

/// Why a state file was not read or not changed. The text says where the file is and never quotes what
/// is in it.
#[derive(Debug, thiserror::Error)]
pub enum StateFileError {
    #[error("`{file}` could not be read ({source}). It was left as it is.")]
    Unreadable { file: String, source: io::Error },
    #[error(
        "`{file}` is damaged at line {line}, column {column}. It was left as it is, and nothing was \
         changed. Repair it by hand. In a build that has it, the dashboard can set it aside and start afresh."
    )]
    Damaged {
        file: String,
        line: usize,
        column: usize,
    },
    #[error("`{file}` is being changed by something else, and it did not finish in time.")]
    Busy { file: String },
    #[error(
        "`{file}` was not set aside: a link leads to it, and it is in `{folder}`, which is not in the \
         project. It may belong to something else. Repair or rename it there yourself."
    )]
    Elsewhere { file: String, folder: String },
    #[error("`{file}` could not be saved ({source}). It was left as it was.")]
    NotSaved { file: String, source: io::Error },
}

impl Coded for StateFileError {
    fn code(&self) -> &'static str {
        match self {
            Self::Unreadable { .. } => "state_file_unreadable",
            Self::Damaged { .. } => "state_file_damaged",
            Self::Busy { .. } => "state_file_busy",
            Self::Elsewhere { .. } => "state_file_elsewhere",
            Self::NotSaved { .. } => "state_file_not_saved",
        }
    }

    fn retryable(&self) -> bool {
        matches!(self, Self::Busy { .. })
    }
}

/// A state file that nobody else changes for now.
#[derive(Debug)]
#[must_use = "the file is free again when this is dropped"]
pub struct Held {
    _lock: File,
}

/// One JSON state file.
#[derive(Clone, Debug)]
pub struct StateFile {
    path: PathBuf,
    /// Only its owner may read the file and its folder.
    is_private: bool,
    lock: Lock,
}

#[derive(Clone, Debug)]
enum Lock {
    Beside,
    /// The file is in this project, and the lock in this data folder of Recodeing's, when there is one.
    InData {
        project: PathBuf,
        data: Option<PathBuf>,
    },
}

impl StateFile {
    /// A file in Recodeing's own folders, which only its owner may read.
    pub fn private(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            is_private: true,
            lock: Lock::Beside,
        }
    }

    /// A file in a folder of the person's, such as `Documents`. They decide who else may read it.
    pub fn shared(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            is_private: false,
            lock: Lock::Beside,
        }
    }

    /// The file `name` in the person's `project`, which can come from somebody else. They decide who
    /// else may read it. `data` is Recodeing's data folder, where the lock is kept.
    pub fn in_project(project: &Path, name: impl AsRef<Path>, data: Option<PathBuf>) -> Self {
        let path = project.join(name);
        let project = project.to_path_buf();
        Self {
            path,
            is_private: false,
            lock: Lock::InData { project, data },
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the file holds, or the empty value when there is no file or it has 0 bytes.
    pub fn read<T: DeserializeOwned + Default>(&self) -> Result<T, StateFileError> {
        let bytes = match read_file(&self.path) {
            Ok(bytes) if bytes.is_empty() => return Ok(T::default()),
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(source) => {
                let file = self.shown();
                return Err(StateFileError::Unreadable { file, source });
            }
        };
        // The parser's own message can quote the file, which may hold a secret.
        serde_json::from_slice(&bytes).map_err(|error| StateFileError::Damaged {
            file: self.shown(),
            line: error.line(),
            column: error.column(),
        })
    }

    /// Reads the file, lets `change` edit what it holds, and saves that. When `change` refuses, or
    /// the file cannot be read, nothing is saved. `change` must not update the same file again.
    pub fn update<T, R, E>(&self, change: impl FnOnce(&mut T) -> Result<R, E>) -> Result<R, E>
    where
        T: DeserializeOwned + Serialize + Default,
        E: From<StateFileError>,
    {
        let _lock = self.lock()?;
        let mut held: T = self.read()?;
        let result = change(&mut held)?;
        self.save(&held)?;
        Ok(result)
    }

    /// Renames a damaged file to a dated name beside itself, so that it counts as empty from now on.
    /// Returns the new name, or `None` when the file is not damaged and stays. Only for when the
    /// person asks: from then on Recodeing does without what the file holds.
    pub fn set_aside<T: DeserializeOwned + Default>(
        &self,
    ) -> Result<Option<PathBuf>, StateFileError> {
        let _lock = self.lock()?;
        match self.read::<T>() {
            Ok(_) => Ok(None),
            Err(StateFileError::Damaged { .. }) => {
                self.refuse_elsewhere()?;
                let moved = self.rename_aside().map(Some);
                moved.map_err(|error| self.not_saved(error))
            }
            Err(error) => Err(error),
        }
    }

    /// A project that somebody else made can lead to any folder, and what is there is not Recodeing's.
    fn refuse_elsewhere(&self) -> Result<(), StateFileError> {
        let Lock::InData { project, .. } = &self.lock else {
            return Ok(());
        };
        let real = |folder| fs::canonicalize(folder).map_err(|error| self.not_saved(error));
        let folder = real(folder_of(&self.path))?;
        if folder.starts_with(real(project)?) {
            return Ok(());
        }
        Err(StateFileError::Elsewhere {
            file: self.shown(),
            folder: folder.display().to_string(),
        })
    }

    fn rename_aside(&self) -> io::Result<PathBuf> {
        let name = format!("{}.damaged-{}", self.name(), dated(SystemTime::now()));
        let names = (1..).map(|number| match number {
            1 => self.path.with_file_name(&name),
            _ => self.path.with_file_name(format!("{name}-{number}")),
        });
        for free in names {
            // A rename would replace a file of that name.
            match fs::symlink_metadata(&free) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::rename(&self.path, &free)?;
                    return Ok(free);
                }
                found => found.map(|_| ())?,
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or(self.path.as_os_str());
        name.to_string_lossy().into_owned()
    }

    fn shown(&self) -> String {
        self.path.display().to_string()
    }

    fn not_saved(&self, source: io::Error) -> StateFileError {
        let file = self.shown();
        StateFileError::NotSaved { file, source }
    }

    /// Dropping the file lets go of the lock.
    fn lock(&self) -> Result<File, StateFileError> {
        let lock = self.lock_path().and_then(|path| open_lock(&path));
        let lock = lock.map_err(|error| self.not_saved(error))?;
        match wait_until(&lock, Instant::now() + LOCK_WAIT) {
            Ok(true) => Ok(lock),
            Ok(false) => Err(StateFileError::Busy { file: self.shown() }),
            Err(error) => Err(self.not_saved(error)),
        }
    }

    /// Keeps every other change of the file out until the answer is dropped. For a file with checks of
    /// its own, which is read and saved in between. [`StateFile::update`] must not be called then.
    pub fn hold(&self) -> Result<Held, StateFileError> {
        self.lock().map(|lock| Held { _lock: lock })
    }

    /// Where the lock is. Its folder and the one of the file are there then.
    fn lock_path(&self) -> io::Result<PathBuf> {
        let folder = folder_of(&self.path);
        let data = match &self.lock {
            Lock::Beside => None,
            Lock::InData {
                data: Some(data), ..
            } => Some(data),
            Lock::InData { data: None, .. } => {
                let why = "Recodeing has no data folder to keep the lock in";
                return Err(io::Error::other(why));
            }
        };
        fs::create_dir_all(folder)?;
        if self.is_private {
            set_mode(folder, PRIVATE_FOLDER)?;
        }
        let Some(data) = data else {
            return Ok(self.path.with_file_name(format!(".{}.lock", self.name())));
        };
        let real = fs::canonicalize(folder)?.join(self.name());
        let digest = Sha256::digest(real.as_os_str().as_encoded_bytes());
        let locks = data.join(LOCKS);
        fs::create_dir_all(&locks)?;
        set_mode(&locks, PRIVATE_FOLDER)?;
        Ok(locks.join(format!("{}.lock", hex::encode(digest))))
    }

    fn save<T: Serialize>(&self, held: &T) -> Result<(), StateFileError> {
        serde_json::to_vec_pretty(held)
            .map_err(io::Error::from)
            .and_then(|bytes| {
                if self.is_private {
                    replace(&self.path, &bytes, Some(PRIVATE_FILE))
                } else {
                    replace_shared(&self.path, &bytes)
                }
            })
            .map_err(|error| self.not_saved(error))
    }
}

/// Locks `lock`, and waits when another change has it. `false` when that one does not end by `end`.
pub(crate) fn wait_until(lock: &File, end: Instant) -> io::Result<bool> {
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if Instant::now() < end => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    // A project can hold a link to something without an end, such as `/dev/zero`.
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    fs::read(path)
}

/// Puts `bytes` at `path` in one step, through a new file with an unpredictable name next to it, so
/// a file or a link that is already there is never opened. `mode` is the new file's Unix permission
/// bits; without it only the owner may read the file.
pub fn replace(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    let temp = new_file().tempfile_in(folder_of(path))?;
    if let Some(mode) = mode {
        set_mode(temp.path(), mode)?;
    }
    put(temp, bytes, path)
}

/// Like [`replace_keeping_access`], but a read-only file is not changed.
fn replace_shared(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::metadata(path).is_ok_and(|file| file.permissions().readonly()) {
        let kind = io::ErrorKind::PermissionDenied;
        return Err(io::Error::new(kind, "it is read-only"));
    }
    replace_keeping_access(path, bytes)
}

/// Like [`replace`], but the file keeps its access bits. A new file gets those the umask allows.
pub(crate) fn replace_keeping_access(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = match fs::metadata(path) {
        Ok(file) => {
            let temp = new_file().tempfile_in(folder_of(path))?;
            fs::set_permissions(temp.path(), file.permissions())?;
            temp
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut new = new_file();
            follow_umask(&mut new);
            new.tempfile_in(folder_of(path))?
        }
        Err(error) => return Err(error),
    };
    put(temp, bytes, path)
}

fn new_file() -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".recode-");
    builder
}

fn put(mut temp: tempfile::NamedTempFile, bytes: &[u8], path: &Path) -> io::Result<()> {
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// The UTC date and time as `2026-12-26-142233`.
fn dated(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, second) = (seconds / 86_400, seconds % 86_400);
    // Counted from 1 March of the year 0, so that a leap day is the last day of its year.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next_year) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    let year = era * 400 + year + next_year;
    let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
    format!("{year:04}-{month:02}-{day:02}-{hour:02}{minute:02}{second:02}")
}

pub(crate) fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn open_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(PRIVATE_FILE);
    }
    options.open(path)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// The new file gets the access bits that the umask allows, instead of being for its owner alone.
#[cfg(unix)]
fn follow_umask(builder: &mut tempfile::Builder<'_, '_>) {
    use std::os::unix::fs::PermissionsExt;
    builder.permissions(fs::Permissions::from_mode(0o666));
}

#[cfg(not(unix))]
fn follow_umask(_builder: &mut tempfile::Builder<'_, '_>) {}

#[cfg(test)]
mod tests;
