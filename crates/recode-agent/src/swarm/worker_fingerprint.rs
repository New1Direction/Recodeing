//! Cryptographic snapshot fingerprinting for local read-only workers.

use super::workers::WorkerError;
use super::{restricted_path, snapshot};
use ignore::WalkBuilder;
use recode_gate::GuardedSet;
use serde::Serialize;
use std::collections::HashMap;
use std::fs::{File, Metadata, Permissions};
use std::path::{Component, Path};
use std::time::{Duration, Instant};

const MAX_SNAPSHOT_ENTRIES: usize = snapshot::MAX_WORKER_ENTRIES;
const MAX_SNAPSHOT_FILES: usize = snapshot::MAX_WORKER_FILES;
const MAX_SNAPSHOT_BYTES: usize = snapshot::MAX_WORKER_TOTAL_BYTES as usize;
const SNAPSHOT_DEADLINE: Duration = snapshot::WORKER_DEADLINE;

#[derive(Serialize)]
struct FileFingerprint<'a> {
    path: &'a str,
    kind: &'static str,
    mode: u32,
    sha256: Option<String>,
}

#[cfg(unix)]
fn fingerprint_mode(permissions: &Permissions) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    permissions.mode() & 0o7777
}

#[cfg(not(unix))]
fn fingerprint_mode(_permissions: &Permissions) -> u32 {
    0
}

#[cfg(unix)]
pub(super) fn root_still_matches(path: &Path, opened: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|current| {
        current.is_dir()
            && !current.file_type().is_symlink()
            && current.dev() == opened.dev()
            && current.ino() == opened.ino()
            && current.mode() == opened.mode()
    })
}

#[cfg(not(unix))]
pub(super) fn root_still_matches(path: &Path, _opened: &Metadata) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|current| current.is_dir() && !current.file_type().is_symlink())
}

/// Open a relative directory one component at a time without following links.
pub(super) fn open_directory_beneath(root: &File, relative: &Path) -> Result<File, WorkerError> {
    if snapshot::safe_relative(relative).is_none() {
        return Err(WorkerError::Snapshot("unsupported snapshot path".into()));
    }
    let mut directory = root
        .try_clone()
        .map_err(|_| WorkerError::Snapshot("cannot open snapshot directory".into()))?;
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(WorkerError::Snapshot("unsupported snapshot path".into()));
        };
        directory = recode_ffi::open_child_directory(&directory, name)
            .map_err(|_| WorkerError::Snapshot("cannot open snapshot directory".into()))?;
    }
    Ok(directory)
}

/// Hash only bounded paths and UTF-8 contents that passed credential scanning.
pub(super) fn fingerprint(
    root: &Path,
    guard: &GuardedSet,
    verified_hashes: Option<&HashMap<String, [u8; 32]>>,
) -> Result<(String, HashMap<String, [u8; 32]>), WorkerError> {
    let start = Instant::now();
    let normalizer = recode_gate::paths::PathNormalizer::new(root);
    let root_file = recode_ffi::open_directory(root)
        .map_err(|_| WorkerError::Snapshot("cannot open the snapshot root".into()))?;
    let root_metadata = root_file
        .metadata()
        .map_err(|_| WorkerError::Snapshot("cannot inspect the snapshot root".into()))?;
    if !root_metadata.is_dir() || !root_still_matches(root, &root_metadata) {
        return Err(WorkerError::Snapshot(
            "snapshot root changed or is not a directory".into(),
        ));
    }
    let root_mode = fingerprint_mode(&root_metadata.permissions());
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(false)
        .follow_links(false)
        .max_depth(Some(33))
        .sort_by_file_path(|a, b| a.cmp(b));
    let mut entries = vec![(".".to_string(), "directory", root_mode, None)];
    let mut file_hashes = HashMap::new();
    let mut bytes_total = 0usize;
    let mut file_count = 0usize;
    for item in walk.build() {
        if start.elapsed() >= SNAPSHOT_DEADLINE {
            return Err(WorkerError::Snapshot(
                "fingerprinting exceeded 20 seconds".into(),
            ));
        }
        let entry =
            item.map_err(|_| WorkerError::Snapshot("cannot enumerate the snapshot".into()))?;
        if entry.depth() == 0 {
            continue;
        }
        if entries.len() >= MAX_SNAPSHOT_ENTRIES || entry.depth() > 32 {
            return Err(WorkerError::Snapshot(
                "snapshot entry or depth limit exceeded".into(),
            ));
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| WorkerError::Snapshot("snapshot path escaped".into()))?;
        let name = snapshot::safe_relative(relative)
            .ok_or_else(|| WorkerError::Snapshot("unsupported snapshot path".into()))?;
        if restricted_path(relative) || guard.check(&normalizer.normalize(entry.path())).is_some() {
            return Err(WorkerError::Snapshot(
                "snapshot contains a protected path".into(),
            ));
        }
        let kind = entry
            .file_type()
            .ok_or_else(|| WorkerError::Snapshot("cannot inspect snapshot entry".into()))?;
        if kind.is_dir() {
            let directory = open_directory_beneath(&root_file, relative)?;
            let metadata = directory
                .metadata()
                .map_err(|_| WorkerError::Snapshot("cannot inspect snapshot directory".into()))?;
            if !metadata.is_dir() {
                return Err(WorkerError::Snapshot(
                    "snapshot entry is not a directory".into(),
                ));
            }
            entries.push((
                name,
                "directory",
                fingerprint_mode(&metadata.permissions()),
                None,
            ));
        } else if kind.is_file() {
            file_count += 1;
            if file_count > MAX_SNAPSHOT_FILES {
                return Err(WorkerError::Snapshot("snapshot file limit exceeded".into()));
            }
            let (bytes, permissions) =
                snapshot::read_worker_file(&root_file, relative).map_err(WorkerError::Snapshot)?;
            bytes_total = bytes_total
                .checked_add(bytes.len())
                .ok_or_else(|| WorkerError::Snapshot("snapshot size overflow".into()))?;
            if bytes_total > MAX_SNAPSHOT_BYTES {
                return Err(WorkerError::Snapshot(
                    "snapshot size or text limit exceeded".into(),
                ));
            }
            let digest = recode_ffi::sha256(&bytes);
            let already_verified =
                verified_hashes.is_some_and(|map| map.get(&name) == Some(&digest));
            if !already_verified {
                if bytes.contains(&0) {
                    return Err(WorkerError::Snapshot(
                        "snapshot size or text limit exceeded".into(),
                    ));
                }
                let text = std::str::from_utf8(&bytes).map_err(|_| {
                    WorkerError::Snapshot("snapshot contains non-UTF-8 data".into())
                })?;
                if !recode_tape::redact::is_clean_str(text) {
                    return Err(WorkerError::Snapshot(
                        "snapshot contains credential-like text".into(),
                    ));
                }
            }
            if verified_hashes.is_none() {
                file_hashes.insert(name.clone(), digest);
            }
            entries.push((
                name,
                "file",
                fingerprint_mode(&permissions),
                Some(hex::encode(digest)),
            ));
        } else {
            return Err(WorkerError::Snapshot(
                "snapshot contains an unsupported entry".into(),
            ));
        }
    }
    if !root_still_matches(root, &root_metadata) {
        return Err(WorkerError::Snapshot(
            "snapshot root changed during fingerprinting".into(),
        ));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let manifest: Vec<_> = entries
        .iter()
        .map(|(path, kind, mode, sha256)| FileFingerprint {
            path,
            kind,
            mode: *mode,
            sha256: sha256.clone(),
        })
        .collect();
    let value = serde_json::to_value((&"recode-worker-snapshot@v1", manifest))
        .map_err(|_| WorkerError::Invalid("cannot encode snapshot"))?;
    crate::require_clean(&value).map_err(|_| {
        WorkerError::Snapshot("snapshot metadata contains credential-like text".into())
    })?;
    let bytes =
        serde_json::to_vec(&value).map_err(|_| WorkerError::Invalid("cannot encode snapshot"))?;
    Ok((hex::encode(recode_ffi::sha256(&bytes)), file_hashes))
}
