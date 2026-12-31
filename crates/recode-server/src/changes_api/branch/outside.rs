//! What is in the project's folder and does not come along to the branches.
//!
//! What Git ignores does not belong to the project's files, nor, without a repository, what a program can make again. Of
//! that the installed dependencies do come along, because hardly any check works without them, and installing them needs
//! the network. The rest is named, so that the person knows what an agent will not find. So is what a snapshot of the
//! project does not hold, and a repository in it, whose history is never copied.
//!
//! # Limits
//!
//! - Dependencies are found by the names in [`INSTALLED`], at the top of the project or one level down, and only as real
//!   folders. They come as they are now. All of them together have at most [`MOST_ENTRIES`] files.
//! - A Python environment names its own place in its programs, so in a copy they run with what the original has. A
//!   project that was installed in it to be edited is found where the original is.

use super::super::has_repository;
use super::super::snapshot::{
    self, Belonging, SnapshotError, Store, ask_project, entries, files, paths,
};
use super::end::tree_with;
use crate::Shared;
use recode_ext::folder_files::{MADE_AGAIN, Rules};
use recode_ffi::{CloneLimits, clone_tree};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The names of folders with installed dependencies.
const INSTALLED: [&str; 4] = ["node_modules", ".venv", "venv", "vendor"];
const MOST_ENTRIES: u64 = 200_000;
/// How much may be copied where the file system cannot share it with a copy, in bytes.
const MOST_COPIED: u64 = 1024 * 1024 * 1024;

/// Files and folders beside the project's own.
#[derive(Debug, Default)]
pub(crate) struct Outside {
    /// Folders that come along to the branches.
    pub along: Vec<PathBuf>,
    pub left_out: Vec<PathBuf>,
}

/// What there is beside the files of `project`.
pub(crate) async fn outside(state: &Shared, project: &Path) -> Result<Outside, super::Answer> {
    look(state, project).await.map_err(super::cannot)
}

pub(super) async fn look(state: &Shared, project: &Path) -> Result<Outside, SnapshotError> {
    let found = match has_repository(state, project) {
        true => {
            let ignored = [
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "--",
                ".",
            ];
            paths(&ask_project(project, &ignored, Vec::new()).await?)
        }
        false => made_again(project),
    };
    // A folder has a `/` at its end there.
    let found = found.into_iter().map(|path| path.components().collect());
    let (along, left_out) = found.partition(|path: &PathBuf| {
        let is_near = path.components().count() <= 2;
        let is_folder = || {
            let found = std::fs::symlink_metadata(project.join(path));
            found.is_ok_and(|found| found.is_dir())
        };
        is_near && is_one_of(path.file_name(), &INSTALLED) && is_folder()
    });
    Ok(Outside { along, left_out })
}

/// The repositories in `project` that are not its own, by their folders. In a folder without one of its own their files are
/// like all others.
pub(crate) async fn repositories(
    state: &Shared,
    project: &Path,
) -> Result<Vec<PathBuf>, super::Answer> {
    inner(state, project).await.map_err(super::cannot)
}

pub(super) async fn inner(state: &Shared, project: &Path) -> Result<Vec<PathBuf>, SnapshotError> {
    if !has_repository(state, project) {
        return Ok(Vec::new());
    }
    let listed = ["ls-files", "-z", "--stage", "--", "."];
    let others = [
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
        "--",
        ".",
    ];
    let (listed, others) = tokio::try_join!(
        ask_project(project, &listed, Vec::new()),
        ask_project(project, &others, Vec::new())
    )?;
    // `<mode> <id> <stage>`, a tab, then the path.
    let submodules = listed
        .split(|byte| *byte == 0)
        .filter(|line| line.starts_with(b"160000 "));
    let submodules = submodules.filter_map(|line| line.splitn(2, |byte| *byte == b'\t').nth(1));
    let submodules = submodules.flat_map(paths);
    // Of all that Git does not know only a repository is listed as a folder.
    let is_folder = |path: &PathBuf| path.as_os_str().as_encoded_bytes().ends_with(b"/");
    let others = paths(&others).into_iter().filter(is_folder);
    let all = submodules
        .chain(others)
        .map(|path| path.components().collect());
    let is_there = |path: &PathBuf| project.join(path).join(".git").symlink_metadata().is_ok();
    Ok(all.filter(is_there).collect())
}

/// What of the files of `project` branches do not have that begin with those of now. `Err` in the answer says why there can be
/// no branches at all.
pub(crate) async fn not_held(
    state: &Shared,
    project: &Path,
) -> Result<Result<BTreeSet<PathBuf>, String>, super::Answer> {
    let looked = async {
        let dirs = state.resolve_dirs().ok_or(SnapshotError::NoDataFolder)?;
        let belonging = match has_repository(state, project) {
            true => Belonging::Git,
            false => Belonging::Names {
                home: state.home_folder(),
            },
        };
        let left_out = snapshot::left_out(&dirs.data, project, belonging).await?;
        Ok(named(left_out, inner(state, project).await?))
    };
    match looked.await {
        Ok(paths) => Ok(Ok(paths)),
        Err(why @ SnapshotError::NoList(_)) => Ok(Err(why.to_string())),
        Err(cause) => Err(super::cannot(cause)),
    }
}

/// `tree`, which is of a folder without a repository, without what its own `.gitignore` files name, and which files those
/// are. The recording has them like all others. What a branch made is listed without them, so they would look deleted
/// once their folder has another name.
pub(super) async fn by_rules(
    store: &Store,
    tree: String,
) -> Result<(String, Vec<PathBuf>), SnapshotError> {
    let all = entries(store, &tree, &[]).await?;
    let mut rules = Rules::default();
    for (path, file) in &all {
        if path.file_name() == Some(OsStr::new(".gitignore")) && file.mode.starts_with("100") {
            let text = store.git(&["cat-file", "blob", &file.id]).await?;
            let folder = path.parent().unwrap_or(Path::new(""));
            rules.add(folder, &String::from_utf8_lossy(&text));
        }
    }
    let ignored: Vec<PathBuf> = all
        .keys()
        .filter(|path| rules.leave_out(path))
        .cloned()
        .collect();
    if ignored.is_empty() {
        return Ok((tree, ignored));
    }
    let others = all.into_iter().filter(|(path, _)| !rules.leave_out(path));
    let others: Vec<_> = others
        .map(|(path, file)| (path, (file.mode, file.id)))
        .collect();
    let tree = tree_with(store, others.iter().map(|(path, file)| (path, file))).await?;
    Ok((tree, ignored))
}

/// All of them by their names, and a folder without a `/` at the end.
pub(super) fn named(left_out: Vec<PathBuf>, repositories: Vec<PathBuf>) -> BTreeSet<PathBuf> {
    let all = left_out.into_iter().chain(repositories);
    all.map(|path| path.components().collect()).collect()
}

fn is_one_of(name: Option<&OsStr>, names: &[&str]) -> bool {
    name.is_some_and(|name| names.iter().any(|known| name == *known))
}

/// The folders at the top of `project` and one level down that a copy of a plain folder passes over by their names.
fn made_again(project: &Path) -> Vec<PathBuf> {
    let below = |folder: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(project.join(folder))
            .into_iter()
            .flatten();
        let folders = entries.flatten().filter(|entry| {
            let kind = entry.file_type();
            kind.is_ok_and(|kind| kind.is_dir())
        });
        let mut folders: Vec<PathBuf> = folders
            .map(|entry| folder.join(entry.file_name()))
            .collect();
        folders.sort();
        folders
    };
    let is_made_again = |path: &PathBuf| is_one_of(path.file_name(), &MADE_AGAIN);
    let (mut found, others): (Vec<PathBuf>, Vec<PathBuf>) =
        below(Path::new("")).into_iter().partition(is_made_again);
    let deeper = others.iter().flat_map(|folder| below(folder));
    found.extend(deeper.filter(is_made_again));
    found
}

/// Copy the folders `along` of `project` to the same places in `into`. The answer names those that are there now: one
/// that is too large, or whose place is not there, stays behind.
pub(super) async fn take_along(
    project: &Path,
    along: Vec<PathBuf>,
    into: &Path,
) -> Result<Vec<PathBuf>, SnapshotError> {
    let (project, into) = (project.to_path_buf(), into.to_path_buf());
    let copying = move || {
        let mut left = MOST_ENTRIES;
        let mut there = Vec::new();
        for folder in along {
            let place = into.join(&folder);
            if !place.parent().is_some_and(Path::is_dir) || place.symlink_metadata().is_ok() {
                continue;
            }
            let limits = CloneLimits {
                entries: left,
                copied_bytes: MOST_COPIED,
            };
            match clone_tree(&project.join(&folder), &place, limits) {
                Ok(cloned) => {
                    left = left.saturating_sub(cloned.entries);
                    there.push(folder);
                }
                Err(error) => {
                    tracing::warn!(%error, "installed dependencies do not come along to a branch");
                }
            }
        }
        there
    };
    let copied = tokio::task::spawn_blocking(copying).await;
    copied.map_err(|error| files(std::io::Error::other(error)))
}
