//! The list of a project's checkpoints. Each is a commit in the project's [`Store`] with a ref of its
//! own, `refs/checkpoints/<id>`. Its message says what the list shows, and below that the files'
//! permission bits, so everything is there again after a restart.
//!
//! The copy that a rewind makes of what is there has a parent: the files the rewind went to. So has the one
//! that a revert makes, which holds only the files it changes.

use super::super::snapshot::{MOST_NAMES, Modes, Saved, SnapshotError, Store, first_line};
use crate::atomic_file;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many are kept of the checkpoints somebody saved, of the copies rewinds made, and of those reverts
/// made.
const MOST_OF_EACH_KIND: usize = 20;
const MAX_LABEL_CHARS: usize = 64;
const REFS: &str = "refs/checkpoints";
/// Names the copy to go back to while a rewind writes.
const UNFINISHED: &str = "unfinished-rewind";
/// Name, commit, tree, parent and first line of the message, each ended by a NUL.
const FIELDS: &str =
    "--format=%(refname:lstrip=2)%00%(objectname)%00%(tree)%00%(parent)%00%(contents:subject)%00";
const FIELD_COUNT: usize = 5;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct CheckpointEntry {
    pub id: String,
    /// The commit in the repository that holds the checkpoints.
    pub git_ref: String,
    #[serde(flatten)]
    pub note: Note,
    /// Made by a rewind that stopped half way: the files as they were before it.
    pub unfinished: bool,
    #[serde(skip)]
    pub tree: String,
    /// For the copy a rewind or a revert made: what that went to.
    #[serde(skip)]
    pub went_to: Option<String>,
}

impl CheckpointEntry {
    /// Whether this is the checkpoint `id`, or was saved before it.
    pub fn is_no_later_than(&self, id: &str) -> bool {
        let number = id.strip_prefix("cp-").and_then(|id| id.split('-').next());
        let number = number.and_then(|number| number.parse::<u64>().ok());
        number.is_some_and(|number| self.note.number <= number)
    }
}

/// What a checkpoint's commit message says about it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Note {
    pub label: String,
    pub created_unix: u64,
    /// Files with uncommitted changes, `None` when they were not or could not be counted.
    pub changed_count: Option<usize>,
    /// New files it does not hold: private by name, too large, or repositories of their own.
    pub left_out: usize,
    /// Older versions counted a folder that could not be opened in `left_out`.
    #[serde(default)]
    pub unreadable: Unreadable,
    /// Made by a rewind or a revert, of what was there before it.
    pub safety: bool,
    /// It holds only the files that changed then. Going back to it leaves the others as they are.
    #[serde(default)]
    pub part: bool,
    number: u64,
}

/// The files and folders that could not be read, new or not.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Unreadable {
    pub count: usize,
    /// The first of them.
    pub names: Vec<String>,
}

impl Unreadable {
    pub fn of(files: &Saved) -> Self {
        let names = files.unreadable.iter().take(MOST_NAMES);
        Self {
            count: files.unreadable.len(),
            names: names.map(|path| path.display().to_string()).collect(),
        }
    }
}

/// A checkpoint to add to the list.
pub(super) struct New<'a> {
    /// `None` numbers it.
    pub label: Option<String>,
    pub files: &'a Saved,
    pub changed_count: Option<usize>,
    /// What is about to change these files.
    pub before: Option<Before<'a>>,
}

#[derive(Clone, Copy)]
pub(super) struct Before<'a> {
    /// The files as they are to be.
    pub going_to: &'a str,
    /// Only the files that change are saved.
    pub part: bool,
}

/// Every checkpoint, the newest first.
pub(super) async fn read(store: &Store) -> Result<Vec<CheckpointEntry>, SnapshotError> {
    let out = store.git(&["for-each-ref", FIELDS, REFS]).await?;
    let unfinished = unfinished(store).unwrap_or_default();
    let text = String::from_utf8_lossy(&out);
    let fields: Vec<&str> = text.split('\0').collect();
    let mut list: Vec<CheckpointEntry> = fields
        .as_chunks::<FIELD_COUNT>()
        .0
        .iter()
        .map(|&[id, commit, tree, parent, note]| {
            let id = id.trim_start().to_owned();
            CheckpointEntry {
                git_ref: commit.to_owned(),
                // One that cannot be read is still shown, by its id.
                note: serde_json::from_str(note).unwrap_or_else(|_| Note {
                    label: id.clone(),
                    ..Note::default()
                }),
                unfinished: unfinished == id,
                tree: tree.to_owned(),
                went_to: (!parent.is_empty()).then(|| parent.to_owned()),
                id,
            }
        })
        .collect();
    list.sort_by_key(|entry| std::cmp::Reverse((entry.note.number, entry.note.created_unix)));
    Ok(list)
}

pub(super) async fn add(store: &Store, new: New<'_>) -> Result<CheckpointEntry, SnapshotError> {
    let newest = read(store)
        .await?
        .first()
        .map_or(0, |entry| entry.note.number);
    let number = newest + 1;
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let label = new.label.unwrap_or_else(|| format!("Checkpoint #{number}"));
    let note = Note {
        label: label.chars().take(MAX_LABEL_CHARS).collect(),
        created_unix: since.map_or(0, |since| since.as_secs()),
        changed_count: new.changed_count,
        left_out: new.files.left_out.len(),
        unreadable: Unreadable::of(new.files),
        safety: new.before.is_some(),
        part: new.before.is_some_and(|before| before.part),
        number,
    };
    let id = format!("cp-{number}-{}", note.created_unix);
    let went_to = match new.before {
        // A commit of its own, so that this copy does not keep every one before it.
        Some(before) => Some(commit(store, before.going_to, None, "Where a rewind went\n").await?),
        None => None,
    };
    let said = serde_json::to_string(&note).unwrap_or_default();
    let message = format!("{said}\n\n{}", new.files.modes.note());
    let tree = new.files.tree.clone();
    let git_ref = commit(store, &tree, went_to.as_deref(), &message).await?;
    let name = format!("{REFS}/{id}");
    store.git(&["update-ref", &name, &git_ref]).await?;
    Ok(CheckpointEntry {
        id,
        git_ref,
        note,
        unfinished: false,
        tree,
        went_to,
    })
}

/// Makes a commit of `tree`. It lasts as long as a ref names it.
pub(in crate::changes_api) async fn commit(
    store: &Store,
    tree: &str,
    parent: Option<&str>,
    message: &str,
) -> Result<String, SnapshotError> {
    let mut args = vec!["commit-tree", tree];
    args.extend(parent.into_iter().flat_map(|parent| ["-p", parent]));
    let commit = store.git_with(&args, message.as_bytes().to_vec()).await?;
    Ok(first_line(&commit))
}

/// Take a checkpoint off the list. What only it held goes when [`trim`] next drops something.
pub(super) async fn remove(store: &Store, id: &str) -> Result<(), SnapshotError> {
    let name = format!("{REFS}/{id}");
    store.git(&["update-ref", "-d", &name]).await.map(|_| ())
}

/// Drop what is beyond the newest [`MOST_OF_EACH_KIND`]. The kinds are counted apart, so neither saving
/// checkpoints nor reverting many lines pushes out a copy that a rewind made.
pub(super) async fn trim(store: &Store) -> Result<(), SnapshotError> {
    let list = read(store).await?;
    let kind = |of: (bool, bool)| {
        let of_it = list.iter();
        let of_it = of_it.filter(move |entry| (entry.note.safety, entry.note.part) == of);
        of_it.skip(MOST_OF_EACH_KIND)
    };
    let kinds = [(false, false), (true, false), (true, true)];
    let old: Vec<&CheckpointEntry> = kinds.into_iter().flat_map(kind).collect();
    if old.is_empty() {
        return Ok(());
    }
    for entry in old {
        remove(store, &entry.id).await?;
    }
    store.git(&["prune", "--expire=now"]).await.map(|_| ())
}

/// The permission bits of the files, as the checkpoint saw them.
pub(super) async fn modes(store: &Store, entry: &CheckpointEntry) -> Result<Modes, SnapshotError> {
    let body = "--format=%(contents:body)";
    let name = format!("{REFS}/{}", entry.id);
    let out = store.git(&["for-each-ref", body, &name]).await?;
    Ok(Modes::from_note(&String::from_utf8_lossy(&out)))
}

/// The copy to go back to when a rewind began to write and never ended.
pub(super) fn unfinished(store: &Store) -> Option<String> {
    std::fs::read_to_string(store.file(UNFINISHED)).ok()
}

/// Note that the rewind which made the copy `id` begins to write, for the list to say so if it never
/// ends. An earlier mark is there until this one is whole.
pub(super) fn begin(store: &Store, id: &str) -> Result<(), SnapshotError> {
    let mark = store.file(UNFINISHED);
    let noted = match mark.exists() {
        true => atomic_file::replace(&mark, id.as_bytes()),
        false => atomic_file::create(&mark, id.as_bytes()),
    };
    noted.map_err(|error| SnapshotError::Files(error.to_string()))
}

/// Note that the files are whole again.
pub(super) fn end(store: &Store) {
    let removed = std::fs::remove_file(store.file(UNFINISHED));
    if let Err(error) = removed
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "a finished rewind is still marked as unfinished");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_mark_is_replaced_in_one_step() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&project)
            .status();
        assert!(made.unwrap().success());
        let data = dir.path().join("data");
        let store = Store::open(&data, &project).await.unwrap();
        begin(&store, "cp-1-1").unwrap();
        // A second name for the file with the first mark. Writing into that file would change it.
        let first = dir.path().join("first");
        std::fs::hard_link(store.file(UNFINISHED), &first).unwrap();
        begin(&store, "cp-2-2").unwrap();
        assert_eq!(unfinished(&store).as_deref(), Some("cp-2-2"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "cp-1-1");
        end(&store);
        assert_eq!(unfinished(&store), None);
    }
}
