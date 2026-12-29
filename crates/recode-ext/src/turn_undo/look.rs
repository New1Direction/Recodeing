//! One look at a project: which files there are, and what is in those that are small enough to keep.
//! Two looks, before and after a turn, say what the turn changed.
//!
//! A look does not always see everything: a folder can be closed to it, or the project can have more
//! names than it keeps. It then notes which folders those are. Only what lies in them is in doubt, and
//! they are named, with a `/` at the end, beside the files of which there is no copy.
//!
//! Folders with a name that output has, such as `target`, are passed over when Git ignores them, or when
//! there is no repository to ask ([`ignored`]). The others come last, so that they take no room from the
//! rest of the project, and each is kept whole or not at all: nobody is helped by an undo that deletes
//! half of `node_modules`. Of one that is not kept the names are known, and its changes are named.

use super::{TurnFileDelta, sha256_hex, write_blob};
use ignored::Ignored;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirEntry, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

mod ignored;

pub(super) const MAX_WORKSPACE_FILES: usize = 1500;
const MAX_SINGLE_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
/// How many names of uncaptured files a look keeps, so that a huge tree cannot fill the memory.
#[derive(Clone, Copy)]
struct Limits {
    names: usize,
    /// In one folder of output, and in all of them. A build can fill one again and again.
    output_names: usize,
    all_output_names: usize,
}

const LIMITS: Limits = Limits {
    names: 100_000,
    output_names: 2_000,
    all_output_names: 10_000,
};
/// How many folders in doubt are named one by one.
const MAX_FOLDERS_IN_DOUBT: usize = 20;
/// Names of folders that mostly hold what a program can make again.
const OUTPUT: [&str; 8] = [
    "target",
    "node_modules",
    ".next",
    "dist",
    ".venv",
    "__pycache__",
    ".turbo",
    "coverage",
];
/// What of a `.recode` folder is looked at: the files that change how Recodeing works in the project, which
/// an agent can write, and the database of an app. The settings are not here, because an agent cannot
/// write them, so a change during a turn is the person's.
const OWN_FOLDERS: [&str; 7] = [
    "presets",
    "riffs",
    "rules",
    "sandboxes",
    "skills",
    "themes",
    "toolbox",
];
const OWN_FILES: [&str; 2] = ["app-db.json", "rules.md"];
/// A file saved this shortly before a look can be saved again and keep its time, because some file
/// systems count in seconds.
const SETTLED: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stat {
    size: u64,
    modified: Option<SystemTime>,
    mode: Option<u32>,
}

impl Stat {
    fn of(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        let mode = Some(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777);
        #[cfg(not(unix))]
        let mode = None;
        Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            mode,
        }
    }
}

/// A file's bytes. They are hashed only when they are kept.
pub(super) type Captured = Arc<Vec<u8>>;

/// What a look found under a name.
#[derive(Default)]
struct Seen {
    stat: Option<Stat>,
    content: Option<Captured>,
    /// There is a file that was not captured, because of a limit or a read error. Links too, and files
    /// whose name cannot be written down here as it is: that can be the name of a captured one as well.
    is_uncaptured: bool,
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

pub(super) const MAX_TARGETED_FILES: usize = 256;
pub(super) const MAX_TARGETED_BYTES: usize = MAX_TOTAL_SNAPSHOT_BYTES;

/// Normalizes a project-relative (or `root`-prefixed absolute) path into a clean slashed relative
/// path, rejecting `.git`, parent traversal (`..`), and paths outside `root`.
pub(super) fn normalize_targeted_rel(root: &Path, raw: &str) -> Option<String> {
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
            std::path::Component::CurDir => {}
            std::path::Component::Normal(seg) => {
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
    match fs::symlink_metadata(&full) {
        Err(err) if err.kind() == ErrorKind::NotFound => Some((PreEdit::Missing, 0)),
        Ok(meta) if meta.file_type().is_file() && meta.len() <= MAX_SINGLE_FILE_BYTES => {
            let bytes = fs::read(&full)
                .ok()
                .filter(|b| b.len() <= MAX_SINGLE_FILE_BYTES as usize && b.len() <= room)?;
            let len = bytes.len();
            Some((PreEdit::File(Stat::of(&meta), Arc::new(bytes)), len))
        }
        _ => None,
    }
}

/// What one look at the project found.
#[derive(Default)]
pub(super) struct Scan {
    /// When the look began.
    taken: Option<SystemTime>,
    /// A later look has the same names, and not another copy of them.
    names: BTreeMap<Arc<str>, Seen>,
    /// How many of the names have a content, and how many a file that was not captured.
    captured: usize,
    uncaptured: usize,
    /// Folders that could not be read, or whose names are too many to keep. A path in one of them that
    /// has no name here may exist all the same. The project itself is the empty path.
    unseen: BTreeSet<String>,
    /// Folders with a name of output that were not looked into. The other look may have seen what is in
    /// them, because a turn can make a repository or change what is ignored.
    passed_over: BTreeSet<String>,
}

impl Scan {
    pub(super) fn content(&self, path: &str) -> Option<&Captured> {
        self.names.get(path)?.content.as_ref()
    }

    /// Captures a single targeted path into this post-turn scan when it was not captured by the
    /// bounded workspace walk (e.g., beyond `MAX_WORKSPACE_FILES`).
    pub(super) fn capture_targeted(&mut self, root: &Path, rel: &str) {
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
                if let Ok(bytes) = fs::read(&full)
                    && bytes.len() <= MAX_SINGLE_FILE_BYTES as usize
                {
                    let name: Arc<str> = rel.into();
                    let seen = self.names.entry(name).or_default();
                    seen.stat = Some(stat);
                    seen.content = Some(Arc::new(bytes));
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

    /// Computes `(deltas, missed)` between `self` (plus any on-demand `targeted` pre-edit captures)
    /// and `after`, persisting `before` blobs to `before_blobs` and `after` blobs to `after_blobs`.
    pub(super) fn diff_with_targeted(
        &self,
        targeted: &BTreeMap<String, PreEdit>,
        after: &mut Scan,
        root: &Path,
        before_blobs: &Path,
        after_blobs: &Path,
    ) -> (Vec<TurnFileDelta>, Vec<String>) {
        for rel in targeted.keys() {
            after.capture_targeted(root, rel);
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

    fn stat(&self, path: &str) -> Option<Stat> {
        self.names.get(path)?.stat
    }

    fn is_uncaptured(&self, path: &str) -> bool {
        self.names.get(path).is_some_and(|seen| seen.is_uncaptured)
    }

    /// The names of which `is_wanted` holds, in order.
    fn names(&self, is_wanted: fn(&Seen) -> bool) -> impl Iterator<Item = &str> {
        let wanted = self.names.iter().filter(move |(_, seen)| is_wanted(seen));
        wanted.map(|(name, _)| &**name)
    }

    /// Notes that a file with this name is there, and what is in it when that was captured.
    fn note(&mut self, name: Arc<str>, stat: Option<Stat>, content: Option<Captured>) {
        let seen = self.names.entry(name).or_default();
        seen.stat = stat.or(seen.stat);
        if content.is_some() {
            self.captured += usize::from(seen.content.is_none());
            seen.content = content;
        } else {
            self.uncaptured += usize::from(!seen.is_uncaptured);
            seen.is_uncaptured = true;
        }
    }

    /// Whether the file certainly was not there. Not having captured a file says nothing, and neither does
    /// a link in the place of its folder.
    fn lacks(&self, path: &str) -> bool {
        let mut up = Path::new(path).ancestors();
        self.content(path).is_none()
            && !self.is_unseen(path)
            && !up.any(|up| self.is_uncaptured(&slashed(up)))
    }

    /// Whether `path` lies in a folder that this look did not see or passed over.
    fn is_unseen(&self, path: &str) -> bool {
        let folders = Path::new(path).ancestors().skip(1).map(slashed);
        [&self.unseen, &self.passed_over]
            .iter()
            .filter(|not_seen| !not_seen.is_empty())
            .any(|not_seen| folders.clone().any(|up| not_seen.contains(&up)))
    }

    fn mode(&self, path: &str) -> Option<u32> {
        self.stat(path)?.mode
    }

    /// What this look captured of a file, unless it was written since. `now` is its size and time.
    fn unwritten(&self, path: &str, now: Stat) -> Option<&Captured> {
        let age = self.taken?.duration_since(now.modified?).ok()?;
        let same = age > SETTLED && self.stat(path) == Some(now);
        self.content(path).filter(|_| same)
    }

    /// Keep the content of `path`, which has the digest `hash`, in `blobs`, when this look captured one.
    pub(super) fn keep(&self, path: &str, hash: Option<&str>, blobs: &Path) -> bool {
        let captured = self.content(path).zip(hash);
        captured.is_none_or(|(bytes, hash)| write_blob(blobs, hash, bytes).is_ok())
    }

    /// Files that changed until the look `after` while one of the two did not capture them.
    pub(super) fn missed(&self, after: &Scan) -> Vec<String> {
        let changed = |name: &str| {
            let [before, now] = [self, after].map(|scan| scan.stat(name));
            // One that a look cannot have seen is not known to be new or gone.
            let is_known = [(before, self), (now, after)]
                .iter()
                .all(|(stat, scan)| stat.is_some() || !scan.is_unseen(name));
            before != now && is_known
        };
        let names = [self, after].map(|scan| scan.names(|seen| seen.is_uncaptured));
        let names = names.into_iter().flatten();
        let in_order: BTreeSet<&str> = names.filter(|name| changed(name)).collect();
        in_order.into_iter().map(str::to_owned).collect()
    }

    /// The folders of which one of the looks does not know what is in them. A long list is cut to the
    /// folders further up.
    pub(super) fn in_doubt(&self, after: &Scan) -> Vec<String> {
        let all: Vec<&str> = self
            .unseen
            .union(&after.unseen)
            .map(String::as_str)
            .collect();
        let up_to = |depth: usize| -> BTreeSet<String> {
            let cut = all.iter().map(|folder| {
                let parts: Vec<&str> = folder.split('/').take(depth).collect();
                parts.join("/")
            });
            cut.collect()
        };
        let deepest = all.iter().map(|folder| folder.split('/').count()).max();
        let mut shown = (0..=deepest.unwrap_or(0)).rev().map(up_to);
        let shown = shown.find(|folders| folders.len() <= MAX_FOLDERS_IN_DOUBT);
        let named = |folder: String| match folder.as_str() {
            "" => "./".to_owned(),
            _ => format!("{folder}/"),
        };
        shown.unwrap_or_default().into_iter().map(named).collect()
    }

    /// The captured files that changed until the look `after`, by path.
    pub(super) fn changes(&self, after: &Scan) -> Vec<TurnFileDelta> {
        let paths = [self, after].map(|scan| scan.names(|seen| seen.content.is_some()));
        let paths: BTreeSet<&str> = paths.into_iter().flatten().collect();
        let changed = |path: &&str| match (self.content(path), after.content(path)) {
            (Some(before), Some(now)) => before != now,
            // Gone from this look because it grew past a limit is not deleted.
            (Some(_), None) => after.lacks(path),
            // New to this look because it now fits a limit is not created: undo would delete it.
            (None, _) => self.lacks(path),
        };
        let blob = |scan: &Scan, path: &str| scan.content(path).map(|bytes| sha256_hex(bytes));
        let delta = |path: &str| TurnFileDelta {
            path: path.to_owned(),
            before_blob: blob(self, path),
            after_blob: blob(after, path),
            before_mode: self.mode(path),
            after_mode: after.mode(path),
        };
        paths.into_iter().filter(changed).map(delta).collect()
    }
}

/// The look before this one, and what it is good for.
#[derive(Clone, Copy)]
pub(super) enum Earlier<'a> {
    None,
    /// By its size and time a file was not written since, so it is not read again. For the looks while a
    /// turn goes on, of which each may miss something: the last one reads every file.
    Unwritten(&'a Scan),
    /// Every file is read. What did not change is in the memory once, for both looks.
    Compared(&'a Scan),
}

impl Earlier<'_> {
    /// `name`, in the memory only once when the earlier look has it.
    fn name(self, name: &str) -> Arc<str> {
        let known = match self {
            Self::None => None,
            Self::Unwritten(look) | Self::Compared(look) => look.names.get_key_value(name),
        };
        known.map_or_else(|| name.into(), |(name, _)| Arc::clone(name))
    }
}

/// The content of `file`, when it has no more than `room` bytes. `earlier` captured it as `name`, and `now`
/// is its size and time.
fn content(
    file: &Path,
    name: &str,
    earlier: Earlier<'_>,
    now: Stat,
    room: usize,
) -> Option<Captured> {
    if let Earlier::Unwritten(look) = earlier
        && let Some(known) = look.unwritten(name, now)
    {
        return Some(Arc::clone(known)).filter(|bytes| bytes.len() <= room);
    }
    let bytes = fs::read(file).ok().filter(|bytes| bytes.len() <= room)?;
    if let Earlier::Compared(look) = earlier
        && let Some(known) = look.content(name)
        && **known == bytes
    {
        return Some(Arc::clone(known));
    }
    Some(Arc::new(bytes))
}

pub(super) fn scan_workspace_files(root: &Path, earlier: Earlier<'_>) -> Scan {
    look(root, earlier, LIMITS)
}

fn look(root: &Path, earlier: Earlier<'_>, limits: Limits) -> Scan {
    let mut walk = Walk {
        root,
        earlier,
        scan: Scan {
            taken: Some(SystemTime::now()),
            ..Scan::default()
        },
        bytes: 0,
        ignored: Ignored::new(root),
        output: Vec::new(),
    };
    walk.project(limits.names);
    let mut left = limits.all_output_names;
    for folder in std::mem::take(&mut walk.output) {
        left -= walk.output_folder(folder, left.min(limits.output_names));
    }
    walk.scan
}

/// What a folder lists.
enum Found {
    File(PathBuf, Option<Metadata>),
    Link(PathBuf, Option<Metadata>),
    Folder(PathBuf),
    /// A folder with a name of output that is not passed over.
    Output(PathBuf),
}

/// A look that is being taken.
struct Walk<'a> {
    root: &'a Path,
    earlier: Earlier<'a>,
    scan: Scan,
    /// Of the files that were captured so far.
    bytes: usize,
    ignored: Ignored<'a>,
    /// Folders with a name of output, for when the rest of the project was looked at.
    output: Vec<PathBuf>,
}

impl Walk<'_> {
    fn project(&mut self, max_names: usize) {
        let mut folders = vec![self.root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            if self.scan.uncaptured >= max_names {
                self.unseen(&folder);
                continue;
            }
            for entry in self.entries(&folder) {
                if self.scan.uncaptured >= max_names {
                    self.unseen(&folder);
                    break;
                }
                match self.found(&entry) {
                    Some(Found::File(path, meta)) => self.file(&path, meta, true),
                    Some(Found::Link(path, meta)) => self.file(&path, meta, false),
                    Some(Found::Folder(path)) => folders.push(path),
                    Some(Found::Output(path)) => self.output.push(path),
                    None => {}
                }
            }
        }
    }

    /// Returns how many files and links there are, of which it names no more than `max_names`.
    fn output_folder(&mut self, top: PathBuf, max_names: usize) -> usize {
        let mut files = Vec::new();
        let mut folders = vec![top];
        let mut is_whole = true;
        while let Some(folder) = folders.pop() {
            if files.len() >= max_names {
                is_whole = false;
                self.unseen(&folder);
                continue;
            }
            for entry in self.entries(&folder) {
                match self.found(&entry) {
                    Some(Found::Folder(path) | Found::Output(path)) => folders.push(path),
                    Some(Found::File(..) | Found::Link(..)) if files.len() >= max_names => {
                        is_whole = false;
                        self.unseen(&folder);
                        break;
                    }
                    Some(Found::File(path, meta)) => files.push((path, meta, true)),
                    Some(Found::Link(path, meta)) => files.push((path, meta, false)),
                    None => {}
                }
            }
        }
        let sizes = files
            .iter()
            .filter_map(|(_, meta, _)| Some(meta.as_ref()?.len()));
        let bytes: u64 = sizes.filter(|size| *size <= MAX_SINGLE_FILE_BYTES).sum();
        let fits = is_whole
            && self.scan.captured + files.len() <= MAX_WORKSPACE_FILES
            && usize::try_from(bytes)
                .is_ok_and(|bytes| self.bytes + bytes <= MAX_TOTAL_SNAPSHOT_BYTES);
        let count = files.len();
        for (path, meta, is_file) in files {
            self.file(&path, meta, fits && is_file);
        }
        count
    }

    /// What is in `folder`, in order.
    fn entries(&mut self, folder: &Path) -> Vec<DirEntry> {
        let mut found = Vec::new();
        match fs::read_dir(folder) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => found.push(entry),
                        Err(_) => self.unseen(folder),
                    }
                }
            }
            // It is gone since it was listed, and its files with it.
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => self.unseen(folder),
        }
        found.sort_by_key(DirEntry::file_name);
        found
    }

    fn unseen(&mut self, folder: &Path) {
        if let Ok(folder) = folder.strip_prefix(self.root) {
            self.scan.unseen.insert(slashed(folder));
        }
    }

    /// What `entry` is, when a look has something to do with it.
    fn found(&mut self, entry: &DirEntry) -> Option<Found> {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Git's own, also the file that a worktree or a submodule has in its place.
        if name == ".git" {
            return None;
        }
        let Ok(kind) = entry.file_type() else {
            path.parent().into_iter().for_each(|up| self.unseen(up));
            return None;
        };
        // Its caches and captures are not looked at, nor its worktrees, which hold whole projects. An
        // app in a folder of the project has a folder of the same name, so each goes by its own path.
        let is_in_recode = path
            .parent()
            .is_some_and(|up| up != self.root && up.file_name().is_some_and(|up| up == ".recode"));
        if is_in_recode {
            let kept: &[&str] = if kind.is_dir() {
                &OWN_FOLDERS
            } else {
                &OWN_FILES
            };
            if kind.is_symlink() || !kept.contains(&name.as_ref()) {
                return None;
            }
        }
        // Of the link itself, which is not followed.
        let meta = || entry.metadata().ok();
        if kind.is_symlink() {
            return Some(Found::Link(path, meta()));
        }
        if kind.is_file() {
            return Some(Found::File(path, meta()));
        }
        if !kind.is_dir() {
            return None;
        }
        if !OUTPUT.contains(&name.as_ref()) {
            return Some(Found::Folder(path));
        }
        if !self.ignored.is_passed_over(&path) {
            return Some(Found::Output(path));
        }
        if let Ok(folder) = path.strip_prefix(self.root) {
            self.scan.passed_over.insert(slashed(folder));
        }
        None
    }

    /// Captures the file at `path` when it fits and `is_wanted`, or notes that it is there.
    fn file(&mut self, path: &Path, meta: Option<Metadata>, is_wanted: bool) {
        let Ok(name) = path.strip_prefix(self.root) else {
            return;
        };
        // Another file could have the name that stands for one that is no text.
        let is_wanted = is_wanted && name.to_str().is_some();
        let name = self.earlier.name(&slashed(name));
        let stat = meta.as_ref().map(Stat::of);
        let has_room = self.scan.captured < MAX_WORKSPACE_FILES;
        let small = stat.filter(|stat| stat.size <= MAX_SINGLE_FILE_BYTES);
        let room = MAX_TOTAL_SNAPSHOT_BYTES - self.bytes;
        let content = small
            .filter(|_| is_wanted && has_room)
            .and_then(|stat| content(path, &name, self.earlier, stat, room));
        self.bytes += content.as_ref().map_or(0, |bytes| bytes.len());
        self.scan.note(name, stat, content);
    }
}

/// A path in the project as it is written in the list of turns, on every system the same. A `\` parts
/// folders on Windows only. Elsewhere a name can have one.
fn slashed(path: &Path) -> String {
    let path = path.to_string_lossy();
    match cfg!(windows) {
        true => path.replace('\\', "/"),
        false => path.into_owned(),
    }
}

#[cfg(test)]
mod tests;
