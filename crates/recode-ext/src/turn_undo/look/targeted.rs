//! On-demand pre-edit and post-turn capture for files outside the bounded workspace snapshot.

use super::super::{TurnFileDelta, sha256_hex, write_blob};
use super::{
    Captured, MAX_SINGLE_FILE_BYTES, MAX_TOTAL_SNAPSHOT_BYTES, Scan, Stat, read_into_scratch,
};
use crate::spelling::{Listed, number};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// What the calls of a turn named before they ran.
#[derive(Clone, Default)]
pub(in crate::turn_undo) struct Named {
    /// How these files were. A look at the project that captured one is not repeated here.
    pub(super) files: BTreeMap<String, PreEdit>,
    /// Of `files`, how many bytes.
    bytes: usize,
    /// Files of which no copy could be made: too large, too many, or a link.
    uncopied: BTreeMap<String, Option<Stat>>,
}

impl Named {
    /// `rel` is about to be changed. Only the first time counts, because then it is as before the turn.
    pub(in crate::turn_undo) fn add(&mut self, root: &Path, rel: String, before: &Scan) {
        let is_known = before.content(&rel).is_some()
            || self.files.contains_key(&rel)
            || self.uncopied.contains_key(&rel);
        if is_known {
            return;
        }
        if let Some(name) = before.other_spelling(&mut Listed::of(root), root, &rel) {
            self.files.insert(rel, PreEdit::Missing);
            return self.add(root, name, before);
        }
        let room = MAX_TARGETED_BYTES.saturating_sub(self.bytes);
        let copy = match self.files.len() < MAX_TARGETED_FILES {
            true => capture_pre_edit(root, &rel, room),
            false => None,
        };
        if let Some((copy, bytes)) = copy {
            self.bytes = self.bytes.saturating_add(bytes);
            self.files.insert(rel, copy);
        } else {
            self.uncopied.insert(rel.clone(), stat_now(root, &rel));
        }
    }

    /// What was in the file before a call that named it.
    pub(in crate::turn_undo) fn content(&self, rel: &str) -> Option<&Captured> {
        match self.files.get(rel)? {
            PreEdit::Missing => None,
            PreEdit::File(_, bytes) => Some(bytes),
        }
    }

    /// Files without a copy that are not as they were.
    fn changed_without_a_copy(&self, root: &Path) -> impl Iterator<Item = String> {
        let changed = |(rel, was): &(&String, &Option<Stat>)| stat_now(root, rel) != **was;
        let names: Vec<String> = self
            .uncopied
            .iter()
            .filter(changed)
            .map(|(rel, _)| rel.clone())
            .collect();
        names.into_iter()
    }
}

fn stat_now(root: &Path, rel: &str) -> Option<Stat> {
    Some(Stat::of(&fs::symlink_metadata(root.join(rel)).ok()?))
}

/// Pre-edit snapshot of a single file captured on demand when a tool is about to touch a path
/// outside the eager 1,500-file / 16 MiB scan.
#[derive(Clone)]
pub(super) enum PreEdit {
    /// The file did not exist before the edit.
    Missing,
    /// The regular file existed with `stat` and `bytes` (`<= MAX_SINGLE_FILE_BYTES`).
    File(Stat, Captured),
}

const MAX_TARGETED_FILES: usize = 256;
pub(super) const MAX_TARGETED_BYTES: usize = MAX_TOTAL_SNAPSHOT_BYTES;

/// Normalizes a project-relative (or `root`-prefixed absolute) path into a clean slashed relative
/// path, rejecting `.git`, parent traversal (`..`), and paths outside `root`.
pub(in crate::turn_undo) fn normalize_targeted_rel(root: &Path, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let rel = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s == ".git" {
                    return None;
                }
                parts.push(s);
            }
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Checks every path prefix under `root` via `symlink_metadata`, returning the resolved full path
/// only when no existing prefix (nor the leaf itself) is a symlink.
fn safe_no_symlink_target(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for seg in rel.split('/') {
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => return None,
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(cur)
}

/// Captures a single file's pre-edit state from disk if it is missing or a regular file within
/// `MAX_SINGLE_FILE_BYTES` and `room` bytes remain. Returns `None` for symlinks, directories,
/// oversized files, or I/O failures (leaving them uncaptured so undo reports them as missed).
pub(super) fn capture_pre_edit(root: &Path, rel: &str, room: usize) -> Option<(PreEdit, usize)> {
    let full = safe_no_symlink_target(root, rel)?;
    let limit = room.min(MAX_SINGLE_FILE_BYTES as usize);
    match fs::symlink_metadata(&full) {
        Err(err) if err.kind() == ErrorKind::NotFound => Some((PreEdit::Missing, 0)),
        Ok(meta) if meta.file_type().is_file() && meta.len() <= limit as u64 => {
            let mut scratch = Vec::new();
            let bytes = read_into_scratch(&full, meta.len(), limit, &mut scratch)?;
            Some((
                PreEdit::File(Stat::of(&meta), Arc::from(bytes)),
                bytes.len(),
            ))
        }
        _ => None,
    }
}

impl Scan {
    /// The name by which the folders list the file `rel`, when that is another one. By `rel` there is none then, although the
    /// disk finds it.
    fn other_spelling(&self, listed: &mut Listed<'_>, root: &Path, rel: &str) -> Option<String> {
        // Without reading a folder: what this look found has the name that it is listed by, and most others are new files.
        if self.names.contains_key(rel) {
            return None;
        }
        number(&root.join(rel))?;
        let name = listed.name_of(Path::new(rel))?;
        let name = name.to_str()?;
        (name != rel).then(|| name.to_owned())
    }

    /// Captures a single targeted path into this post-turn scan when it was not captured by the
    /// bounded workspace walk (e.g., beyond `MAX_WORKSPACE_FILES`), reusing `scratch`.
    pub(super) fn capture_targeted(&mut self, root: &Path, rel: &str, scratch: &mut Vec<u8>) {
        if self.content(rel).is_some() {
            return;
        }
        let Some(full) = safe_no_symlink_target(root, rel) else {
            // Symlink or unreadable path: mark uncaptured so it is reported as missed.
            let name: Arc<str> = rel.into();
            self.note(name, None, None);
            return;
        };
        match fs::symlink_metadata(&full) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                self.names.remove(rel);
            }
            Ok(meta) if meta.file_type().is_file() && meta.len() <= MAX_SINGLE_FILE_BYTES => {
                let stat = Stat::of(&meta);
                if let Some(bytes) =
                    read_into_scratch(&full, meta.len(), MAX_SINGLE_FILE_BYTES as usize, scratch)
                {
                    let name: Arc<str> = rel.into();
                    let seen = self.names.entry(name).or_default();
                    seen.stat = Some(stat);
                    seen.content = Some(Arc::from(bytes));
                    seen.is_uncaptured = false;
                } else {
                    let name: Arc<str> = rel.into();
                    self.note(name, Some(stat), None);
                }
            }
            Ok(meta) => {
                let name: Arc<str> = rel.into();
                self.note(name, Some(Stat::of(&meta)), None);
            }
            Err(_) => {
                let name: Arc<str> = rel.into();
                self.note(name, None, None);
            }
        }
    }

    /// Computes `(deltas, missed)` between `self` (plus the copies of `named` files)
    /// and `after`, persisting `before` blobs to `before_blobs` and `after` blobs to `after_blobs`.
    pub(in crate::turn_undo) fn diff_with_targeted(
        &self,
        named: &Named,
        after: &mut Scan,
        root: &Path,
        before_blobs: &Path,
        after_blobs: &Path,
    ) -> (Vec<TurnFileDelta>, Vec<String>) {
        let mut scratch = Vec::new();
        let targeted = &named.files;
        let mut listed = Listed::of(root);
        for rel in targeted.keys() {
            if after.other_spelling(&mut listed, root, rel).is_none() {
                after.capture_targeted(root, rel, &mut scratch);
            }
        }
        let kept = |delta: &TurnFileDelta| {
            let (path, before, now) = (&delta.path, &delta.before_blob, &delta.after_blob);
            after.keep(path, now.as_deref(), after_blobs);
            self.keep(path, before.as_deref(), before_blobs)
        };
        let (mut deltas, lost): (Vec<_>, Vec<_>) = self
            .changes(after)
            .into_iter()
            .filter(|delta| !targeted.contains_key(&delta.path))
            .partition(kept);
        let mut missed: BTreeSet<String> = self
            .missed(after)
            .into_iter()
            .filter(|name| !targeted.contains_key(name))
            .collect();
        missed.extend(lost.into_iter().map(|delta| delta.path));
        missed.extend(named.changed_without_a_copy(root));

        for (rel, pre) in targeted {
            if after.is_uncaptured(rel) {
                missed.insert(rel.clone());
                continue;
            }
            let (before_bytes, before_mode) = match pre {
                PreEdit::Missing => (None, None),
                PreEdit::File(stat, bytes) => (Some(bytes), stat.mode),
            };
            let after_bytes = after.content(rel);
            let after_mode = after.mode(rel);
            if before_bytes == after_bytes {
                continue;
            }
            let before_blob = before_bytes.map(|b| sha256_hex(b));
            let after_blob = after_bytes.map(|b| sha256_hex(b));
            if let (Some(bytes), Some(hash)) = (after_bytes, after_blob.as_deref()) {
                let _ = write_blob(after_blobs, hash, bytes);
            }
            let before_ok = match (before_bytes, before_blob.as_deref()) {
                (Some(bytes), Some(hash)) => write_blob(before_blobs, hash, bytes).is_ok(),
                _ => true,
            };
            if before_ok {
                deltas.push(TurnFileDelta {
                    path: rel.clone(),
                    before_blob,
                    after_blob,
                    before_mode,
                    after_mode,
                });
            } else {
                missed.insert(rel.clone());
            }
        }
        deltas.sort_by(|a, b| a.path.cmp(&b.path));
        (deltas, missed.into_iter().collect())
    }
}
