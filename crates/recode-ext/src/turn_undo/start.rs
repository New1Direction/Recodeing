//! What agents changed in a folder, against how the files were before: for a folder without a repository that could
//! tell. Nothing is looked through for it. The turns on the list say which files there are, and hold a copy of each from
//! before the turn; the first one counts. A turn that falls off the list leaves its copies in [`Start`].
//!
//! A person who is content with the files says so ([`keep_changes`]), and what they are then is the new start. One file
//! can be taken back, whole or in part ([`take_back`]). That is entered as a turn of its own, so undo brings it back.
//!
//! # Limits
//!
//! - It knows what the list of turns knows. A file that a turn changed without a copy is named, and nothing more is
//!   known of it. What nobody recorded, such as a change after the turn by a program that went on, is not here.
//! - Of turns that fell off the list, at most [`MAX_FILES`] files are kept. A file beyond that starts with the oldest
//!   turn still on the list, and [`Changed::is_cut`] says so.
//! - A change by somebody else to one of these files counts as well: the file is compared as it is now.
//! - Of a file over [`MAX_FILE_BYTES`] now, only that it changed is said.

use super::look::Stat;
use super::write::{Change, State};
use super::{
    APP_DB, Moment, Opened, Plan, StateFileError, TurnFileDelta, TurnUndoEntry, TurnUndoJournal,
    now_ms, order, project_bucket_dir, read_blob, read_journal, safe_project_target, sha256_hex,
    write_blob,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

const MAX_FILES: usize = 1_000;
/// Of one file as it is now.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// The moment from which changes count, and what is known of turns after it that fell off the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Start {
    /// When the person kept all changes last. 0 and 0 when that never was.
    #[serde(default)]
    order: u64,
    #[serde(default)]
    ms: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, First>,
    /// A file that fell off the list is not among `files`, because there were too many.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cut: bool,
}

/// A file before the first turn that changed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct First {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
}

impl Start {
    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn counts(&self, moment: Moment) -> bool {
        moment.is_after(Moment::new(self.order, self.ms))
    }

    /// `turn` falls off the list. Turns do so in their order.
    pub(super) fn take_in(&mut self, turn: &TurnUndoEntry) {
        if !self.counts(Moment::of(turn)) {
            return;
        }
        for file in turn.files.iter().filter(|file| file.path != APP_DB) {
            if self.files.len() >= MAX_FILES && !self.files.contains_key(&file.path) {
                self.cut = true;
                continue;
            }
            let first = || First {
                blob: file.before_blob.clone(),
                mode: file.before_mode,
            };
            self.files.entry(file.path.clone()).or_insert_with(first);
        }
    }
}

impl TurnUndoJournal {
    /// How each file was at the start, by path.
    fn firsts(&self) -> BTreeMap<String, First> {
        let mut start = Start {
            // All that is still on the list counts.
            files: BTreeMap::new(),
            ..self.start.clone()
        };
        let mut firsts = self.start.files.clone();
        for turn in &self.undo_stack {
            start.files.clear();
            start.take_in(turn);
            for (path, first) in std::mem::take(&mut start.files) {
                firsts.entry(path).or_insert(first);
            }
        }
        firsts
    }

    fn without_a_copy(&self) -> Vec<String> {
        let counts = |missed: &&super::Missed| {
            self.start
                .counts(Moment::new(missed.order, missed.created_ms))
        };
        super::rewind::names(self.missed.iter().filter(counts))
    }
}

/// What a file is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Now {
    Gone,
    File(Vec<u8>),
    /// Over [`MAX_FILE_BYTES`]. Its size.
    TooLarge(u64),
    /// Something else has its name, or it cannot be read.
    Unreadable,
}

/// A file that is not as it was at the start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// `None` when there was no such file.
    pub before: Option<Vec<u8>>,
    pub now: Now,
}

impl ChangedFile {
    /// How many bytes of it were read.
    fn size(&self) -> usize {
        let now = match &self.now {
            Now::File(bytes) => bytes.len(),
            Now::Gone | Now::TooLarge(_) | Now::Unreadable => 0,
        };
        now + self.before.as_ref().map_or(0, Vec::len)
    }
}

/// The files that agents changed since the start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub files: Vec<ChangedFile>,
    /// How many more there are than `files` holds.
    pub more: usize,
    /// Files that a turn changed and of which there is no copy from before. A name that ends with `/` is a folder that
    /// nobody looked through after the turn.
    pub without_a_copy: Vec<String>,
    /// Some files may have been changed before the turn that they are compared with.
    pub is_cut: bool,
}

/// The files that are read out for one list have at most so many bytes together, before and now.
const MAX_READ_OUT: usize = 64 * 1024 * 1024;

/// What became of a file since the start.
enum Compared {
    Same,
    Changed(ChangedFile),
    /// The copy is gone or damaged, so nobody can tell what changed.
    NoCopy(String),
}

fn compared(project_root: &Path, blobs: &Path, path: String, first: &First) -> Compared {
    let now = now(project_root, &path);
    let hash = match &now {
        Now::Gone => Some(None),
        Now::File(bytes) => Some(Some(sha256_hex(bytes))),
        Now::TooLarge(_) | Now::Unreadable => None,
    };
    if hash.is_some_and(|hash| hash == first.blob) {
        return Compared::Same;
    }
    let before = first.blob.as_deref().map(|hash| read_blob(blobs, hash));
    match before.transpose() {
        Err(_) => Compared::NoCopy(path),
        Ok(before) => Compared::Changed(ChangedFile { path, before, now }),
    }
}

/// The file `path`, when it is not as it was at the start.
pub fn changed_file(
    project_root: &Path,
    base_undo_dir: &Path,
    path: &str,
) -> Result<Option<ChangedFile>, StateFileError> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let Some(first) = read_journal(&bucket)?.firsts().remove(path) else {
        return Ok(None);
    };
    let blobs = bucket.join("blobs");
    match compared(project_root, &blobs, path.to_owned(), &first) {
        Compared::Changed(file) => Ok(Some(file)),
        Compared::Same | Compared::NoCopy(_) => Ok(None),
    }
}

/// Compares the files with how they were at the start. `most` is how many of them to read out.
pub fn changed_files(
    project_root: &Path,
    base_undo_dir: &Path,
    most: usize,
) -> Result<Changed, StateFileError> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let journal = read_journal(&bucket)?;
    let blobs = bucket.join("blobs");
    let mut changed = Changed {
        without_a_copy: journal.without_a_copy(),
        is_cut: journal.start.cut,
        ..Changed::default()
    };
    let mut left = MAX_READ_OUT;
    for (path, first) in journal.firsts() {
        let file = match compared(project_root, &blobs, path, &first) {
            Compared::Same => continue,
            Compared::NoCopy(path) => {
                changed.without_a_copy.push(path);
                continue;
            }
            Compared::Changed(file) => file,
        };
        match left.checked_sub(file.size()) {
            Some(after) if changed.files.len() < most => {
                left = after;
                changed.files.push(file);
            }
            _ => changed.more += 1,
        }
    }
    changed.without_a_copy.sort();
    changed.without_a_copy.dedup();
    Ok(changed)
}

/// `path` in the project, through no link.
fn now(root: &Path, path: &str) -> Now {
    let Ok(file) = safe_project_target(root, path) else {
        return Now::Unreadable;
    };
    match fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() && meta.len() > MAX_FILE_BYTES => Now::TooLarge(meta.len()),
        Ok(meta) if meta.is_file() => fs::read(&file).map_or(Now::Unreadable, Now::File),
        Ok(_) => Now::Unreadable,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Now::Gone
        }
        Err(_) => Now::Unreadable,
    }
}

/// The files as they are now are the new start.
pub fn keep_changes(project_root: &Path, base_undo_dir: &Path) -> Result<(), StateFileError> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let mut opened = Opened::with_waiting(&bucket)?;
    let start = Start {
        order: order::next(&bucket),
        ms: now_ms(),
        ..Start::default()
    };
    opened.save_with(|journal| journal.start = start)
}

/// Why a change was not taken back.
#[derive(Debug, thiserror::Error)]
pub enum TakeBackError {
    #[error("`{0}` is not on the list of changed files any more. Nothing was taken back.")]
    NotChanged(String),
    #[error("`{0}` was changed since you looked at it. Nothing was taken back.")]
    ChangedSince(String),
    /// Of the files or the list of turns. It says what is wrong and what became of the files.
    #[error("{0}")]
    Refused(String),
}

impl recode_core::Coded for TakeBackError {
    fn code(&self) -> &'static str {
        match self {
            Self::NotChanged(_) => "not_changed",
            Self::ChangedSince(_) => "changed_since",
            Self::Refused(_) => "not_taken_back",
        }
    }
}

/// Makes `path` what it was at the start, or `part`: its content without one change. `seen` is what the file held when
/// the person decided that, `None` for a file that was gone. Refused while a turn runs. Gives back the id of the turn
/// that this is entered as: undoing that one brings the change back, whatever came after it.
pub fn take_back(
    project_root: &Path,
    base_undo_dir: &Path,
    path: &str,
    seen: Option<&[u8]>,
    part: Option<&[u8]>,
) -> Result<String, TakeBackError> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let blobs = bucket.join("blobs");
    let opened = Opened::to_move_files(&bucket, project_root, "taking back");
    let opened = opened.map_err(TakeBackError::Refused)?;
    let Some(first) = opened.journal().firsts().remove(path) else {
        return Err(TakeBackError::NotChanged(path.to_owned()));
    };
    let is_as_seen = match now(project_root, path) {
        Now::Gone => seen.is_none(),
        Now::File(bytes) => seen == Some(&bytes),
        Now::TooLarge(_) | Now::Unreadable => false,
    };
    if !is_as_seen {
        return Err(TakeBackError::ChangedSince(path.to_owned()));
    }
    let expected = State {
        blob: seen.map(sha256_hex),
        mode: safe_project_target(project_root, path)
            .ok()
            .and_then(|file| Stat::of(&fs::symlink_metadata(file).ok()?).mode()),
    };
    let target = match part {
        Some(bytes) => State {
            blob: Some(sha256_hex(bytes)),
            mode: expected.mode,
        },
        None => State {
            blob: first.blob,
            mode: first.mode,
        },
    };
    if target.blob == expected.blob {
        return Err(TakeBackError::NotChanged(path.to_owned()));
    }
    for (state, bytes) in [(&target, part), (&expected, seen)] {
        if let (Some(hash), Some(bytes)) = (&state.blob, bytes) {
            write_blob(&blobs, hash, bytes).map_err(TakeBackError::Refused)?;
        }
    }
    let number = order::next(&bucket);
    let taken_back = opened.move_files(project_root, "taken back", |journal| {
        let ms = now_ms();
        let id = journal.free_id(ms);
        journal.push_undo(TurnUndoEntry {
            id: id.clone(),
            created_ms: ms,
            order: number,
            label: format!("Took back changes in {path}"),
            files: vec![TurnFileDelta {
                path: path.to_owned(),
                before_blob: expected.blob.clone(),
                after_blob: target.blob.clone(),
                before_mode: expected.mode,
                after_mode: target.mode,
            }],
            touches_app_db: path == APP_DB,
            // It goes with the turn before it, so a rewind of that one finds the file as it is now.
            message: journal
                .undo_stack
                .last()
                .and_then(|turn| turn.message.clone()),
            turns: Vec::new(),
            cut_off: None,
        });
        journal.redo_stack.clear();
        Ok(Plan {
            changes: vec![Change {
                path: path.to_owned(),
                target,
                expected,
            }],
            turns: Vec::new(),
            result: id,
        })
    });
    taken_back.map_err(TakeBackError::Refused)
}

#[cfg(test)]
mod tests;
