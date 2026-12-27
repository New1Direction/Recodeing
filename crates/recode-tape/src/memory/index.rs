//! The two indexes of projected conversations, one per project and one for all of them. Each is a
//! JSON manifest and the Markdown page that is made from it.
//!
//! The indexes only repeat what `recode.db` holds, where conversations are never deleted, and a
//! backfill (**Sync Memory Index** in the dashboard) writes them again from there. So a manifest
//! that is damaged is started over. One that is there and cannot be opened is an error and stays,
//! because then nothing is known about what it holds.
//!
//! # Limits
//!
//! - After a damaged manifest the indexes list only the conversations that ended since, until a
//!   backfill. The transcripts and the search in them do not need the indexes.
//! - The lock needs a file system with working `flock`-style locks. Without one the indexes are not
//!   updated, and the transcripts still are.
//! - `recode-ext` has the same kind of lock for state files. This crate does not depend on that one,
//!   so the lock is made here. It is an empty file, `.NAME.lock`, that is left beside the manifest.

use super::{unique_tmp_path, write_atomic};
use crate::redact::redact_string;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_PROJECT_ENTRIES: usize = 240;
const MAX_GLOBAL_ENTRIES: usize = 400;
/// How long one change waits for another. One takes milliseconds.
const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_RETRY: Duration = Duration::from_millis(5);

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct IndexEntry {
    pub(super) take_id: String,
    pub(super) date: String,
    pub(super) updated_ms: u64,
    pub(super) max_seq: u64,
    pub(super) rl_grade: String,
    pub(super) prompt_preview: String,
    pub(super) files_modified: Vec<String>,
    pub(super) file: String,
    pub(super) model: String,
}

pub(super) fn update_project_index(
    proj_dir: &Path,
    project_root: &str,
    new_entry: IndexEntry,
) -> Result<(), String> {
    let manifest = proj_dir.join("index_manifest.json");
    let _lock = lock(&manifest)?;
    let mut entries: BTreeMap<String, IndexEntry> = read(&manifest)?;
    entries.insert(new_entry.take_id.clone(), new_entry);
    keep_newest(&mut entries, MAX_PROJECT_ENTRIES, |entry| entry.updated_ms);
    save(&manifest, &entries)?;
    let page = project_page(project_root, &entries);
    write_atomic(&proj_dir.join("INDEX.md"), &page)
}

pub(super) fn update_global_index(
    memory_dir: &Path,
    slug: &str,
    new_entry: IndexEntry,
) -> Result<(), String> {
    let manifest = memory_dir.join("global_index_manifest.json");
    let _lock = lock(&manifest)?;
    let mut entries: BTreeMap<String, (String, IndexEntry)> = read(&manifest)?;
    entries.insert(new_entry.take_id.clone(), (slug.to_string(), new_entry));
    keep_newest(&mut entries, MAX_GLOBAL_ENTRIES, |(_, entry)| {
        entry.updated_ms
    });
    save(&manifest, &entries)?;
    write_atomic(&memory_dir.join("global_index.md"), &global_page(&entries))
}

/// Dropping the file lets go of the lock.
fn lock(manifest: &Path) -> Result<File, String> {
    let failed = |error: std::io::Error| format!("Failed locking memory index: {error}");
    if let Some(folder) = manifest.parent() {
        fs::create_dir_all(folder).map_err(failed)?;
    }
    let name = manifest.file_name().unwrap_or(manifest.as_os_str());
    let path = manifest.with_file_name(format!(".{}.lock", name.to_string_lossy()));
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(failed)?;
    let started = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => {
                return Err("The memory index is being changed by something else".into());
            }
            Err(TryLockError::Error(error)) => return Err(failed(error)),
        }
    }
}

fn read<T: DeserializeOwned + Default>(manifest: &Path) -> Result<T, String> {
    match fs::read(manifest) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(format!("Failed reading memory index: {error}")),
    }
}

fn keep_newest<E>(entries: &mut BTreeMap<String, E>, most: usize, updated: impl Fn(&E) -> u64) {
    if entries.len() <= most {
        return;
    }
    let mut keys: Vec<(u64, String)> = entries
        .iter()
        .map(|(key, entry)| (updated(entry), key.clone()))
        .collect();
    keys.sort_by_key(|key| std::cmp::Reverse(key.0));
    for (_, old_key) in keys.into_iter().skip(most) {
        entries.remove(&old_key);
    }
}

fn save<T: Serialize>(manifest: &Path, entries: &T) -> Result<(), String> {
    let content = serde_json::to_string(entries)
        .map_err(|err| format!("Failed serializing memory index: {err}"))?;
    let tmp = unique_tmp_path(manifest, "json.tmp");
    fs::write(&tmp, content).map_err(|err| format!("Failed writing memory index temp: {err}"))?;
    fs::rename(&tmp, manifest).map_err(|err| format!("Failed finalizing memory index: {err}"))
}

fn project_page(project_root: &str, entries: &BTreeMap<String, IndexEntry>) -> String {
    let mut ordered: Vec<&IndexEntry> = entries.values().collect();
    ordered.sort_by_key(|b| std::cmp::Reverse(b.updated_ms));

    let mut md = format!(
        "# Project Memory Index ({})\n\n",
        redact_string(project_root).0
    );
    let mut current_date = String::new();
    for item in ordered.into_iter().take(120) {
        if item.date != current_date {
            current_date = item.date.clone();
            md.push_str(&format!("\n## {}\n", current_date));
        }
        let files_note = if item.files_modified.is_empty() {
            String::new()
        } else {
            let preview: Vec<&str> = item
                .files_modified
                .iter()
                .take(4)
                .map(String::as_str)
                .collect();
            format!(" | files: {}", preview.join(", "))
        };
        md.push_str(&format!(
            "- `[take:{}#1..={}]` (`{}`) \"{}\" (`{}`){} -> `{}`\n",
            item.take_id,
            item.max_seq.max(1),
            item.rl_grade,
            item.prompt_preview.replace('`', "'"),
            item.model,
            files_note,
            item.file
        ));
    }

    md
}

fn global_page(entries: &BTreeMap<String, (String, IndexEntry)>) -> String {
    let mut ordered: Vec<(&String, &IndexEntry)> = entries.values().map(|(s, e)| (s, e)).collect();
    ordered.sort_by_key(|b| std::cmp::Reverse(b.1.updated_ms));

    let mut md = String::from("# Global Recodeing Memory Index\n\n");
    for (proj_slug, item) in ordered.into_iter().take(200) {
        md.push_str(&format!(
            "- `{}` `[take:{}#1..={}]` (`{}`) \"{}\" -> `projects/{}/{}`\n",
            item.date,
            item.take_id,
            item.max_seq.max(1),
            item.rl_grade,
            item.prompt_preview.replace('`', "'"),
            proj_slug,
            item.file
        ));
    }
    md
}
