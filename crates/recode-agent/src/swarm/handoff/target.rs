//! The file in the project that a change replaces: whether it is still the one the plan was made from.

use super::{Change, HandoffError, MAX_FILE_BYTES, invalid};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ExistingMetadata {
    pub(super) mode: u32,
    pub(super) uid: u32,
    pub(super) gid: u32,
    device: u64,
    inode: u64,
}

/// Open an existing target beneath the project without following path links.
pub(super) fn open_target_file(project: &Path, change: &Change) -> Result<File, HandoffError> {
    let unavailable = || HandoffError::Conflict {
        path: change.path.clone(),
        reason: "cannot read the original file",
    };
    let directory = recode_ffi::open_directory(project).map_err(|_| unavailable())?;
    recode_ffi::open_regular_beneath(&directory, Path::new(&change.path)).map_err(|_| unavailable())
}

/// Check every existing component for links and compare the target with the retained baseline.
/// These checks are not atomic with later writes; unrelated concurrent writers must be stopped.
pub(super) fn check_target(
    project: &Path,
    change: &Change,
) -> Result<Option<ExistingMetadata>, HandoffError> {
    let relative = Path::new(&change.path);
    let parts: Vec<_> = relative.components().collect();
    let mut path = project.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err(invalid("invalid project path"));
        };
        path.push(name);
        let last = index + 1 == parts.len();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return if change.before.is_some() {
                    Err(HandoffError::Conflict {
                        path: change.path.clone(),
                        reason: "the original file is missing",
                    })
                } else {
                    Ok(None)
                };
            }
            Err(_) => {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "cannot inspect the destination",
                });
            }
        };
        if metadata.file_type().is_symlink() {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the destination contains a symlink",
            });
        }
        if !last {
            if !metadata.is_dir() {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "a parent is not a directory",
                });
            }
            continue;
        }
        if !metadata.is_file() {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the destination is not a regular file",
            });
        }
        let Some(expected) = &change.before else {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "a new-file destination already exists",
            });
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mode = metadata.permissions().mode();
            if mode & 0o7000 != 0 || mode & 0o222 == 0 {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "special or read-only permissions are unsupported",
                });
            }
            if metadata.nlink() != 1 {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "hard-linked files are unsupported",
                });
            }
        }
        let file = open_target_file(project, change)?;
        let opened = file.metadata().map_err(|_| HandoffError::Conflict {
            path: change.path.clone(),
            reason: "cannot inspect the original file",
        })?;
        #[cfg(unix)]
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        #[cfg(unix)]
        if !opened.is_file()
            || opened.dev() != metadata.dev()
            || opened.ino() != metadata.ino()
            || opened.nlink() != 1
            || opened.mode() != metadata.mode()
            || opened.uid() != metadata.uid()
            || opened.gid() != metadata.gid()
        {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the original file changed while being inspected",
            });
        }
        match (
            recode_ffi::file_has_visible_xattrs(&file),
            recode_ffi::file_has_acls(&file),
        ) {
            (Ok(false), Ok(false)) => {}
            (Ok(true), _) | (_, Ok(true)) => {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "visible extended attributes or ACLs are unsupported",
                });
            }
            (Err(_), _) | (_, Err(_)) => {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "cannot verify extended attributes",
                });
            }
        }
        let mut current = Vec::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut current)
            .map_err(|_| HandoffError::Conflict {
                path: change.path.clone(),
                reason: "cannot read the original file",
            })?;
        if current.len() as u64 > MAX_FILE_BYTES {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the original file exceeds the size limit",
            });
        }
        if &current != expected {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the original file has changed since the snapshot",
            });
        }
        #[cfg(unix)]
        return Ok(Some(ExistingMetadata {
            mode: metadata.permissions().mode() & 0o777,
            uid: metadata.uid(),
            gid: metadata.gid(),
            device: metadata.dev(),
            inode: metadata.ino(),
        }));
        #[cfg(not(unix))]
        return Err(invalid("handoff requires Unix-style metadata"));
    }
    Err(invalid("empty project path"))
}
