//! What an agent changed in a copy of the project, compared with what somebody else changed in the project meanwhile.
//!
//! A bake-off's variant ([`super::winner`]) and a branch of a chat ([`super::branch`]) are brought in by the same rule: a
//! file that is in the project neither as it was at the start nor as the copy has it holds somebody's later work. It is
//! not replaced or deleted unless the person said so for this very state of it.

use super::snapshot::{SnapshotError, path_of};
use recode_ext::spelling::Listed;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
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

/// Of what the person changed, the files that are neither as before nor as they are to be. `theirs` has each file by every
/// name of `changes` that leads to it. The answer has it once, by the name that its folder lists.
pub(super) fn changed_too(project: &Path, changes: &Changes, theirs: Changes) -> Theirs {
    let is_as_wanted = |(path, now): &(&PathBuf, &Different)| {
        changes
            .get(*path)
            .is_some_and(|change| change.new == now.new)
    };
    let conflicts = theirs.iter().filter(|one| !is_as_wanted(one));
    let conflicts = conflicts.map(|(path, now)| (path.clone(), now.new.clone()));
    let mut conflicts: Theirs = conflicts.collect();
    if conflicts.is_empty() {
        return conflicts;
    }
    let mut listed = Listed::of(project);
    // The file is as before by the name that goes, so it is by the new one too.
    let goes = changes.iter().filter(|(_, change)| change.new.is_none());
    let as_before = goes.filter(|(path, _)| !theirs.contains_key(*path));
    let as_before: HashSet<PathBuf> = as_before
        .filter_map(|(path, _)| listed.name_of(path))
        .collect();
    let mut names: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for path in conflicts.keys() {
        names.extend(listed.name_of(path).map(|name| (path.clone(), name)));
    }
    let own = names.iter().filter(|(path, name)| path == name);
    let mut told: HashSet<&PathBuf> = own.map(|(_, name)| name).collect();
    conflicts.retain(|path, _| match names.get(path) {
        Some(name) => !as_before.contains(name) && (name == path || told.insert(name)),
        None => true,
    });
    conflicts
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
