//! What an agent changed in a copy of the project, compared with what somebody else changed in the project meanwhile.
//!
//! A bake-off's variant ([`super::winner`]) and a branch of a chat ([`super::branch`]) are brought in by the same rule: a
//! file that is in the project neither as it was at the start nor as the copy has it holds somebody's later work. It is
//! not replaced or deleted unless the person said so for this very state of it.

use super::snapshot::{SnapshotError, is_same_file, path_of};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What Git has by one name: its kind and whether it can be run, and its content.
pub(super) type Version = (String, String);

/// A file that two trees have in different versions. `None` where one does not have it.
#[derive(Debug)]
pub(super) struct Different {
    pub old: Option<Version>,
    pub new: Option<Version>,
}

pub(super) type Changes = BTreeMap<PathBuf, Different>;
/// Files of the person, each as it is now.
pub(super) type Theirs = BTreeMap<PathBuf, Option<Version>>;

/// The arguments with which Git compares two trees for [`changes_in`].
pub(super) fn compare<'a>(old: &'a str, new: &'a str) -> [&'a str; 8] {
    [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-renames",
        "--no-abbrev",
        old,
        new,
    ]
}

/// What Git `listed` of two trees.
pub(super) fn changes_in(listed: &[u8]) -> Result<Changes, SnapshotError> {
    let mut parts = listed
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty());
    let mut changes = Changes::new();
    // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
    while let (Some(what), Some(path)) = (parts.next(), parts.next()) {
        let what = String::from_utf8_lossy(what);
        let what: Vec<&str> = what.trim_start_matches(':').split(' ').collect();
        let &[old_kind, new_kind, old_id, new_id, _] = &what[..] else {
            return Err(SnapshotError::Failed("an unknown answer".to_owned()));
        };
        let version =
            |kind: &str, id: &str| (kind != "000000").then(|| (kind.to_owned(), id.to_owned()));
        let change = Different {
            old: version(old_kind, old_id),
            new: version(new_kind, new_id),
        };
        changes.insert(path_of(path), change);
    }
    Ok(changes)
}

/// Whether it is not taken over: Recodeing's own files, a repository inside the project, and new files that a program
/// can make again.
pub(super) fn is_left_out(path: &Path, change: &Different) -> bool {
    let has = |name: &str| path.components().any(|part| part.as_os_str() == name);
    let is_new = change.old.is_none();
    let mut versions = change.old.iter().chain(&change.new);
    has(".recode")
        || is_new && (has("node_modules") || has("target"))
        || versions.any(|(kind, _)| kind == "160000")
}

/// Of what the person changed, the files that are neither as before nor as they are to be.
pub(super) fn changed_too(project: &Path, changes: &Changes, theirs: Changes) -> Theirs {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    // Where upper and lower case are not told apart, a file is there by its old and its new name.
    let is_renamed = |path: &PathBuf| {
        let mut others = changes.iter().filter(|(other, change)| {
            *other != path && change.new.is_none() && !theirs.contains_key(*other)
        });
        others.any(|(other, _)| {
            lower(other) == lower(path) && is_same_file(&project.join(other), &project.join(path))
        })
    };
    let conflicts = theirs.iter().filter(|(path, theirs)| {
        let wanted = changes.get(*path).map(|change| &change.new);
        wanted != Some(&theirs.new) && !is_renamed(path)
    });
    conflicts
        .map(|(path, theirs)| (path.clone(), theirs.new.clone()))
        .collect()
}

/// Names these files in these versions, so that "anyway" is not said for later ones.
pub(super) fn name_of(theirs: &Theirs) -> String {
    let mut name = Sha256::new();
    for (path, version) in theirs {
        let (kind, id) = version.clone().unwrap_or_default();
        name.update(path.as_os_str().as_encoded_bytes());
        name.update(format!("\0{kind} {id}\0"));
    }
    hex::encode(name.finalize())
}
