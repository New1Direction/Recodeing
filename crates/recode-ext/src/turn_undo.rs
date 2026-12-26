//! Per-turn content-addressed file & `RecodeDB` (`.recode/app-db.json`) undo/redo engine.
//!
//! Snapshots tracked and untracked project files (up to 1,500 files, `<= 512 KiB` each, `<= 16 MiB`
//! total) before each live agent turn and writes a compact delta entry under the user's Recodeing
//! data directory (`<data_dir>/undo/<project_hash>/`) whenever at least one file or
//! `.recode/app-db.json` changed — keeping `git status` 100% clean and working even in non-Git
//! `~/RecodeingApps/` folders.
//!
//! A file that a look at the project did not capture is remembered by name. It is never taken for
//! created or deleted by a turn, so undo and redo never delete it. Undo and redo write nothing at all
//! when one of the entry's files was changed since, and put back what they wrote when a write fails.
//!
//! [`rewind`] takes back every turn since a message at once.
//!
//! # Limits
//!
//! - A change to a file that was over a limit before or after the turn is not recorded. Undo does not
//!   mention it; a rewind does.
//! - What somebody else changed while a turn ran counts as that turn's.
//! - Each file is replaced in one step, but one after the other: a crash in between leaves some
//!   restored and some not. The entry is then still there and can be undone again.
//! - Symlinks are not recorded, nor a change of a file's mode alone.

use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

mod rewind;
mod write;
pub use rewind::{RewoundFiles, Since, files_since, rewind_files};
use write::{Change, State, apply};

const MAX_WORKSPACE_FILES: usize = 1500;
const MAX_SINGLE_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
const MAX_UNDO_ENTRIES: usize = 100;
/// Names of uncaptured files kept per look, so that a huge tree cannot fill the memory.
const MAX_KNOWN_NAMES: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFileDelta {
    pub path: String,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
    /// The file's permissions, where they are known. Used when the file has to be made again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_mode: Option<u32>,
}

impl TurnFileDelta {
    fn before(&self) -> State {
        State::new(&self.before_blob, self.before_mode)
    }

    fn after(&self) -> State {
        State::new(&self.after_blob, self.after_mode)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoEntry {
    pub id: String,
    pub created_ms: u64,
    pub label: String,
    pub files: Vec<TurnFileDelta>,
    pub touches_app_db: bool,
    /// The message that began the turn. `None` in entries of version 1.29.1 and earlier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// For a rewind: the turns it took back, oldest first. Redoing it brings them back as they were.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<TurnUndoEntry>,
}

/// Files that a turn changed and that were not captured, so nothing can bring them back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Missed {
    message: Option<String>,
    created_ms: u64,
    files: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TurnUndoJournal {
    #[serde(default)]
    undo_stack: Vec<TurnUndoEntry>,
    #[serde(default)]
    redo_stack: Vec<TurnUndoEntry>,
    #[serde(default)]
    missed: Vec<Missed>,
    /// When the newest entry was made that is no longer kept. Before that, nothing is certain.
    #[serde(default)]
    dropped_ms: u64,
}

impl TurnUndoJournal {
    /// A name no entry has. Two turns can end in the same millisecond.
    fn free_id(&self, ts: u64) -> String {
        let taken = |id: &String| self.undo_stack.iter().any(|entry| entry.id == *id);
        let ids = (ts..).map(|ts| format!("turn-{ts}"));
        ids.into_iter().find(|id| !taken(id)).unwrap_or_default()
    }

    fn push_undo(&mut self, entry: TurnUndoEntry) {
        self.undo_stack.push(entry);
        let excess = self.undo_stack.len().saturating_sub(MAX_UNDO_ENTRIES);
        for dropped in self.undo_stack.drain(..excess) {
            self.dropped_ms = self.dropped_ms.max(dropped.created_ms);
        }
    }

    fn push_redo(&mut self, entry: TurnUndoEntry) {
        self.redo_stack.push(entry);
        let excess = self.redo_stack.len().saturating_sub(MAX_UNDO_ENTRIES);
        self.redo_stack.drain(..excess);
    }

    fn push_missed(&mut self, missed: Missed) {
        self.missed.push(missed);
        let excess = self.missed.len().saturating_sub(MAX_UNDO_ENTRIES);
        self.missed.drain(..excess);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoOutcome {
    pub id: String,
    pub label: String,
    pub files_changed: Vec<String>,
    pub touches_app_db: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoStatus {
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_entries: Vec<TurnUndoEntry>,
    pub redo_entries: Vec<TurnUndoEntry>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

pub fn default_undo_base_dir(data_dir: Option<&Path>) -> Option<PathBuf> {
    match data_dir {
        Some(d) => Some(d.join("undo")),
        None => Dirs::from_env().ok().map(|d| d.data.join("undo")),
    }
}

fn project_bucket_dir(base_undo_dir: &Path, project_root: &Path) -> PathBuf {
    let canonical = fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let digest = sha256_hex(canonical.to_string_lossy().as_bytes());
    base_undo_dir.join(&digest[..16])
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stat {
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

/// What one look at the project found.
#[derive(Default)]
struct Scan {
    /// Files whose content was captured: path, then digest and bytes.
    files: BTreeMap<String, (String, Vec<u8>)>,
    /// Files that are there but were not captured, because of a limit or a read error.
    uncaptured: BTreeSet<String>,
    /// Size, time and permissions of every file found, captured or not.
    stats: BTreeMap<String, Stat>,
    /// The project has more names than are kept here, or a folder could not be read. A path that is
    /// in neither list may then exist all the same.
    incomplete: bool,
}

impl Scan {
    /// Whether the file certainly was not there. Not having captured a file says nothing.
    fn lacks(&self, path: &str) -> bool {
        !self.incomplete && !self.files.contains_key(path) && !self.uncaptured.contains(path)
    }

    fn mode(&self, path: &str) -> Option<u32> {
        self.stats.get(path).and_then(|stat| stat.mode)
    }
}

fn scan_workspace_files(root: &Path) -> Scan {
    let mut scan = Scan::default();
    let mut total_bytes = 0usize;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            scan.incomplete = true;
            continue;
        };
        let mut children: Vec<_> = entries.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            if scan.uncaptured.len() >= MAX_KNOWN_NAMES {
                scan.incomplete = true;
                return scan;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let path = entry.path();
            if ft.is_dir() {
                if matches!(
                    name_str.as_ref(),
                    ".git"
                        | "target"
                        | "node_modules"
                        | ".next"
                        | "dist"
                        | ".venv"
                        | "__pycache__"
                        | ".turbo"
                        | "coverage"
                ) {
                    continue;
                }
                if name_str == ".recode" {
                    // Explicitly snapshot `.recode/app-db.json` while skipping caches/captures.
                    let app_db = path.join("app-db.json");
                    if let Ok(meta) = fs::symlink_metadata(&app_db)
                        && meta.is_file()
                    {
                        scan.stats
                            .insert(".recode/app-db.json".to_owned(), Stat::of(&meta));
                        if meta.len() <= MAX_SINGLE_FILE_BYTES
                            && let Ok(bytes) = fs::read(&app_db)
                            && total_bytes + bytes.len() <= MAX_TOTAL_SNAPSHOT_BYTES
                        {
                            total_bytes += bytes.len();
                            let hash = sha256_hex(&bytes);
                            scan.files
                                .insert(".recode/app-db.json".to_owned(), (hash, bytes));
                        } else {
                            scan.uncaptured.insert(".recode/app-db.json".to_owned());
                        }
                    }
                    continue;
                }
                stack.push(path);
            } else if ft.is_file() {
                let Ok(rel) = path.strip_prefix(root) else {
                    continue;
                };
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let meta = entry.metadata();
                if let Ok(meta) = &meta {
                    scan.stats.insert(rel_str.clone(), Stat::of(meta));
                }
                let fits = scan.files.len() < MAX_WORKSPACE_FILES
                    && meta.is_ok_and(|meta| meta.len() <= MAX_SINGLE_FILE_BYTES);
                let captured = if fits { fs::read(&path).ok() } else { None }
                    .filter(|bytes| total_bytes + bytes.len() <= MAX_TOTAL_SNAPSHOT_BYTES);
                if let Some(bytes) = captured {
                    total_bytes += bytes.len();
                    let hash = sha256_hex(&bytes);
                    scan.files.insert(rel_str, (hash, bytes));
                } else {
                    scan.uncaptured.insert(rel_str);
                }
            }
        }
    }
    scan
}

fn load_journal(bucket: &Path) -> TurnUndoJournal {
    let file = bucket.join("journal.json");
    fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_journal(bucket: &Path, journal: &TurnUndoJournal) -> Result<(), String> {
    create_private_dir(bucket).map_err(|e| format!("cannot create undo dir: {e}"))?;
    let body = serde_json::to_vec_pretty(journal).map_err(|e| e.to_string())?;
    let tmp = bucket.join(format!("journal.json.tmp.{}", std::process::id()));
    fs::write(&tmp, body).map_err(|e| format!("cannot write undo journal: {e}"))?;
    fs::rename(&tmp, bucket.join("journal.json"))
        .map_err(|e| format!("cannot commit undo journal: {e}"))
}

fn write_blob(blobs_dir: &Path, hash: &str, bytes: &[u8]) -> Result<(), String> {
    let dest = blobs_dir.join(format!("{hash}.blob"));
    if dest.is_file() {
        return Ok(());
    }
    create_private_dir(blobs_dir).map_err(|e| format!("cannot create blobs dir: {e}"))?;
    let tmp = blobs_dir.join(format!("{hash}.tmp.{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("cannot write undo blob: {e}"))?;
    let _ = fs::rename(&tmp, &dest);
    Ok(())
}

fn read_blob(blobs_dir: &Path, hash: &str) -> Result<Vec<u8>, String> {
    if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid blob digest".into());
    }
    let bytes = fs::read(blobs_dir.join(format!("{hash}.blob")))
        .map_err(|e| format!("missing undo snapshot blob `{hash}`: {e}"))?;
    // A power cut can leave a file that has its name and not its content.
    if sha256_hex(&bytes) != hash {
        return Err(format!("undo snapshot blob `{hash}` is damaged"));
    }
    Ok(bytes)
}

fn safe_project_target(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if p.is_absolute() || rel.trim().is_empty() {
        return Err(format!("invalid undo path `{rel}`"));
    }
    let mut out = root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                if seg == ".git" {
                    return Err("refusing `.git` path in undo".into());
                }
                out.push(seg);
                // No captured file was behind a link, so a link here was put there since. Following
                // it would write outside the project.
                if fs::symlink_metadata(&out).is_ok_and(|meta| meta.file_type().is_symlink()) {
                    return Err(format!("refusing to write through a symlink for `{rel}`"));
                }
            }
            Component::CurDir => {}
            _ => return Err(format!("parent traversal refused in `{rel}`")),
        }
    }
    Ok(out)
}

fn apply_entry_direction(
    root: &Path,
    blobs_dir: &Path,
    entry: &TurnUndoEntry,
    use_before: bool,
) -> Result<TurnUndoOutcome, String> {
    let change = |delta: &TurnFileDelta| {
        let (before, after) = (delta.before(), delta.after());
        let (target, expected) = if use_before {
            (before, after)
        } else {
            (after, before)
        };
        Change {
            path: delta.path.clone(),
            target,
            expected,
        }
    };
    let changes: Vec<Change> = entry.files.iter().map(change).collect();
    let done = if use_before { "undone" } else { "redone" };
    apply(root, blobs_dir, &changes, done)?;
    Ok(TurnUndoOutcome {
        id: entry.id.clone(),
        label: entry.label.clone(),
        files_changed: changes.into_iter().map(|change| change.path).collect(),
        touches_app_db: entry.touches_app_db,
    })
}

/// RAII turn guard that records a new undo checkpoint when dropped if any workspace file or
/// `.recode/app-db.json` changed during the turn.
pub struct TurnUndoGuard {
    project_root: PathBuf,
    bucket_dir: PathBuf,
    label: String,
    message: Option<String>,
    before: Scan,
}

impl TurnUndoGuard {
    pub fn capture(project_root: &Path, base_undo_dir: &Path, label: &str) -> Self {
        let clipped_label: String = label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(80)
            .collect();
        Self {
            project_root: project_root.to_path_buf(),
            bucket_dir: project_bucket_dir(base_undo_dir, project_root),
            label: if clipped_label.is_empty() {
                "Agent turn".to_owned()
            } else {
                clipped_label
            },
            message: None,
            before: scan_workspace_files(project_root),
        }
    }

    pub fn capture_for_project(project_root: &Path, label: &str) -> Option<Self> {
        let base = default_undo_base_dir(None)?;
        Some(Self::capture(project_root, &base, label))
    }

    /// Remember the message that began the turn, so that a rewind to it finds the turn.
    #[must_use]
    pub fn for_message(mut self, message: &str) -> Self {
        self.message = Some(message.to_owned());
        self
    }

    /// Files that changed during the turn while one of the two looks did not capture them.
    fn missed(&self, after: &Scan) -> Vec<String> {
        let names = self.before.uncaptured.union(&after.uncaptured);
        let same = |name: &&String| {
            let looks = [&self.before, after].map(|scan| scan.stats.get(*name));
            // One that a look cannot have seen is not known to be new or gone.
            looks[0] == looks[1]
                || (looks.contains(&None) && (self.before.incomplete || after.incomplete))
        };
        names.filter(|name| !same(name)).cloned().collect()
    }

    fn finalize(&mut self) {
        let after = scan_workspace_files(&self.project_root);
        let blobs_dir = self.bucket_dir.join("blobs");
        let mut deltas = Vec::new();
        let mut touches_app_db = false;

        for (path, (before_hash, before_bytes)) in &self.before.files {
            match after.files.get(path) {
                Some((after_hash, after_bytes)) if after_hash != before_hash => {
                    if write_blob(&blobs_dir, before_hash, before_bytes).is_err()
                        || write_blob(&blobs_dir, after_hash, after_bytes).is_err()
                    {
                        continue;
                    }
                    if path == ".recode/app-db.json" {
                        touches_app_db = true;
                    }
                    deltas.push(TurnFileDelta {
                        path: path.clone(),
                        before_blob: Some(before_hash.clone()),
                        after_blob: Some(after_hash.clone()),
                        before_mode: self.before.mode(path),
                        after_mode: after.mode(path),
                    });
                }
                // Gone from this look because it grew past a limit is not deleted.
                None if after.lacks(path) => {
                    if write_blob(&blobs_dir, before_hash, before_bytes).is_err() {
                        continue;
                    }
                    if path == ".recode/app-db.json" {
                        touches_app_db = true;
                    }
                    deltas.push(TurnFileDelta {
                        path: path.clone(),
                        before_blob: Some(before_hash.clone()),
                        after_blob: None,
                        before_mode: self.before.mode(path),
                        after_mode: None,
                    });
                }
                _ => {}
            }
        }

        for (path, (after_hash, after_bytes)) in &after.files {
            // New to this look because it now fits a limit is not created: undo would delete it.
            if self.before.lacks(path) {
                if write_blob(&blobs_dir, after_hash, after_bytes).is_err() {
                    continue;
                }
                if path == ".recode/app-db.json" {
                    touches_app_db = true;
                }
                deltas.push(TurnFileDelta {
                    path: path.clone(),
                    before_blob: None,
                    after_blob: Some(after_hash.clone()),
                    before_mode: None,
                    after_mode: after.mode(path),
                });
            }
        }

        let missed = self.missed(&after);
        if deltas.is_empty() && missed.is_empty() {
            return;
        }
        deltas.sort_by(|a, b| a.path.cmp(&b.path));

        let mut journal = load_journal(&self.bucket_dir);
        let ts = now_ms();
        if !missed.is_empty() {
            journal.push_missed(Missed {
                message: self.message.clone(),
                created_ms: ts,
                files: missed,
            });
        }
        if !deltas.is_empty() {
            journal.push_undo(TurnUndoEntry {
                id: journal.free_id(ts),
                created_ms: ts,
                label: self.label.clone(),
                files: deltas,
                touches_app_db,
                message: self.message.clone(),
                turns: Vec::new(),
            });
            journal.redo_stack.clear();
        }
        let _ = save_journal(&self.bucket_dir, &journal);
    }
}

impl Drop for TurnUndoGuard {
    fn drop(&mut self) {
        self.finalize();
    }
}

pub fn status(project_root: &Path, data_dir: Option<&Path>) -> TurnUndoStatus {
    let Some(base) = default_undo_base_dir(data_dir) else {
        return TurnUndoStatus {
            can_undo: false,
            can_redo: false,
            undo_entries: Vec::new(),
            redo_entries: Vec::new(),
        };
    };
    status_with_base(project_root, &base)
}

pub fn status_with_base(project_root: &Path, base_undo_dir: &Path) -> TurnUndoStatus {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let journal = load_journal(&bucket);
    TurnUndoStatus {
        can_undo: !journal.undo_stack.is_empty(),
        can_redo: !journal.redo_stack.is_empty(),
        undo_entries: journal.undo_stack,
        redo_entries: journal.redo_stack,
    }
}

pub fn undo_latest(
    project_root: &Path,
    data_dir: Option<&Path>,
    specific_id: Option<&str>,
) -> Result<TurnUndoOutcome, String> {
    let base = default_undo_base_dir(data_dir)
        .ok_or_else(|| "cannot resolve Recodeing data dir".to_owned())?;
    undo_with_base(project_root, &base, specific_id)
}

pub fn undo_with_base(
    project_root: &Path,
    base_undo_dir: &Path,
    specific_id: Option<&str>,
) -> Result<TurnUndoOutcome, String> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let blobs_dir = bucket.join("blobs");
    let mut journal = load_journal(&bucket);
    let entry = match specific_id.filter(|s| !s.trim().is_empty()) {
        Some(wanted) => {
            let pos = journal
                .undo_stack
                .iter()
                .rposition(|e| e.id == wanted)
                .ok_or_else(|| format!("no undo checkpoint `{wanted}` found"))?;
            journal.undo_stack.remove(pos)
        }
        None => journal
            .undo_stack
            .pop()
            .ok_or_else(|| "Nothing to undo in this project yet.".to_owned())?,
    };
    let outcome = apply_entry_direction(project_root, &blobs_dir, &entry, true)?;
    journal.push_redo(entry);
    save_journal(&bucket, &journal)?;
    Ok(outcome)
}

pub fn redo_latest(
    project_root: &Path,
    data_dir: Option<&Path>,
) -> Result<TurnUndoOutcome, String> {
    let base = default_undo_base_dir(data_dir)
        .ok_or_else(|| "cannot resolve Recodeing data dir".to_owned())?;
    redo_with_base(project_root, &base)
}

pub fn redo_with_base(
    project_root: &Path,
    base_undo_dir: &Path,
) -> Result<TurnUndoOutcome, String> {
    let bucket = project_bucket_dir(base_undo_dir, project_root);
    let blobs_dir = bucket.join("blobs");
    let mut journal = load_journal(&bucket);
    let entry = journal
        .redo_stack
        .pop()
        .ok_or_else(|| "Nothing to redo in this project.".to_owned())?;
    let outcome = apply_entry_direction(project_root, &blobs_dir, &entry, false)?;
    if entry.turns.is_empty() {
        journal.push_undo(entry);
    } else {
        entry
            .turns
            .into_iter()
            .for_each(|turn| journal.push_undo(turn));
    }
    save_journal(&bucket, &journal)?;
    Ok(outcome)
}

#[cfg(test)]
mod tests;
