//! Reading and writing the files of a study without following links.
//!
//! The program does this itself, outside the command sandbox. A command that a study runs can
//! make a link inside the project, so a copy that followed one could carry a key file into the
//! project, or a project file out of it.
//!
//! # Limits
//!
//! The folders above a file are checked just before it is used, not held open: a program that
//! swaps a folder for a link in that moment is not noticed.

use super::{MAX_FILE_BYTES, TrialError, io};
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::Path;

pub(super) struct Contents {
    pub(super) bytes: Vec<u8>,
    pub(super) permissions: Permissions,
}

fn refused(path: &Path, why: &str) -> TrialError {
    TrialError::Refused(format!("`{}` {why}", path.display()))
}

/// Nothing from below `root` down to `path` is a link.
pub(super) fn no_links(root: &Path, path: &Path) -> Result<(), TrialError> {
    let below = path
        .strip_prefix(root)
        .map_err(|_| refused(path, "is not inside the project"))?;
    let mut walked = root.to_path_buf();
    for part in below.components() {
        walked.push(part);
        if fs::symlink_metadata(&walked).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(refused(path, "goes through a link"));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn has_other_names(meta: &Metadata) -> bool {
    std::os::unix::fs::MetadataExt::nlink(meta) > 1
}

#[cfg(unix)]
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(not(unix))]
fn has_other_names(_: &Metadata) -> bool {
    false
}

#[cfg(not(unix))]
fn same_file(_: &Metadata, _: &Metadata) -> bool {
    true
}

/// What a file holds, or `None` when there is no such file.
pub(super) fn read(root: &Path, path: &Path) -> Result<Option<Contents>, TrialError> {
    no_links(root, path)?;
    let seen = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io(path)(error)),
    };
    if !seen.is_file() {
        return Err(refused(path, "is not a regular file"));
    }
    if has_other_names(&seen) {
        return Err(refused(path, "has a second name (a hard link)"));
    }
    let file = File::open(path).map_err(io(path))?;
    let opened = file.metadata().map_err(io(path))?;
    if !same_file(&seen, &opened) {
        return Err(refused(path, "was replaced while it was read"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io(path))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(refused(path, "is larger than 4 MiB"));
    }
    Ok(Some(Contents {
        bytes,
        permissions: opened.permissions(),
    }))
}

/// Replaces a file in one step: a reader sees the old bytes or the new ones, and a link that has
/// taken the file's place is replaced, not followed.
pub(super) fn write(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    permissions: Option<Permissions>,
) -> Result<(), TrialError> {
    no_links(root, path)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(refused(path, "is not a file name"));
    };
    fs::create_dir_all(parent).map_err(io(parent))?;
    let temporary = parent.join(format!(".{}.study-new", name.to_string_lossy()));
    remove(&temporary)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(io(&temporary))?;
    let written = file
        .write_all(bytes)
        .and_then(|()| match permissions {
            Some(permissions) => file.set_permissions(permissions),
            None => Ok(()),
        })
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        // The error below is the one that matters.
        let _ = fs::remove_file(&temporary);
    }
    written.map_err(io(path))
}

/// Removes a file or a link by that name, never what a link points at.
pub(super) fn remove(path: &Path) -> Result<(), TrialError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(io(path)(error)),
        _ => Ok(()),
    }
}
