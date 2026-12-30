//! Taking back every turn since a message.
//!
//! The turns are found by the message that began each: a conversation that was rewound keeps the ids
//! of the messages it shares with the one it came from. For each file the state before the first of
//! those turns is brought back.
//!
//! A person's own work stays. A file that somebody changed after the last of those turns, or between
//! two of them, holds work that going back would lose. Then nothing is written, and the error names the
//! file. Files that none of the turns changed are not looked at.
//!
//! What was taken back goes on the redo stack as one entry, so `/redo` brings all of it back.

use super::{
    Change, CutOff, Missed, Opened, Plan, State, TurnFileDelta, TurnUndoEntry, TurnUndoJournal,
    now_ms, order, project_bucket_dir, read_journal, unfinished,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The turns of a conversation from one message on.
#[derive(Clone, Copy, Debug)]
pub struct Since<'a> {
    /// The ids of that message and of every later one.
    pub messages: &'a [String],
    /// When that message was stored, in milliseconds since the Unix epoch.
    pub from_ms: u64,
}

/// What going back did, or would do, to the files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RewoundFiles {
    /// Brought back.
    pub files: Vec<String>,
    /// Changed by one of the turns, but too large or too many to have been kept. They stay as they are.
    pub missed: Vec<String>,
    /// One for each of the turns that was cut off, so that not all it did may be known.
    pub cut_off: Vec<CutOff>,
}

/// Which files the turns changed. Nothing is written, and whether they can be brought back is not
/// checked. `Err` says why it is not known.
pub fn files_since(root: &Path, undo_dir: &Path, since: Since<'_>) -> Result<RewoundFiles, String> {
    let bucket = project_bucket_dir(undo_dir, root);
    let journal = read_journal(&bucket).map_err(|e| e.to_string())?;
    let turns = turns_since(&journal, since)?;
    Ok(RewoundFiles {
        files: net(&turns).into_iter().map(|net| net.change.path).collect(),
        missed: missed_since(&journal, since),
        cut_off: cut_off(&turns),
    })
}

/// Bring the files back to where they were when the first of the turns began, all of them or none.
pub fn rewind_files(
    root: &Path,
    undo_dir: &Path,
    since: Since<'_>,
    label: &str,
) -> Result<RewoundFiles, String> {
    let bucket = project_bucket_dir(undo_dir, root);
    let opened = Opened::with_waiting(&bucket).map_err(|e| e.to_string())?;
    if turns_since(opened.journal(), since)?.is_empty() {
        // Nothing to take back, so nothing is written.
        return Ok(RewoundFiles {
            missed: missed_since(opened.journal(), since),
            ..RewoundFiles::default()
        });
    }
    let opened = opened.or_wait(&bucket, root, "rewinding")?;
    opened.move_files(root, "rewound", |journal| {
        take_back(root, journal, since, label, order::next(&bucket))
    })
}

fn take_back(
    root: &Path,
    journal: &mut TurnUndoJournal,
    since: Since<'_>,
    label: &str,
    order: u64,
) -> Result<Plan<RewoundFiles>, String> {
    let turns = turns_since(journal, since)?;
    let missed = missed_since(journal, since);
    let cut_off = cut_off(&turns);
    let nets = net(&turns);
    nothing_between(root, &nets)
        .map_err(|error| unfinished::refusal(error, turns.iter().copied()))?;
    let changes: Vec<Change> = nets.into_iter().map(|net| net.change).collect();

    let ts = now_ms();
    let taken: BTreeSet<&str> = turns.iter().map(|turn| turn.id.as_str()).collect();
    let entry = TurnUndoEntry {
        id: format!("rewind-{ts}"),
        created_ms: ts,
        order,
        label: label.to_owned(),
        files: changes.iter().map(delta).collect(),
        touches_app_db: turns.iter().any(|turn| turn.touches_app_db),
        message: None,
        turns: turns.iter().map(|turn| (*turn).clone()).collect(),
        cut_off: None,
    };
    let turns = entry.turns.clone();
    let left = journal.undo_stack.iter();
    let left = left.filter(|entry| !taken.contains(entry.id.as_str()));
    journal.undo_stack = left.cloned().collect();
    // What was undone before belongs to a state that is gone now.
    journal.redo_stack.clear();
    journal.push_redo(entry);
    let files = changes.iter().map(|change| change.path.clone()).collect();
    Ok(Plan {
        changes,
        turns,
        result: RewoundFiles {
            files,
            missed,
            cut_off,
        },
    })
}

fn cut_off(turns: &[&TurnUndoEntry]) -> Vec<CutOff> {
    turns
        .iter()
        .filter_map(|turn| turn.cut_off.clone())
        .collect()
}

fn turns_since<'a>(
    journal: &'a TurnUndoJournal,
    since: Since<'_>,
) -> Result<Vec<&'a TurnUndoEntry>, String> {
    if journal.dropped_ms >= since.from_ms {
        return Err("the copies of files from that far back are no longer kept".into());
    }
    let unknown =
        |entry: &TurnUndoEntry| entry.message.is_none() && entry.created_ms >= since.from_ms;
    if journal.undo_stack.iter().any(unknown) {
        return Err(
            "a turn since then was made by an older version, which did not note what it belongs to"
                .into(),
        );
    }
    let mine = |message: &Option<String>| {
        let message = message.as_ref();
        message.is_some_and(|message| since.messages.contains(message))
    };
    let turns = journal.undo_stack.iter();
    Ok(turns.filter(|entry| mine(&entry.message)).collect())
}

/// How many files are named in one sentence.
const NAMED: usize = 5;

/// What to say about files that cannot be taken back, if there are any. A name that ends with `/` is a
/// folder nobody could look at.
pub fn missed_text(files: &[String]) -> Option<String> {
    let (folders, files): (Vec<&String>, Vec<&String>) =
        files.iter().partition(|name| name.ends_with('/'));
    let files = first_ones(&files).map(|files| {
        format!(
            "These files were changed too and stay as they are, because there is no copy of them (over \
             the 1,500-file or 16 MB snapshot limit, over 512 KB, a link, or the disk was full): {files}."
        )
    });
    let folders = first_ones(&folders).map(|folders| {
        format!(
            "Whether something in these folders was changed too is not known, because they could not \
             be read, hold too many files or are a home folder: {folders}."
        )
    });
    let said: Vec<String> = files.into_iter().chain(folders).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// The first few names and how many more there are.
fn first_ones(names: &[&String]) -> Option<String> {
    let first: Vec<String> = names.iter().take(NAMED).map(|n| format!("`{n}`")).collect();
    let more = match names.len().saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    (!names.is_empty()).then(|| format!("{}{more}", first.join(", ")))
}

pub(super) fn nothing_to_undo(missed: &[String]) -> String {
    let nothing = "Nothing to undo in this project yet.".to_owned();
    let said: Vec<String> = std::iter::once(nothing)
        .chain(missed_text(missed))
        .collect();
    said.join(" ")
}

fn missed_since(journal: &TurnUndoJournal, since: Since<'_>) -> Vec<String> {
    let is_since = |turn: &&Missed| match &turn.message {
        Some(message) => since.messages.contains(message),
        None => turn.created_ms >= since.from_ms,
    };
    names(journal.missed.iter().filter(is_since))
}

/// The files of all of these, each once.
pub(super) fn names<'a>(turns: impl Iterator<Item = &'a Missed>) -> Vec<String> {
    let files: BTreeSet<&String> = turns.flat_map(|turn| &turn.files).collect();
    files.into_iter().cloned().collect()
}

/// One file over all the turns.
struct Net {
    change: Change,
    /// A turn found the file other than the turn before it had left it.
    changed_between: bool,
}

fn net(turns: &[&TurnUndoEntry]) -> Vec<Net> {
    let mut files: BTreeMap<&str, Net> = BTreeMap::new();
    for delta in turns.iter().flat_map(|turn| &turn.files) {
        match files.get_mut(delta.path.as_str()) {
            Some(net) => {
                net.changed_between |= net.change.expected.blob != delta.before_blob;
                net.change.expected = delta.after();
            }
            None => {
                let change = Change {
                    path: delta.path.clone(),
                    target: delta.before(),
                    expected: delta.after(),
                };
                let changed_between = false;
                files.insert(
                    &delta.path,
                    Net {
                        change,
                        changed_between,
                    },
                );
            }
        }
    }
    // A file that ends as it began needs nothing, unless somebody changed it on the way.
    let same = |net: &Net| net.change.target.blob == net.change.expected.blob;
    files.into_values().filter(|net| !same(net)).collect()
}

/// Refuses when somebody changed one of the files between two of the turns.
fn nothing_between(root: &Path, nets: &[Net]) -> Result<(), String> {
    let changed = nets
        .iter()
        .filter(|net| net.changed_between && !is_back(root, &net.change));
    let changed: Vec<String> = changed
        .map(|net| format!("`{}`", net.change.path))
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} changed between two of the agent's turns, and going back would lose that, so nothing \
         was rewound.",
        changed.join(", ")
    ))
}

/// Whether the file is already as it was before the turns.
fn is_back(root: &Path, change: &Change) -> bool {
    let now = std::fs::read(root.join(&change.path)).ok();
    now.map(|bytes| super::sha256_hex(&bytes)) == change.target.blob
}

fn delta(change: &Change) -> TurnFileDelta {
    let State { blob, mode } = change.target.clone();
    TurnFileDelta {
        path: change.path.clone(),
        before_blob: blob,
        after_blob: change.expected.blob.clone(),
        before_mode: mode,
        after_mode: change.expected.mode,
    }
}
