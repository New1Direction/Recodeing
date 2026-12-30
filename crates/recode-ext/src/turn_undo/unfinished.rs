//! Turns whose process was killed before they ended: a crash, a power cut, `kill -9`.
//!
//! A turn is entered in the journal when it ends, and a process that is killed never gets there. So
//! while a turn runs it has a record in the folder `running` beside the journal: a `.turn` file with
//! who it is and the calls that began, which is empty before the first call that may change files, a
//! `.seen` file with the files that were changed when the last look was taken, and a `.after` folder
//! with how they were then. Each call is followed by a look, and the next one waits for it. The
//! process keeps the `.turn` file locked while the turn runs. The system drops that lock when the
//! process is gone, however it went, and whoever opens the journal next enters the turn there. That
//! lock also says that a turn runs ([`super::opened`]).
//!
//! What a turn did is only ever read while it runs. The files are not looked at after the crash,
//! because then what somebody saved since would pass for the turn's own work. So undo still
//! refuses when one of them is not as the turn's last look saw it.
//!
//! How the turn left its files is kept too, so that an undo of it can be redone, whatever became of the
//! files meanwhile.
//!
//! While the journal is damaged nothing is written to it, so the record waits until it can be read.
//!
//! # Limits
//!
//! - What the call that was running had changed is not known. It stays, and the texts here say so.
//! - The look after a call skips files with the size and time they had before the turn. A tool that
//!   gives a file its old time back is only noticed when the turn ends.
//! - Without a record a killed turn leaves nothing: on a full disk, on a file system without
//!   locks, and in turns of 1.31.0 and earlier.
//! - The names of the calls are forced to the disk at the first call, not at every one. After a power cut
//!   the last ones can be missing. Each look is forced to the disk, and what is there is still checked
//!   before a file is written.

use super::{
    APP_DB, Earlier, Look, Missed, Moment, Opened, TurnFileDelta, TurnUndoEntry, TurnUndoGuard,
    TurnUndoJournal, blob_name, create_private_dir, now_ms, order, read_blob, watch,
};
use crate::state_file::StateFileError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{Builder, JoinHandle};

const FOLDER: &str = "running";
const TURN: &str = "turn";
const SEEN: &str = "seen";
const AFTER: &str = "after";
/// Of a tool's name. The model can ask for one that does not exist.
const LONGEST_NAME: usize = 80;

/// Of the calls whose changes are not known. More of them say nothing more.
const MOST_CALLS: usize = 100;

/// That a turn was cut off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutOff {
    /// The tool whose changes are not known, when one had begun and no look was taken since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub during: Option<String>,
    /// When there are several such calls, because looks could not be saved: all of them in order. The
    /// last one is `during`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<String>,
    /// The note of what the calls had changed is missing or damaged, so none of it is known.
    #[serde(default, skip_serializing_if = "is_false")]
    pub note_lost: bool,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

impl CutOff {
    fn new(calls: Vec<String>, note_lost: bool) -> Self {
        let during = calls.last().cloned();
        let left_out = match calls.len() {
            0 | 1 => calls.len(),
            count => count.saturating_sub(MOST_CALLS),
        };
        Self {
            during,
            calls: calls.into_iter().skip(left_out).collect(),
            note_lost,
        }
    }
}

/// What a person has to know when turns that were cut off are taken back. `None` when none was.
pub fn cut_off_text(turns: &[CutOff]) -> Option<String> {
    if turns.is_empty() {
        return None;
    }
    let stopped = "Recodeing was stopped in the middle of that turn.";
    Some(match unknown_calls(turns) {
        Some(calls) => format!(
            "{stopped} What {calls} changed was not recorded and is still there: look at your files.{}",
            note_text(turns)
        ),
        None => format!(
            "{stopped} A change right before that may not have been recorded: look at your files."
        ),
    })
}

/// The calls whose changes are not known, such as "its last call (`patch`)".
fn unknown_calls(turns: &[CutOff]) -> Option<String> {
    let calls = turns.iter().flat_map(|turn| match turn.calls.is_empty() {
        true => turn.during.as_slice(),
        false => &turn.calls,
    });
    let calls: Vec<&String> = calls.collect();
    let which = match (is_note_lost(turns), calls.len()) {
        (_, 0) => return None,
        (true, _) => "its calls",
        (false, 1) => "its last call",
        (false, _) => "its last calls",
    };
    let names: BTreeSet<String> = calls.iter().map(|name| format!("`{name}`")).collect();
    let names: Vec<String> = names.into_iter().collect();
    Some(format!("{which} ({})", names.join(", ")))
}

fn is_note_lost(turns: &[CutOff]) -> bool {
    turns.iter().any(|turn| turn.note_lost)
}

fn note_text(turns: &[CutOff]) -> &'static str {
    match is_note_lost(turns) {
        true => " Recodeing's own note of it is missing or damaged.",
        false => "",
    }
}

/// Why nothing can be put back for a turn without files, which is one that was cut off.
pub(super) fn nothing_known(entry: &TurnUndoEntry) -> String {
    let turns = entry.cut_off.as_slice();
    let calls = unknown_calls(turns).unwrap_or_else(|| "its last call (unknown)".into());
    format!(
        "Nothing was put back for {}: Recodeing was stopped in the middle of it, and what {calls} \
         changed was not recorded.{} Look at your files. It is off the list now: undo again to take \
         back the turn before it.",
        entry.id,
        note_text(turns)
    )
}

/// `error`, and that the change it is about may be the work of a call that was cut off.
pub(super) fn refusal<'a>(
    error: String,
    turns: impl IntoIterator<Item = &'a TurnUndoEntry>,
) -> String {
    let cut_off: Vec<CutOff> = turns
        .into_iter()
        .filter_map(|turn| turn.cut_off.clone())
        .collect();
    match unknown_calls(&cut_off) {
        Some(calls) => format!(
            "{error} Recodeing was stopped in the middle of that turn, and what {calls} changed was \
             not recorded, so the change may be from there."
        ),
        None => error,
    }
}

/// The first line of a `.turn` file. Each line after it is the name of a tool that was called.
#[derive(Debug, Serialize, Deserialize)]
struct Turn {
    label: String,
    message: Option<String>,
    started_ms: u64,
    /// Above the numbers of the turns before it. See [`order`].
    #[serde(default)]
    order: u64,
}

/// A `.seen` file: what differed from before the turn when a look was taken.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    /// How many calls had begun, and also ended.
    calls: usize,
    at_ms: u64,
    #[serde(default)]
    order: u64,
    files: Vec<TurnFileDelta>,
    missed: Vec<String>,
}

/// The record of a turn that runs in this process.
pub(super) struct Record {
    path: PathBuf,
    /// Locked for as long as it is open.
    file: File,
    calls: usize,
    look: Option<JoinHandle<()>>,
}

impl Record {
    pub(super) fn new(bucket: &Path, started_ms: u64) -> io::Result<Self> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let folder = bucket.join(FOLDER);
        create_private_dir(bucket)?;
        create_private_dir(&folder)?;
        let number = MADE.fetch_add(1, Ordering::Relaxed);
        let name = format!("{started_ms}-{}-{number}", std::process::id());
        let path = folder.join(name).with_extension(TURN);
        // It gets its name when it is locked: until then somebody could take the turn for dead.
        let unnamed = path.with_extension("new");
        let mut options = File::options();
        let file = options.append(true).create_new(true).open(&unnamed)?;
        let named = file.try_lock().map_err(io::Error::from);
        named
            .and_then(|()| fs::rename(&unnamed, &path))
            .inspect_err(|_| {
                let _ = fs::remove_file(&unnamed);
            })?;
        Ok(Self {
            path,
            file,
            calls: 0,
            look: None,
        })
    }

    fn call_begins(&mut self, turn: &Turn, tool: &str) {
        self.wait();
        let noted = match self.calls {
            0 => self.first_call(turn, tool),
            _ => line(&short(tool)).and_then(|line| self.file.write_all(&line)),
        };
        // A call that cannot be noted is not counted, or the ones after it would seem to have ended.
        if noted.is_ok() {
            self.calls += 1;
        }
    }

    /// Notes who the turn is as well, and forces that to the disk.
    fn first_call(&mut self, turn: &Turn, tool: &str) -> io::Result<()> {
        let lines = [line(turn)?, line(&short(tool))?].concat();
        self.file.write_all(&lines)?;
        // A disk that refuses this has the lines all the same, unless the power goes.
        let _ = self.file.sync_all();
        Ok(())
    }

    /// Wait for the look at what the last call did.
    fn wait(&mut self) {
        if let Some(look) = self.look.take() {
            // One that failed leaves its call among those whose changes are not known.
            let _ = look.join();
        }
    }

    /// The record when nothing writes to it any more.
    pub(super) fn settled(mut self) -> Self {
        self.wait();
        self
    }

    /// The turn is in the journal, or changed nothing.
    pub(super) fn remove(self) {
        remove(&self.path);
    }
}

fn line(of: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(of)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn short(tool: &str) -> String {
    let clean = tool.chars().filter(|c| !c.is_control());
    clean.take(LONGEST_NAME).collect()
}

/// The `.turn` file goes first: the others alone say nothing to anybody.
fn remove(path: &Path) {
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(path.with_extension(SEEN));
    let _ = fs::remove_dir_all(path.with_extension(AFTER));
}

impl TurnUndoGuard {
    /// `tool` is about to run and may change files. If this process is killed, the turn can be undone
    /// up to here.
    pub fn call_begins(&mut self, tool: &str) {
        self.tell_before_the_first();
        let names_a_file = std::mem::take(&mut self.names_a_file);
        self.is_in_doubt |= self.look == Look::NamedFiles && !names_a_file;
        let turn = Turn {
            label: self.label.clone(),
            message: self.message.clone(),
            started_ms: self.started_ms,
            order: self.started,
        };
        // Without a record the turn goes on, and its end is recorded all the same.
        if let Some(record) = &mut self.record {
            record.call_begins(&turn, tool);
        }
    }

    /// The call has ended. What it changed is looked up while the turn goes on.
    pub fn call_ended(&mut self) {
        self.look_after(None);
    }

    /// Like [`Self::call_ended`], with the id of the call for whoever watches the turn.
    pub fn look_after(&mut self, call: Option<&str>) {
        let Some(record) = self.record.as_mut().filter(|record| record.calls > 0) else {
            return;
        };
        let (root, before) = (self.project_root.clone(), Arc::clone(&self.before));
        let (named, how, in_doubt) = (self.named.clone(), self.look, self.is_in_doubt);
        let (bucket, path) = (self.bucket_dir.clone(), record.path.clone());
        let calls = record.calls;
        let call = call.map(str::to_owned);
        let watching = self.watching.as_mut();
        let watching = watching.map(|watching| (Arc::clone(&watching.who), watching.begins.take()));
        let look = move || {
            let blobs = bucket.join("blobs");
            let after = path.with_extension(AFTER);
            let mut now = how.at(&root, Earlier::Unwritten(&before));
            let (files, mut missed) =
                before.diff_with_targeted(&named, &mut now, &root, &blobs, &after);
            // Doubt alone is no change.
            if in_doubt || !(files.is_empty() && missed.is_empty()) {
                missed.extend(before.in_doubt(&now));
            }
            let seen = Seen {
                calls,
                at_ms: now_ms(),
                order: order::next(&bucket),
                files,
                missed,
            };
            if save_seen(&path, &seen).is_ok() {
                drop_older(&after, &seen.files);
            }
            if let Some((who, begins)) = watching {
                // It hears how the project was before it hears what changed.
                let _ = begins.map(JoinHandle::join);
                let looks = (&*root, &*before, &named, &now);
                let found = (&*seen.files, &*seen.missed);
                watch::tell(&*who, call.as_deref(), found, looks);
            }
        };
        record.look = Builder::new().name("undo-look".into()).spawn(look).ok();
    }
}

fn save_seen(record: &Path, seen: &Seen) -> io::Result<()> {
    let unfinished = record.with_extension("tmp");
    let mut file = File::create(&unfinished)?;
    file.write_all(&serde_json::to_vec(seen)?)?;
    // Without this a power cut can leave the name with nothing in it, and the look before is gone.
    file.sync_all()?;
    fs::rename(&unfinished, record.with_extension(SEEN))
}

/// Removes what earlier looks kept in `after` and the last one does not name.
fn drop_older(after: &Path, seen: &[TurnFileDelta]) {
    let named: BTreeSet<String> = seen
        .iter()
        .filter_map(|delta| delta.after_blob.as_deref().map(blob_name))
        .collect();
    for kept in fs::read_dir(after).into_iter().flatten().flatten() {
        if !named.contains(kept.file_name().to_string_lossy().as_ref()) {
            let _ = fs::remove_file(kept.path());
        }
    }
}

/// The records of turns, the oldest first.
fn records(bucket: &Path) -> Vec<PathBuf> {
    let found = fs::read_dir(bucket.join(FOLDER));
    let paths = found.into_iter().flatten().flatten();
    let mut records: Vec<PathBuf> = paths
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ending| ending == TURN))
        .collect();
    records.sort();
    records
}

/// Whether there is a record, of a turn that runs or of one that was cut off.
pub(super) fn is_any(bucket: &Path) -> bool {
    !records(bucket).is_empty()
}

/// Whether a turn runs. Only for who holds the journal: this locks the record of a turn that was cut
/// off for a moment, and somebody who enters it would take that for a turn that runs.
pub(super) fn is_running(bucket: &Path) -> bool {
    records(bucket).iter().any(|path| {
        let file = File::options().read(true).append(true).open(path);
        file.is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
    })
}

/// Enter in the journal every turn whose process is gone. A turn that runs is left alone.
pub(super) fn enter_cut_off(bucket: &Path, opened: &mut Opened) -> Result<(), StateFileError> {
    for path in records(bucket) {
        let Some(mut file) = nobodys(&path) else {
            continue;
        };
        // One that cannot be read never will be. One that cannot be entered is tried again.
        if let Some((turn, cut_off, seen)) = read_record(&mut file, &path)
            && !(seen.files.is_empty() && seen.missed.is_empty() && cut_off.during.is_none())
        {
            keep_after(bucket, &path, &seen.files);
            opened.save_with(|journal| add_to(journal, turn, cut_off, seen))?;
        }
        remove(&path);
    }
    Ok(())
}

/// Puts how the turn left its files with the other copies. Of one that is not there the undo keeps a
/// copy, unless the file was changed since.
fn keep_after(bucket: &Path, record: &Path, files: &[TurnFileDelta]) {
    let (after, blobs) = (record.with_extension(AFTER), bucket.join("blobs"));
    let _ = create_private_dir(&blobs);
    for hash in files.iter().filter_map(|delta| delta.after_blob.as_deref()) {
        if read_blob(&blobs, hash).is_err() {
            let _ = fs::rename(after.join(blob_name(hash)), blobs.join(blob_name(hash)));
        }
    }
}

/// The `.turn` file at `path`, locked, when no process that runs has it.
fn nobodys(path: &Path) -> Option<File> {
    let file = File::options().read(true).append(true).open(path).ok()?;
    file.try_lock().ok()?;
    // Somebody else may have entered and removed it before it was locked here.
    path.exists().then_some(file)
}

/// The turn, the calls whose changes are not known, and the changes that are.
fn read_record(file: &mut File, path: &Path) -> Option<(Turn, CutOff, Seen)> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    let turn = serde_json::from_str(lines.next()?).ok()?;
    // A power cut can damage the end.
    let calls: Vec<String> = lines
        .map_while(|line| serde_json::from_str(line).ok())
        .collect();
    let seen = fs::read(path.with_extension(SEEN));
    // One call can have been cut off before its look was there. A second one waits for that.
    let is_missing = matches!(&seen, Err(error) if error.kind() == io::ErrorKind::NotFound);
    let note = seen
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Seen>(&bytes).ok());
    let note_lost = note.is_none() && !(is_missing && calls.len() < 2);
    let seen = note.unwrap_or_default();
    let unknown = calls.get(seen.calls..).unwrap_or_default().to_vec();
    Some((turn, CutOff::new(unknown, note_lost), seen))
}

fn add_to(journal: &mut TurnUndoJournal, turn: Turn, cut_off: CutOff, seen: Seen) {
    // Killed after it ended, before the record was removed.
    let is_there = |entry: &TurnUndoEntry| {
        let same = entry.message == turn.message && entry.label == turn.label;
        same && !Moment::new(turn.order, turn.started_ms).is_after(Moment::of(entry))
    };
    if journal.undo_stack.iter().any(is_there) {
        return;
    }
    let (created_ms, order) = match seen.at_ms {
        0 => (turn.started_ms, turn.order),
        at_ms => (at_ms, seen.order),
    };
    let (known, unknown) = (!seen.files.is_empty(), cut_off.during.is_some());
    if !seen.missed.is_empty() {
        journal.push_missed(Missed {
            message: turn.message.clone(),
            created_ms,
            order,
            files: seen.missed,
        });
    }
    if known {
        journal.redo_stack.clear();
    }
    if known || unknown {
        let entry = TurnUndoEntry {
            id: journal.free_id(created_ms),
            created_ms,
            order,
            label: turn.label,
            touches_app_db: seen.files.iter().any(|delta| delta.path == APP_DB),
            files: seen.files,
            message: turn.message,
            turns: Vec::new(),
            cut_off: Some(cut_off),
        };
        // Another process may have ended a turn here since.
        journal.place(entry, false);
    }
}

#[cfg(test)]
mod tests;
