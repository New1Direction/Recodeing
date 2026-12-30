//! Per-turn content-addressed file & `RecodeDB` (`.recode/app-db.json`) undo/redo engine.
//!
//! Snapshots tracked and untracked project files (up to 1,500 files, `<= 512 KiB` each, `<= 16 MiB`
//! total) before each live agent turn and writes a compact delta entry under the user's Recodeing
//! data directory (`<data_dir>/undo/<project_hash>/`) whenever at least one file or
//! `.recode/app-db.json` changed — keeping `git status` 100% clean and working even in non-Git
//! `~/RecodeingApps/` folders.
//!
//! A file that a look at the project did not capture is remembered by name. It is never taken for
//! created or deleted by a turn, so undo and redo never delete it. Undo and redo write nothing at all
//! when one of the entry's files was changed since, and put back what they wrote when a write fails.
//!
//! [`start`] says what agents changed in a folder without a repository, against how the files were before.
//! [`rewind`] takes back every turn since a message at once. [`late`] keeps a turn that ends while the
//! journal cannot be changed. [`unfinished`] is for a turn whose process is killed, which has no end to
//! be recorded at. [`watch`] is for somebody who wants to know what the looks see. [`opened`] is the lock that lets one program at a time change the journal and move
//! files, and only while no turn runs.
//!
//! # Limits
//!
//! - A change to a file that was over a limit before or after the turn, or of which no copy could be
//!   saved, as on a full disk, cannot be taken back. Undo and rewind name the file.
//! - What somebody else changed while a turn ran counts as that turn's.
//! - Each file is replaced in one step, but one after the other: a crash in between leaves some
//!   restored and some not. The entry is then still there and can be undone again.
//! - A link is only known by name, and so is a file whose name is not Unicode text: one that a turn made,
//!   changed or removed is named and stays as it is. A change of a file's mode alone is not recorded.
//! - Folders are not recorded. An empty one that a turn made or removed stays so.
//! - A turn that ends while neither the journal nor the file beside it can be saved, as on a full disk,
//!   is entered later from its record, up to its last look, as if it had been cut off.
//! - After a journal was set aside or emptied by a crash, a rewind past that moment is refused, because
//!   nobody knows the turns before it. One that was moved or deleted by hand leaves no such trace.

use crate::state_file::StateFileError;
use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

mod late;
mod look;
mod nested;
mod opened;
mod order;
mod rewind;
mod spelling;
mod start;
mod unfinished;
mod watch;
mod write;
pub use look::Look;
use look::{Earlier, Named, Scan, normalize_targeted_rel};
pub use opened::{FilesHeld, HoldError, hold_files, stores};
use opened::{Opened, Plan, read_journal};
use order::Moment;
pub use rewind::{RewoundFiles, Since, files_since, missed_text, rewind_files};
pub use start::{
    Changed, ChangedFile, Now, TakeBackError, changed_file, changed_files, keep_changes, take_back,
};
use std::collections::HashSet;
pub use unfinished::{CutOff, cut_off_text};
pub use watch::{Changes, FileSeen, View, Watch};
use write::{Change, State};

const MAX_UNDO_ENTRIES: usize = 100;
const APP_DB: &str = ".recode/app-db.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFileDelta {
    pub path: String,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
    /// The file's permissions, where they are known. Used when the file has to be made again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_mode: Option<u32>,
}

impl TurnFileDelta {
    fn before(&self) -> State {
        State::new(&self.before_blob, self.before_mode)
    }

    fn after(&self) -> State {
        State::new(&self.after_blob, self.after_mode)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoEntry {
    pub id: String,
    pub created_ms: u64,
    /// Higher in a later turn, whatever the clock says. 0 in entries of version 1.31.0 and earlier.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub order: u64,
    pub label: String,
    pub files: Vec<TurnFileDelta>,
    pub touches_app_db: bool,
    /// The message that began the turn. `None` in entries of version 1.31.0 and earlier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// For a rewind: the turns it took back, oldest first. Redoing it brings them back as they were.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<TurnUndoEntry>,
    /// Set when the process was killed in the middle of the turn. `files` can then be empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_off: Option<CutOff>,
}

fn is_zero(number: &u64) -> bool {
    *number == 0
}

/// Files that a turn changed and that were not captured, so nothing can bring them back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Missed {
    message: Option<String>,
    created_ms: u64,
    /// As in [`TurnUndoEntry`].
    #[serde(default, skip_serializing_if = "is_zero")]
    order: u64,
    files: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TurnUndoJournal {
    #[serde(default)]
    undo_stack: Vec<TurnUndoEntry>,
    #[serde(default)]
    redo_stack: Vec<TurnUndoEntry>,
    #[serde(default)]
    missed: Vec<Missed>,
    /// When the newest entry was made that is no longer kept. Before that, nothing is certain.
    #[serde(default)]
    dropped_ms: u64,
    /// Since when changes count for somebody who compares with how the files were.
    #[serde(default, skip_serializing_if = "start::Start::is_empty")]
    start: start::Start,
}

impl TurnUndoJournal {
    /// A name no entry has. Two turns can end in the same millisecond.
    fn free_id(&self, ts: u64) -> String {
        let taken = |id: &String| self.undo_stack.iter().any(|entry| entry.id == *id);
        let ids = (ts..).map(|ts| format!("turn-{ts}"));
        ids.into_iter().find(|id| !taken(id)).unwrap_or_default()
    }

    fn push_undo(&mut self, entry: TurnUndoEntry) {
        self.undo_stack.push(entry);
        self.drop_oldest();
    }

    fn drop_oldest(&mut self) {
        let excess = self.undo_stack.len().saturating_sub(MAX_UNDO_ENTRIES);
        for dropped in self.undo_stack.drain(..excess) {
            self.dropped_ms = self.dropped_ms.max(dropped.created_ms);
            self.start.take_in(&dropped);
        }
    }

    fn push_redo(&mut self, entry: TurnUndoEntry) {
        self.redo_stack.push(entry);
        let excess = self.redo_stack.len().saturating_sub(MAX_UNDO_ENTRIES);
        self.redo_stack.drain(..excess);
    }

    fn push_missed(&mut self, missed: Missed) {
        self.missed.push(missed);
        let excess = self.missed.len().saturating_sub(MAX_UNDO_ENTRIES);
        self.missed.drain(..excess);
    }

    /// Nothing is known about the turns up to `ms`.
    fn forget_until(&mut self, ms: u64) {
        self.dropped_ms = self.dropped_ms.max(ms);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoOutcome {
    pub id: String,
    pub label: String,
    pub files_changed: Vec<String>,
    pub touches_app_db: bool,
    /// Set when the turn was cut off, so that not all it did may be known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_off: Option<CutOff>,
    /// Files that this turn or one after it changed and that stay as they are: there is no copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missed: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoStatus {
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_entries: Vec<TurnUndoEntry>,
    pub redo_entries: Vec<TurnUndoEntry>,
    /// Files that the newest of these turns or one after it changed, and of which there is no copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missed: Vec<String>,
}

fn now_ms() -> u64 {
    ms_of(SystemTime::now())
}

fn ms_of(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

pub fn default_undo_base_dir(data_dir: Option<&Path>) -> Option<PathBuf> {
    match data_dir {
        Some(d) => Some(d.join("undo")),
        None => Dirs::from_env().ok().map(|d| d.data.join("undo")),
    }
}

fn project_bucket_dir(base_undo_dir: &Path, project_root: &Path) -> PathBuf {
    let canonical = fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let digest = sha256_hex(canonical.to_string_lossy().as_bytes());
    base_undo_dir.join(&digest[..16])
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn blob_name(hash: &str) -> String {
    format!("{hash}.blob")
}

fn write_blob(blobs_dir: &Path, hash: &str, bytes: &[u8]) -> Result<(), String> {
    let dest = blobs_dir.join(blob_name(hash));
    // One of another length is what a power cut left.
    let length = |meta: fs::Metadata| usize::try_from(meta.len()).ok();
    if fs::metadata(&dest).ok().and_then(length) == Some(bytes.len()) {
        return Ok(());
    }
    create_private_dir(blobs_dir).map_err(|e| format!("cannot create blobs dir: {e}"))?;
    // Two turns that end at once can write the same content, each through a file of its own.
    let written = tempfile::NamedTempFile::new_in(blobs_dir).and_then(|mut new| {
        new.write_all(bytes)?;
        new.persist(&dest).map_err(|error| error.error)
    });
    written
        .map(|_| ())
        .map_err(|e| format!("cannot write undo blob: {e}"))
}

fn read_blob(blobs_dir: &Path, hash: &str) -> Result<Vec<u8>, String> {
    if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid blob digest".into());
    }
    let bytes = fs::read(blobs_dir.join(blob_name(hash)))
        .map_err(|e| format!("missing undo snapshot blob `{hash}`: {e}"))?;
    // A power cut can leave a file that has its name and not its content.
    if sha256_hex(&bytes) != hash {
        return Err(format!("undo snapshot blob `{hash}` is damaged"));
    }
    Ok(bytes)
}

fn safe_project_target(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if p.is_absolute() || rel.trim().is_empty() {
        return Err(format!("invalid undo path `{rel}`"));
    }
    let mut out = root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                if seg == ".git" {
                    return Err("refusing `.git` path in undo".into());
                }
                out.push(seg);
                // No captured file was behind a link, so a link here was put there since. Following
                // it would write outside the project.
                if fs::symlink_metadata(&out).is_ok_and(|meta| meta.file_type().is_symlink()) {
                    return Err(format!("refusing to write through a symlink for `{rel}`"));
                }
            }
            Component::CurDir => {}
            _ => return Err(format!("parent traversal refused in `{rel}`")),
        }
    }
    Ok(out)
}

/// What it takes to bring the files of `entry` to how they were before the turn, or after it.
fn plan(entry: &TurnUndoEntry, use_before: bool) -> Plan<TurnUndoOutcome> {
    let change = |delta: &TurnFileDelta| {
        let (before, after) = (delta.before(), delta.after());
        let (target, expected) = if use_before {
            (before, after)
        } else {
            (after, before)
        };
        Change {
            path: delta.path.clone(),
            target,
            expected,
        }
    };
    Plan {
        changes: entry.files.iter().map(change).collect(),
        turns: Vec::new(),
        result: TurnUndoOutcome {
            id: entry.id.clone(),
            label: entry.label.clone(),
            files_changed: entry.files.iter().map(|file| file.path.clone()).collect(),
            touches_app_db: entry.touches_app_db,
            cut_off: entry.cut_off.clone(),
            missed: Vec::new(),
        },
    }
}

/// RAII turn guard that records a new undo checkpoint when dropped if any workspace file or
/// `.recode/app-db.json` changed during the turn.
pub struct TurnUndoGuard {
    project_root: PathBuf,
    bucket_dir: PathBuf,
    label: String,
    message: Option<String>,
    started_ms: u64,
    /// The number of its start, for [`order`].
    started: u64,
    look: Look,
    before: Arc<Scan>,
    /// Files outside the initial 1,500-file / 16 MiB snapshot captured right before a tool edits them.
    named: Named,
    /// Whether the call that begins next named a file.
    names_a_file: bool,
    /// Nobody looks at the project after a call that named no file, and there was one.
    is_in_doubt: bool,
    /// What is on disk about the turn while it runs. `None` when that cannot be written.
    record: Option<unfinished::Record>,
    watching: Option<watch::Watching>,
}

impl TurnUndoGuard {
    pub fn capture(project_root: &Path, base_undo_dir: &Path, label: &str) -> Self {
        Self::capture_by(project_root, base_undo_dir, label, Look::Project)
    }

    /// Like [`TurnUndoGuard::capture`], with a choice of how much is looked at.
    pub fn capture_by(project_root: &Path, base_undo_dir: &Path, label: &str, look: Look) -> Self {
        let clipped_label: String = label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(80)
            .collect();
        let bucket_dir = project_bucket_dir(base_undo_dir, project_root);
        let started_ms = now_ms();
        let _ = nested::note(&bucket_dir, project_root);
        // From here on nobody moves files. An undo that does so already is waited for, and a turn that
        // was cut off is entered before this one.
        let record = unfinished::Record::new(&bucket_dir, started_ms).ok();
        let _ = Opened::with_waiting(&bucket_dir);
        Self {
            project_root: project_root.to_path_buf(),
            bucket_dir: bucket_dir.clone(),
            label: if clipped_label.is_empty() {
                "Agent turn".to_owned()
            } else {
                clipped_label
            },
            message: None,
            started_ms,
            started: order::next(&bucket_dir),
            look,
            before: Arc::new(look.at(project_root, Earlier::None)),
            named: Named::default(),
            names_a_file: false,
            is_in_doubt: false,
            record,
            watching: None,
        }
    }

    /// How `files` are now, for somebody who writes them after making sure that no turn is at work: this is not noted as
    /// one. Nothing is entered when the program ends before the guard is dropped.
    pub fn of_files(
        project_root: &Path,
        base_undo_dir: &Path,
        label: &str,
        files: &[PathBuf],
    ) -> Self {
        let mut guard = Self::capture_by(project_root, base_undo_dir, label, Look::NamedFiles);
        if let Some(record) = guard.record.take() {
            record.settled().remove();
        }
        for file in files {
            guard.capture_before_edit(&file.to_string_lossy());
        }
        guard
    }

    /// Captures `path`'s pre-edit state on demand when it was not already covered by the initial
    /// workspace snapshot (for example in projects with more than 1,500 files). Only the first
    /// call for a given path during the turn records it, preserving the true pre-turn state.
    pub fn capture_before_edit(&mut self, path: &str) {
        if let Some(rel) = normalize_targeted_rel(&self.project_root, path) {
            self.names_a_file = true;
            self.named.add(&self.project_root, rel, &self.before);
        }
    }

    pub fn capture_for_project(project_root: &Path, label: &str) -> Option<Self> {
        let base = default_undo_base_dir(None)?;
        Some(Self::capture(project_root, &base, label))
    }

    /// Remember the message that began the turn, so that a rewind to it finds the turn.
    #[must_use]
    pub fn for_message(mut self, message: &str) -> Self {
        self.message = Some(message.to_owned());
        self
    }

    fn finalize(&mut self) {
        let record = self.record.take().map(unfinished::Record::settled);
        if let Some(watching) = &mut self.watching {
            watching.settled();
        }
        // A record that stays is entered in the journal by the next one who looks there.
        if self.enter().is_ok()
            && let Some(record) = record
        {
            record.remove();
        }
    }

    /// Enter in the journal what the turn changed.
    fn enter(&self) -> Result<(), String> {
        let earlier = Earlier::Compared(&self.before);
        let mut after = self.look.at(&self.project_root, earlier);
        let blobs_dir = self.bucket_dir.join("blobs");
        let (deltas, mut missed) = self.before.diff_with_targeted(
            &self.named,
            &mut after,
            &self.project_root,
            &blobs_dir,
            &blobs_dir,
        );
        if let Some(watching) = &self.watching {
            let looks = (&*self.project_root, &*self.before, &self.named, &after);
            watch::tell(&*watching.who, None, (&deltas, &missed), looks);
        }
        if deltas.is_empty() && missed.is_empty() && !self.is_in_doubt {
            return Ok(());
        }
        // Doubt alone is no change: a folder that is closed would then fill the list with every turn.
        missed.extend(self.before.in_doubt(&after));

        let mut ended = TurnUndoJournal::default();
        self.add_to(&mut ended, deltas, missed);
        // The turn is over and nothing here can fail it. A journal that is damaged stays as it is, and
        // says so when somebody asks for undo.
        late::enter_now(&self.bucket_dir, ended).map_err(|error| error.to_string())
    }

    fn add_to(
        &self,
        journal: &mut TurnUndoJournal,
        deltas: Vec<TurnFileDelta>,
        missed: Vec<String>,
    ) {
        let ts = now_ms();
        if !missed.is_empty() {
            journal.push_missed(Missed {
                message: self.message.clone(),
                created_ms: ts,
                order: 0,
                files: missed,
            });
        }
        if !deltas.is_empty() {
            journal.push_undo(TurnUndoEntry {
                id: journal.free_id(ts),
                created_ms: ts,
                order: 0,
                label: self.label.clone(),
                touches_app_db: deltas.iter().any(|delta| delta.path == APP_DB),
                files: deltas,
                message: self.message.clone(),
                turns: Vec::new(),
                cut_off: None,
            });
            journal.redo_stack.clear();
        }
    }
}

impl Drop for TurnUndoGuard {
    fn drop(&mut self) {
        self.finalize();
    }
}

/// The turns that can be undone and redone. A journal that cannot be read is an error, not an empty
/// list.
pub fn status(
    project_root: &Path,
    data_dir: Option<&Path>,
) -> Result<TurnUndoStatus, StateFileError> {
    let Some(base) = default_undo_base_dir(data_dir) else {
        return Ok(TurnUndoStatus {
            can_undo: false,
            can_redo: false,
            undo_entries: Vec::new(),
            redo_entries: Vec::new(),
            missed: Vec::new(),
        });
    };
    status_with_base(project_root, &base)
}

pub fn status_with_base(
    project_root: &Path,
    base_undo_dir: &Path,
) -> Result<TurnUndoStatus, StateFileError> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let journal = read_journal(&bucket)?;
    Ok(TurnUndoStatus {
        can_undo: !journal.undo_stack.is_empty(),
        can_redo: !journal.redo_stack.is_empty(),
        missed: journal.missed_lately(),
        undo_entries: journal.undo_stack,
        redo_entries: journal.redo_stack,
    })
}

/// Takes back the newest turn, or the turn `specific_id`. The files in `others` stay as they are: somebody else changed
/// them while the turn ran, or after it.
pub fn undo_latest(
    project_root: &Path,
    data_dir: Option<&Path>,
    specific_id: Option<&str>,
    others: &HashSet<String>,
) -> Result<TurnUndoOutcome, String> {
    let base = default_undo_base_dir(data_dir)
        .ok_or_else(|| "cannot resolve Recodeing data dir".to_owned())?;
    undo(project_root, &base, specific_id, others)
}

pub fn undo_with_base(
    project_root: &Path,
    base_undo_dir: &Path,
    specific_id: Option<&str>,
) -> Result<TurnUndoOutcome, String> {
    undo(project_root, base_undo_dir, specific_id, &HashSet::new())
}

fn undo(
    project_root: &Path,
    base_undo_dir: &Path,
    specific_id: Option<&str>,
    others: &HashSet<String>,
) -> Result<TurnUndoOutcome, String> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let opened = Opened::to_move_files(&bucket, project_root, "undoing")?;
    // The outer result says whether the journal was changed, the inner one whether files were.
    opened.move_files(project_root, "undone", |journal| {
        let mut entry = match specific_id.filter(|s| !s.trim().is_empty()) {
            Some(wanted) => {
                let pos = journal
                    .undo_stack
                    .iter()
                    .rposition(|e| e.id == wanted)
                    .ok_or_else(|| format!("no undo checkpoint `{wanted}` found"))?;
                journal.undo_stack.remove(pos)
            }
            None => match journal.undo_stack.pop() {
                Some(newest) => newest,
                None => return Err(rewind::nothing_to_undo(&journal.missed_lately())),
            },
        };
        if entry.files.is_empty() {
            // It leaves the list, so that it is not in the way of the turn before it.
            return Ok(Plan {
                changes: Vec::new(),
                turns: Vec::new(),
                result: Err(unfinished::nothing_known(&entry)),
            });
        }
        entry.files.retain(|file| !others.contains(&file.path));
        entry.touches_app_db = entry.files.iter().any(|file| file.path == APP_DB);
        let Plan {
            changes,
            mut result,
            ..
        } = plan(&entry, true);
        result.missed = journal.missed_from(Moment::of(&entry));
        result.missed.retain(|file| !others.contains(file));
        journal.push_redo(entry.clone());
        Ok(Plan {
            changes,
            turns: vec![entry],
            result: Ok(result),
        })
    })?
}

pub fn redo_latest(
    project_root: &Path,
    data_dir: Option<&Path>,
    specific_id: Option<&str>,
) -> Result<TurnUndoOutcome, String> {
    let base = default_undo_base_dir(data_dir)
        .ok_or_else(|| "cannot resolve Recodeing data dir".to_owned())?;
    redo(project_root, &base, specific_id)
}

pub fn redo_with_base(
    project_root: &Path,
    base_undo_dir: &Path,
) -> Result<TurnUndoOutcome, String> {
    redo(project_root, base_undo_dir, None)
}

fn redo(
    project_root: &Path,
    base_undo_dir: &Path,
    specific_id: Option<&str>,
) -> Result<TurnUndoOutcome, String> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let opened = Opened::to_move_files(&bucket, project_root, "redoing")?;
    opened.move_files(project_root, "redone", |journal| {
        let undone = &mut journal.redo_stack;
        let entry = match specific_id {
            Some(wanted) => {
                let at = undone.iter().rposition(|entry| entry.id == wanted);
                at.map(|at| undone.remove(at)).ok_or(
                    "This turn cannot be redone any more. A turn that ran after the undo ended that.",
                )
            }
            None => undone.pop().ok_or("Nothing to redo in this project."),
        }?;
        let plan = plan(&entry, false);
        if entry.turns.is_empty() {
            journal.push_undo(entry);
        } else {
            entry
                .turns
                .into_iter()
                .for_each(|turn| journal.push_undo(turn));
        }
        Ok(plan)
    })
}

#[cfg(test)]
mod journal_tests;
#[cfg(test)]
mod tests;
