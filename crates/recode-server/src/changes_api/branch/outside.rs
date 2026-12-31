//! What is in the project's folder and does not belong to its files: what Git ignores, or, without a repository, what a
//! program can make again.
//!
//! Installed dependencies come along to the branches, because hardly any check works without them, and installing them
//! needs the network. The rest is named, so that the person knows what an agent will not find.
//!
//! # Limits
//!
//! - Dependencies are found by the names in [`INSTALLED`], at the top of the project or one level down, and only as real
//!   folders. They come as they are now. All of them together have at most [`MOST_ENTRIES`] files.
//! - A Python environment names its own place in its programs, so in a copy they run with what the original has. A
//!   project that was installed in it to be edited is found where the original is.

use super::super::has_repository;
use super::super::snapshot::{SnapshotError, ask_project, files, paths};
use crate::Shared;
use recode_ext::folder_files::MADE_AGAIN;
use recode_ffi::{CloneLimits, clone_tree};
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
