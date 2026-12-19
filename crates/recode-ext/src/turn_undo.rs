//! Per-turn content-addressed file & `RecodeDB` (`.recode/app-db.json`) undo/redo engine.
//!
//! Snapshots tracked and untracked project files (up to 1,500 files, `<= 512 KiB` each, `<= 16 MiB`
//! total) before each live agent turn and writes a compact delta entry under the user's Recodeing
//! data directory (`<data_dir>/undo/<project_hash>/`) whenever at least one file or
//! `.recode/app-db.json` changed — keeping `git status` 100% clean and working even in non-Git
//! `~/RecodeingApps/` folders.

use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_WORKSPACE_FILES: usize = 1500;
const MAX_SINGLE_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
const MAX_UNDO_ENTRIES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFileDelta {
    pub path: String,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoEntry {
    pub id: String,
    pub created_ms: u64,
    pub label: String,
    pub files: Vec<TurnFileDelta>,
    pub touches_app_db: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TurnUndoJournal {
    #[serde(default)]
    undo_stack: Vec<TurnUndoEntry>,
    #[serde(default)]
    redo_stack: Vec<TurnUndoEntry>,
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

fn scan_workspace_files(root: &Path) -> BTreeMap<String, (String, Vec<u8>)> {
    let mut map = BTreeMap::new();
    let mut total_bytes = 0usize;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = entries.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            if map.len() >= MAX_WORKSPACE_FILES {
                return map;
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
                        && meta.len() <= MAX_SINGLE_FILE_BYTES
                        && let Ok(bytes) = fs::read(&app_db)
                        && total_bytes + bytes.len() <= MAX_TOTAL_SNAPSHOT_BYTES
                    {
                        total_bytes += bytes.len();
                        let hash = sha256_hex(&bytes);
                        map.insert(".recode/app-db.json".to_owned(), (hash, bytes));
                    }
                    continue;
                }
                stack.push(path);
            } else if ft.is_file() {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.len() > MAX_SINGLE_FILE_BYTES {
                    continue;
                }
                let Ok(rel) = path.strip_prefix(root) else {
                    continue;
                };
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                if total_bytes + bytes.len() > MAX_TOTAL_SNAPSHOT_BYTES {
                    continue;
                }
                total_bytes += bytes.len();
                let hash = sha256_hex(&bytes);
                map.insert(rel_str, (hash, bytes));
            }
        }
    }
    map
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
    fs::read(blobs_dir.join(format!("{hash}.blob")))
        .map_err(|e| format!("missing undo snapshot blob `{hash}`: {e}"))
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
    let mut touched = Vec::with_capacity(entry.files.len());
    for delta in &entry.files {
        let dest = safe_project_target(root, &delta.path)?;
        if let Ok(meta) = fs::symlink_metadata(&dest)
            && meta.file_type().is_symlink()
        {
            return Err(format!("refusing to overwrite symlink `{}`", delta.path));
        }
        let target_blob = if use_before {
            delta.before_blob.as_deref()
        } else {
            delta.after_blob.as_deref()
        };
        match target_blob {
            Some(hash) => {
                let bytes = read_blob(blobs_dir, hash)?;
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create folder for `{}`: {e}", delta.path))?;
                }
                fs::write(&dest, &bytes)
                    .map_err(|e| format!("cannot restore `{}`: {e}", delta.path))?;
            }
            None => {
                if dest.is_file() {
                    fs::remove_file(&dest)
                        .map_err(|e| format!("cannot remove `{}`: {e}", delta.path))?;
                }
            }
        }
        touched.push(delta.path.clone());
    }
    Ok(TurnUndoOutcome {
        id: entry.id.clone(),
        label: entry.label.clone(),
        files_changed: touched,
        touches_app_db: entry.touches_app_db,
    })
}

/// RAII turn guard that records a new undo checkpoint when dropped if any workspace file or
/// `.recode/app-db.json` changed during the turn.
pub struct TurnUndoGuard {
    project_root: PathBuf,
    bucket_dir: PathBuf,
    label: String,
    before: BTreeMap<String, (String, Vec<u8>)>,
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
            before: scan_workspace_files(project_root),
        }
    }

    pub fn capture_for_project(project_root: &Path, label: &str) -> Option<Self> {
        let base = default_undo_base_dir(None)?;
        Some(Self::capture(project_root, &base, label))
    }

    fn finalize(&mut self) {
        let after = scan_workspace_files(&self.project_root);
        let blobs_dir = self.bucket_dir.join("blobs");
        let mut deltas = Vec::new();
        let mut touches_app_db = false;

        for (path, (before_hash, before_bytes)) in &self.before {
            match after.get(path) {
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
                    });
                }
                None => {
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
                    });
                }
                _ => {}
            }
        }

        for (path, (after_hash, after_bytes)) in &after {
            if !self.before.contains_key(path) {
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
                });
            }
        }

        if deltas.is_empty() {
            return;
        }
        deltas.sort_by(|a, b| a.path.cmp(&b.path));

        let mut journal = load_journal(&self.bucket_dir);
        let ts = now_ms();
        let entry = TurnUndoEntry {
            id: format!("turn-{ts}"),
            created_ms: ts,
            label: self.label.clone(),
            files: deltas,
            touches_app_db,
        };
        journal.undo_stack.push(entry);
        if journal.undo_stack.len() > MAX_UNDO_ENTRIES {
            let excess = journal.undo_stack.len() - MAX_UNDO_ENTRIES;
            journal.undo_stack.drain(..excess);
        }
        journal.redo_stack.clear();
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
    journal.redo_stack.push(entry);
    if journal.redo_stack.len() > MAX_UNDO_ENTRIES {
        let excess = journal.redo_stack.len() - MAX_UNDO_ENTRIES;
        journal.redo_stack.drain(..excess);
    }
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
    journal.undo_stack.push(entry);
    save_journal(&bucket, &journal)?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_undo_and_redo_restore_created_modified_deleted_and_app_db_without_git() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("my-app");
        let undo_base = tmp.path().join("undo-store");
        fs::create_dir_all(proj.join(".recode")).unwrap();
        fs::write(proj.join("index.html"), "<h1>v1</h1>").unwrap();
        fs::write(proj.join("old.txt"), "keep me").unwrap();
        fs::write(proj.join(".recode/app-db.json"), "{\"todos\":[1]}").unwrap();

        {
            let _guard = TurnUndoGuard::capture(&proj, &undo_base, "Add dark mode and todo");
            fs::write(proj.join("index.html"), "<h1>v2 dark</h1>").unwrap();
            fs::write(proj.join("new.css"), "body{background:#000}").unwrap();
            fs::remove_file(proj.join("old.txt")).unwrap();
            fs::write(proj.join(".recode/app-db.json"), "{\"todos\":[1,2]}").unwrap();
        }

        let st = status_with_base(&proj, &undo_base);
        assert!(st.can_undo);
        assert!(!st.can_redo);
        assert_eq!(st.undo_entries.len(), 1);
        assert!(st.undo_entries[0].touches_app_db);

        let undone = undo_with_base(&proj, &undo_base, None).unwrap();
        assert_eq!(undone.files_changed.len(), 4);
        assert_eq!(
            fs::read_to_string(proj.join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );
        assert_eq!(fs::read_to_string(proj.join("old.txt")).unwrap(), "keep me");
        assert!(!proj.join("new.css").exists());
        assert_eq!(
            fs::read_to_string(proj.join(".recode/app-db.json")).unwrap(),
            "{\"todos\":[1]}"
        );

        let redone = redo_with_base(&proj, &undo_base).unwrap();
        assert_eq!(redone.files_changed.len(), 4);
        assert_eq!(
            fs::read_to_string(proj.join("index.html")).unwrap(),
            "<h1>v2 dark</h1>"
        );
        assert!(proj.join("new.css").exists());
        assert!(!proj.join("old.txt").exists());
        assert_eq!(
            fs::read_to_string(proj.join(".recode/app-db.json")).unwrap(),
            "{\"todos\":[1,2]}"
        );
    }
}
