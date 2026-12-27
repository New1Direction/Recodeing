//! The lock of a project: one program at a time changes the journal of turns, and moves files for it.
//!
//! It is the file `.turns.lock` beside `journal.json`. Whoever holds it first enters the turns that wait for the journal:
//! the ones that were cut off ([`unfinished`]) and the ones that ended while it could not be changed
//! ([`late`]). So nobody undoes or lists turns while another program is only half way through that.
//!
//! Files move only while no turn runs in the project, in this program or another one, nor in a folder
//! around it or inside it ([`nested`]): the turn would
//! take what moved for its own work. A turn that runs has a record that its process keeps locked. It
//! makes that record before it looks at the files, and then waits for this lock once. So either the one
//! who moves files sees the turn, or the turn sees the files after they moved.
//!
//! A journal that is set aside takes turns with it that nobody knows any more. The file `forgotten` says
//! up to when, and is written before the journal moves: a rewind past that moment is refused, also when
//! the rest fails.
//!
//! # Limits
//!
//! - A turn that is not saved has no record, and neither has one of 1.31.0 or earlier, or one on a file
//!   system without locks. Whoever has the saved conversations looks there too.
//! - A turn waits five seconds for files that are being moved, and then begins all the same.

use super::write::{Change, ready};
use super::{
    TurnUndoEntry, TurnUndoJournal, late, ms_of, nested, now_ms, order, project_bucket_dir,
    unfinished,
};
use crate::state_file::{StateFile, StateFileError, Store, replace};
use recode_core::Coded;
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

/// How long somebody waits for files that are being moved.
const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_RETRY: Duration = Duration::from_millis(5);
const LOCK: &str = ".turns.lock";
const FORGOTTEN: &str = "forgotten";
/// How the name of a journal begins that has not taken its place yet.
const UNFINISHED: &str = ".list-";

pub(super) fn journal_file(bucket: &Path) -> StateFile {
    StateFile::private(bucket.join("journal.json"))
}

/// What the journal holds, with the turns that wait for it.
pub(super) fn read_journal(bucket: &Path) -> Result<TurnUndoJournal, StateFileError> {
    if unfinished::is_any(bucket) || late::is_any(bucket)? {
        return Opened::with_waiting(bucket).map(|opened| opened.journal);
    }
    read(bucket, &journal_file(bucket))
}

fn read(bucket: &Path, file: &StateFile) -> Result<TurnUndoJournal, StateFileError> {
    let unknown = emptied_ms(bucket).max(forgotten_ms(bucket));
    let mut journal: TurnUndoJournal = file.read()?;
    journal.forget_until(unknown);
    Ok(journal)
}

/// Waits until nobody else changes the journal or moves files. Dropping the file lets go.
pub(super) fn lock(bucket: &Path) -> Result<File, StateFileError> {
    let file = bucket.join(LOCK).display().to_string();
    let not_saved = |source| {
        let file = file.clone();
        StateFileError::NotSaved { file, source }
    };
    let mut options = File::options();
    options.write(true).create(true).truncate(false);
    let opened = super::create_private_dir(bucket).and_then(|()| options.open(&file));
    let lock = opened.map_err(not_saved)?;
    let started = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => return Err(StateFileError::Busy { file }),
            Err(TryLockError::Error(error)) => return Err(not_saved(error)),
        }
    }
}

/// Up to when turns are lost with a journal that was set aside. 0 when none was.
fn forgotten_ms(bucket: &Path) -> u64 {
    match fs::read_to_string(bucket.join(FORGOTTEN)) {
        Ok(text) => text.trim().parse().unwrap_or_else(|_| now_ms()),
        Err(error) if error.kind() == ErrorKind::NotFound => 0,
        // Nobody can tell, so nothing is certain.
        Err(_) => now_ms(),
    }
}

/// Notes that turns up to now are lost.
fn forget(bucket: &Path) -> Result<(), StateFileError> {
    const ONLY_ITS_OWNER: u32 = 0o600;
    let file = bucket.join(FORGOTTEN);
    let saved = replace(&file, now_ms().to_string().as_bytes(), Some(ONLY_ITS_OWNER));
    saved.map_err(|source: io::Error| StateFileError::NotSaved {
        file: file.display().to_string(),
        source,
    })
}

/// When a crash left the journal without a byte. 0 when it did not.
fn emptied_ms(bucket: &Path) -> u64 {
    let file = fs::metadata(journal_file(bucket).path());
    let emptied = file.ok().filter(|file| file.len() == 0);
    emptied.map_or(0, |file| file.modified().map_or_else(|_| now_ms(), ms_of))
}

/// What an undo, a redo or a rewind wants to do.
pub(super) struct Plan<R> {
    pub changes: Vec<Change>,
    /// The turns that are taken back. When one was cut off, a refusal says so.
    pub turns: Vec<TurnUndoEntry>,
    pub result: R,
}

/// The journal, for as long as only this program may change it.
pub(super) struct Opened {
    bucket: PathBuf,
    file: StateFile,
    journal: TurnUndoJournal,
    _lock: File,
}

impl Opened {
    /// As it is saved. The turns that wait for it go on waiting.
    pub(super) fn alone(bucket: &Path) -> Result<Self, StateFileError> {
        let lock = lock(bucket)?;
        let file = journal_file(bucket);
        let journal = read(bucket, &file)?;
        order::catch_up(bucket, &journal);
        Ok(Self {
            bucket: bucket.to_path_buf(),
            file,
            journal,
            _lock: lock,
        })
    }

    /// With the turns that wait entered and saved.
    pub(super) fn with_waiting(bucket: &Path) -> Result<Self, StateFileError> {
        let mut opened = Self::alone(bucket)?;
        late::enter(bucket, &mut opened)?;
        unfinished::enter_cut_off(bucket, &mut opened)?;
        Ok(opened)
    }

    /// Like [`Opened::with_waiting`], to move files. Refused while a turn runs. `doing` says what for.
    pub(super) fn to_move_files(
        bucket: &Path,
        root: &Path,
        doing: &'static str,
    ) -> Result<Self, String> {
        let opened = Self::with_waiting(bucket).map_err(|error| error.to_string())?;
        opened.or_wait(bucket, root, doing)
    }

    pub(super) fn or_wait(
        self,
        bucket: &Path,
        root: &Path,
        doing: &'static str,
    ) -> Result<Self, String> {
        let is_free = no_turn_runs(bucket, root, doing);
        is_free.map(|()| self).map_err(|error| error.to_string())
    }

    pub(super) fn journal(&self) -> &TurnUndoJournal {
        &self.journal
    }

    /// Moves the files that `plan` asks for and saves what it makes of the journal, both or neither.
    /// `done` says what that does, for the errors: "undone".
    ///
    /// The new journal is written out before a file moves, so that a full disk is noticed in time, and
    /// takes the old one's place after. A crash in between leaves the turn on the list with its files
    /// moved already, and the next attempt finds nothing left to move and finishes it.
    pub(super) fn move_files<R>(
        mut self,
        root: &Path,
        done: &str,
        plan: impl FnOnce(&mut TurnUndoJournal) -> Result<Plan<R>, String>,
    ) -> Result<R, String> {
        let plan = plan(&mut self.journal)?;
        let refused = |error: String| unfinished::refusal(error, &plan.turns);
        let blobs = self.bucket.join("blobs");
        let mut files = ready(root, &blobs, &plan.changes, done).map_err(refused)?;
        let not_saved =
            |error: io::Error| format!("The list of turns could not be saved ({error})");
        let list = self
            .written()
            .map_err(|error| format!("{}. Nothing was {done}.", not_saved(error)))?;
        files.make().map_err(refused)?;
        if let Err(error) = list.persist(self.file.path()) {
            let error = not_saved(error.error);
            let left = files.put_back();
            return Err(match left.is_empty() {
                true => format!("{error}, so the files were put back. Nothing was {done}."),
                false => format!(
                    "{error}. The files were put back, except these, which are {done} already or were \
                     changed since: {}. Try again to go on from here.",
                    left.join(", ")
                ),
            });
        }
        Ok(plan.result)
    }

    /// The journal as it is now, in a file of its own that only has to be renamed.
    fn written(&self) -> io::Result<NamedTempFile> {
        for entry in fs::read_dir(&self.bucket)?.flatten() {
            // What was left by one that was killed right here.
            if entry.file_name().to_string_lossy().starts_with(UNFINISHED) {
                let _ = fs::remove_file(entry.path());
            }
        }
        let mut builder = tempfile::Builder::new();
        // Only its owner can read it.
        let mut list = builder.prefix(UNFINISHED).tempfile_in(&self.bucket)?;
        list.write_all(&serde_json::to_vec_pretty(&self.journal)?)?;
        list.as_file().sync_all()?;
        Ok(list)
    }

    fn save(&self, journal: TurnUndoJournal) -> Result<(), StateFileError> {
        self.file.update(|held: &mut TurnUndoJournal| {
            *held = journal;
            Ok(())
        })
    }

    /// Saves the journal with what `add` puts into it.
    pub(super) fn save_with(
        &mut self,
        add: impl FnOnce(&mut TurnUndoJournal),
    ) -> Result<(), StateFileError> {
        let mut journal = self.journal.clone();
        add(&mut journal);
        self.save(journal.clone())?;
        self.journal = journal;
        Ok(())
    }
}

/// The files that hold what is known about a project's turns.
pub fn stores(project_root: &Path, data_dir: &Path) -> [Store; 2] {
    let bucket = project_bucket_dir(&data_dir.join("undo"), project_root);
    let what = "the turns of this project that can be undone";
    let check = |file: &StateFile| file.read::<TurnUndoJournal>().map(|_| ());
    [journal_file(&bucket), late::file(&bucket)]
        .map(|file| Store::with(what, file, check, set_aside))
}

/// See [`StateFile::set_aside`]. A rewind to before now is refused from then on.
fn set_aside(file: &StateFile) -> Result<Option<PathBuf>, StateFileError> {
    let Some(bucket) = file.path().parent() else {
        return file.set_aside::<TurnUndoJournal>();
    };
    let _lock = lock(bucket)?;
    match file.read::<TurnUndoJournal>() {
        Ok(_) => return Ok(None),
        Err(StateFileError::Damaged { .. }) => forget(bucket)?,
        Err(error) => return Err(error),
    }
    file.set_aside::<TurnUndoJournal>()
}

/// Why a project's files cannot be moved now.
#[derive(Debug, thiserror::Error)]
pub enum HoldError {
    #[error("Wait for the active turn to finish before {0} changes.")]
    TurnRunning(&'static str),
    /// In a folder around the project or inside it. The files are the same.
    #[error(
        "Wait for the active turn to finish before {doing} changes: a turn is running in `{folder}`."
    )]
    TurnRunningIn { folder: String, doing: &'static str },
    #[error(transparent)]
    State(#[from] StateFileError),
}

impl Coded for HoldError {
    fn code(&self) -> &'static str {
        match self {
            Self::TurnRunning(_) | Self::TurnRunningIn { .. } => "turn_running",
            Self::State(error) => error.code(),
        }
    }

    fn retryable(&self) -> bool {
        match self {
            Self::TurnRunning(_) | Self::TurnRunningIn { .. } => true,
            Self::State(error) => error.retryable(),
        }
    }
}

/// Only for who holds the lock of `bucket`, which is the one of `root`.
fn no_turn_runs(bucket: &Path, root: &Path, doing: &'static str) -> Result<(), HoldError> {
    if unfinished::is_running(bucket) {
        return Err(HoldError::TurnRunning(doing));
    }
    match nested::running(bucket, root)? {
        Some(folder) => Err(HoldError::TurnRunningIn { folder, doing }),
        None => Ok(()),
    }
}

/// Until it is dropped, no undo, redo or rewind moves the project's files, and a turn that begins
/// waits before it looks at them.
#[derive(Debug)]
pub struct FilesHeld {
    _lock: File,
}

/// For who moves a project's files in a way of its own, or wants to know that no saved turn runs there,
/// in this program or another one. Undo, redo and rewind do this themselves and would wait for it.
/// It blocks, for up to five seconds when somebody else moves files.
pub fn hold_files(
    project_root: &Path,
    base_undo_dir: &Path,
    doing: &'static str,
) -> Result<FilesHeld, HoldError> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let lock = lock(&bucket)?;
    no_turn_runs(&bucket, project_root, doing)?;
    Ok(FilesHeld { _lock: lock })
}
