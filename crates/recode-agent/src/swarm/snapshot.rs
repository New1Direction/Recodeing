//! A bounded, private project copy and a native diff against its frozen starting point.

use ignore::WalkBuilder;
use recode_core::config::GateSettings;
use recode_core::paths::Dirs;
use recode_gate::{GuardDirs, GuardedSet};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub(super) const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WORKER_FILE_BYTES: u64 = 256 * 1024;
pub(super) const MAX_WORKER_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
pub(super) const MAX_WORKER_FILES: usize = 2_000;
pub(super) const MAX_WORKER_ENTRIES: usize = 4_000;
pub(super) const WORKER_DEADLINE: Duration = Duration::from_secs(20);
const LARGE_FILE_THRESHOLD: usize = 256 * 1024;
const MAX_LARGE_DIFF_LINES: usize = 100_000;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 10_000;
const MAX_SCAN_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 32;
const MAX_CHANGED_FILES: usize = 200;
const MAX_DIFF_BYTES: usize = 128 * 1024;
const DEADLINE: Duration = Duration::from_secs(30);

/// Counts are explicit because an incomplete snapshot can affect the agents' conclusions.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct SnapshotStats {
    pub copied: usize,
    pub excluded_entries: usize,
    pub protected_or_secret: usize,
    pub unsupported: usize,
    pub depth_limited: bool,
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub root: PathBuf,
    pub project: PathBuf,
    pub base: PathBuf,
    pub work: PathBuf,
    pub stats: SnapshotStats,
}

pub(super) struct Changes {
    pub paths: Vec<String>,
    pub diff: String,
    pub truncated: bool,
}

pub(super) fn safe_relative(path: &Path) -> Option<String> {
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let text = path.to_str()?;
    if text.is_empty() || text.len() > 1024 || text.chars().any(char::is_control) {
        return None;
    }
    crate::require_clean(&Value::String(text.to_string())).ok()?;
    Some(text.replace(std::path::MAIN_SEPARATOR, "/"))
}

/// Check that a visible directory is still the directory represented by an open handle.
#[cfg(unix)]
pub(super) fn directory_matches(path: &Path, opened: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    fs::symlink_metadata(path).is_ok_and(|current| {
        current.is_dir()
            && current.dev() == opened.dev()
            && current.ino() == opened.ino()
            && current.mode() == opened.mode()
    })
}

#[cfg(not(unix))]
pub(super) fn directory_matches(path: &Path, _opened: &fs::Metadata) -> bool {
    fs::symlink_metadata(path).is_ok_and(|current| current.is_dir())
}

pub(super) fn excluded_directory(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return true;
    };
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".recode"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".azure"
            | "node_modules"
            | "target"
            | ".venv"
            | "__pycache__"
    )
}

pub(super) fn sensitive_name(name: &std::ffi::OsStr) -> bool {
    recode_core::paths::sensitive_project_component(name)
}

pub(super) fn read_worker_file(
    root: &File,
    relative: &Path,
) -> Result<(Vec<u8>, fs::Permissions), String> {
    read_file_beneath(root, relative, MAX_WORKER_FILE_BYTES)
}

/// Open a regular, singly linked file relative to a directory handle without following links.
fn open_file_beneath(root: &File, relative: &Path) -> Result<File, String> {
    if safe_relative(relative).is_none() {
        return Err("unsupported file path".into());
    }
    recode_ffi::open_regular_beneath(root, relative)
        .map_err(|_| "cannot safely open a file beneath the directory".to_string())
}

/// Read bytes and permissions from one file opened relative to a directory handle.
pub(super) fn read_file_beneath(
    root: &File,
    relative: &Path,
    max_bytes: u64,
) -> Result<(Vec<u8>, fs::Permissions), String> {
    let file = open_file_beneath(root, relative)?;
    read_open_with_limit_inner(file, max_bytes, || {})
        .map(|(bytes, metadata)| (bytes, metadata.permissions()))
}

pub(super) fn read_open_with_metadata(
    file: File,
    max_bytes: u64,
) -> Result<(Vec<u8>, fs::Metadata), String> {
    read_open_with_limit_inner(file, max_bytes, || {})
}

fn read_open_with_limit_inner(
    mut file: File,
    max_bytes: u64,
    after_metadata: impl FnOnce(),
) -> Result<(Vec<u8>, fs::Metadata), String> {
    let metadata = file
        .metadata()
        .map_err(|_| "could not inspect a project file".to_string())?;
    if !acceptable_read_metadata(&metadata) || metadata.len() > max_bytes {
        return Err(
            "project file is not a singly linked regular file or exceeds the size limit".into(),
        );
    }
    after_metadata();
    let mut bytes = Vec::new();
    (&mut file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "could not read a project file".to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err("project file grew past the size limit".into());
    }
    let after = file
        .metadata()
        .map_err(|_| "could not recheck a project file".to_string())?;
    if bytes.len() as u64 != metadata.len()
        || after.len() != metadata.len()
        || !unchanged_read_metadata(&metadata, &after)
    {
        return Err("project file changed while it was being read".into());
    }
    Ok((bytes, metadata))
}

#[cfg(unix)]
fn acceptable_read_metadata(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    metadata.is_file() && metadata.nlink() == 1
}

#[cfg(not(unix))]
fn acceptable_read_metadata(metadata: &fs::Metadata) -> bool {
    metadata.is_file()
}

#[cfg(unix)]
pub(super) fn unchanged_read_metadata(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    before.is_file()
        && after.is_file()
        && before.len() == after.len()
        && before.mode() == after.mode()
        && before.nlink() == after.nlink()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
}

#[cfg(not(unix))]
pub(super) fn unchanged_read_metadata(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    before.is_file()
        && after.is_file()
        && before.len() == after.len()
        && before.permissions().readonly() == after.permissions().readonly()
        && before
            .modified()
            .ok()
            .zip(after.modified().ok())
            .is_some_and(|(before, after)| before == after)
}

/// Result of a bounded local comparison of final helper file contents.
#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ContentComparison {
    Identical,
    Different,
    Unknown,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ComparisonUnknown {
    ByteLimit,
    TimeLimit,
    Unavailable,
    #[cfg(not(unix))]
    Unsupported,
}

/// Result of an independent comparison of the source and baseline permission bits.
#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ModeComparison {
    #[cfg(unix)]
    Identical,
    #[cfg(unix)]
    Different,
    #[cfg(unix)]
    NotApplicable,
    Unknown,
}

/// Open one relative path without following links. Unavailable and non-regular files are unknown.
fn comparison_file(root: &Path, relative: &str) -> Result<Option<(File, fs::Metadata)>, ()> {
    let relative = Path::new(relative);
    if safe_relative(relative).is_none() {
        return Err(());
    }
    let directory = recode_ffi::open_directory(root).map_err(|_| ())?;
    let file = match recode_ffi::open_regular_beneath(&directory, relative) {
        Ok(file) => file,
        Err(recode_ffi::NativeError::Native { os_error, .. })
            if os_error != 0
                && std::io::Error::from_raw_os_error(os_error).kind()
                    == std::io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Err(_) => return Err(()),
    };
    let metadata = file.metadata().map_err(|_| ())?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(());
    }
    Ok(Some((file, metadata)))
}

/// Compare permission bits without reading contents. The result is separate from the content
/// check and neither comparison is atomic with the other or with later changes.
#[cfg(unix)]
pub(super) fn compare_helper_modes(
    roots: &[&Path],
    relative: &str,
) -> (ModeComparison, Option<ComparisonUnknown>) {
    compare_helper_modes_inner(roots, relative, || {})
}

#[cfg(unix)]
fn compare_helper_modes_inner(
    roots: &[&Path],
    relative: &str,
    after_inspection: impl FnOnce(),
) -> (ModeComparison, Option<ComparisonUnknown>) {
    use std::os::unix::fs::MetadataExt;

    if roots.len() != 2 {
        return (
            ModeComparison::Unknown,
            Some(ComparisonUnknown::Unavailable),
        );
    }
    let inspected: Result<Vec<_>, _> = roots
        .iter()
        .map(|root| comparison_file(root, relative))
        .collect();
    let Ok(inspected) = inspected else {
        return (
            ModeComparison::Unknown,
            Some(ComparisonUnknown::Unavailable),
        );
    };
    if inspected.iter().any(Option::is_none) {
        return (ModeComparison::NotApplicable, None);
    }
    after_inspection();
    let mut modes = Vec::with_capacity(2);
    for (file, before) in inspected.into_iter().flatten() {
        let Ok(after) = file.metadata() else {
            return (
                ModeComparison::Unknown,
                Some(ComparisonUnknown::Unavailable),
            );
        };
        if !acceptable_read_metadata(&after) || !unchanged_read_metadata(&before, &after) {
            return (
                ModeComparison::Unknown,
                Some(ComparisonUnknown::Unavailable),
            );
        }
        modes.push(after.mode() & 0o7777);
    }
    match modes.as_slice() {
        [first, second] if first == second => (ModeComparison::Identical, None),
        [_, _] => (ModeComparison::Different, None),
        _ => (
            ModeComparison::Unknown,
            Some(ComparisonUnknown::Unavailable),
        ),
    }
}

#[cfg(not(unix))]
pub(super) fn compare_helper_modes(
    _roots: &[&Path],
    _relative: &str,
) -> (ModeComparison, Option<ComparisonUnknown>) {
    (
        ModeComparison::Unknown,
        Some(ComparisonUnknown::Unsupported),
    )
}

/// Compare bytes directly without hashing or retaining contents. The allowance reserves one extra
/// byte per file to detect growth during reading; a failed read makes the result unknown.
pub(super) fn compare_helper_contents(
    roots: &[&Path],
    relative: &str,
    remaining: &mut u64,
) -> (ContentComparison, Option<ComparisonUnknown>) {
    compare_helper_contents_inner(roots, relative, remaining, || {})
}

fn compare_helper_contents_inner(
    roots: &[&Path],
    relative: &str,
    remaining: &mut u64,
    after_inspection: impl FnOnce(),
) -> (ContentComparison, Option<ComparisonUnknown>) {
    if roots.len() < 2 {
        return (
            ContentComparison::Unknown,
            Some(ComparisonUnknown::Unavailable),
        );
    }
    let inspected: Result<Vec<_>, _> = roots
        .iter()
        .map(|root| comparison_file(root, relative))
        .collect();
    let Ok(inspected) = inspected else {
        return (
            ContentComparison::Unknown,
            Some(ComparisonUnknown::Unavailable),
        );
    };
    let present = inspected.iter().filter(|item| item.is_some()).count();
    if present == 0 {
        return (ContentComparison::Identical, None);
    }
    if present != inspected.len() {
        return (ContentComparison::Different, None);
    }
    let files: Vec<_> = inspected.into_iter().flatten().collect();
    let needed = files.iter().try_fold(0u64, |sum, (_, metadata)| {
        sum.checked_add(metadata.len().checked_add(1)?)
    });
    let Some(needed) = needed else {
        return (
            ContentComparison::Unknown,
            Some(ComparisonUnknown::ByteLimit),
        );
    };
    if needed > *remaining {
        return (
            ContentComparison::Unknown,
            Some(ComparisonUnknown::ByteLimit),
        );
    }
    *remaining -= needed;
    after_inspection();
    let mut first: Option<Vec<u8>> = None;
    for (file, metadata) in files {
        let Ok((bytes, read_metadata)) = read_open_with_limit_inner(file, metadata.len(), || {})
        else {
            return (
                ContentComparison::Unknown,
                Some(ComparisonUnknown::Unavailable),
            );
        };
        if bytes.len() as u64 != metadata.len()
            || !unchanged_read_metadata(&metadata, &read_metadata)
        {
            return (
                ContentComparison::Unknown,
                Some(ComparisonUnknown::Unavailable),
            );
        }
        if let Some(original) = &first {
            if original != &bytes {
                return (ContentComparison::Different, None);
            }
        } else {
            first = Some(bytes);
        }
    }
    (ContentComparison::Identical, None)
}

pub(super) fn create(
    project: &Path,
    home: &Path,
    parent: &Path,
    user_dirs: Option<&Dirs>,
) -> Result<Snapshot, String> {
    create_with_limit(
        project,
        home,
        parent,
        user_dirs,
        CopyLimits {
            file_bytes: MAX_FILE_BYTES,
            total_bytes: MAX_TOTAL_BYTES,
            files: MAX_FILES,
            entries: None,
            deadline: DEADLINE,
        },
    )
}

pub(super) fn create_workers(
    project: &Path,
    home: &Path,
    parent: &Path,
    user_dirs: Option<&Dirs>,
) -> Result<Snapshot, String> {
    create_with_limit(
        project,
        home,
        parent,
        user_dirs,
        CopyLimits {
            file_bytes: MAX_WORKER_FILE_BYTES,
            total_bytes: MAX_WORKER_TOTAL_BYTES,
            files: MAX_WORKER_FILES,
            entries: Some(MAX_WORKER_ENTRIES),
            deadline: WORKER_DEADLINE,
        },
    )
}

struct CopyLimits {
    file_bytes: u64,
    total_bytes: u64,
    files: usize,
    entries: Option<usize>,
    deadline: Duration,
}

fn create_with_limit(
    project: &Path,
    home: &Path,
    parent: &Path,
    user_dirs: Option<&Dirs>,
    limits: CopyLimits,
) -> Result<Snapshot, String> {
    let project = project
        .canonicalize()
        .map_err(|_| "cannot open the project directory")?;
    let parent = parent
        .canonicalize()
        .map_err(|_| "the swarm workspace parent does not exist")?;
    let parent_text = parent
        .to_str()
        .ok_or("the swarm workspace parent is not UTF-8")?;
    if parent_text.chars().any(char::is_control) {
        return Err("the swarm workspace parent contains control characters".into());
    }
    if !project.is_dir() || !parent.is_dir() {
        return Err("the project and swarm workspace parent must be directories".into());
    }
    if parent.starts_with(&project) {
        return Err("the swarm workspace parent must be outside the project".into());
    }
    let source_root = recode_ffi::open_directory(&project)
        .map_err(|_| "cannot safely open the project directory")?;
    let temp = tempfile::Builder::new()
        .prefix("recode-swarm-")
        .tempdir_in(&parent)
        .map_err(|_| "cannot create a private swarm workspace")?;
    let base = temp.path().join("base");
    let work = temp.path().join("work");
    fs::create_dir(&base)
        .and_then(|()| fs::create_dir(&work))
        .map_err(|_| "cannot create the swarm copies")?;
    let dirs = GuardDirs {
        home: vec![home.to_path_buf()],
        roots: vec![project.clone()],
        config: user_dirs
            .map(|dirs| vec![dirs.config.clone()])
            .unwrap_or_default(),
        data: user_dirs
            .map(|dirs| vec![dirs.data.clone(), dirs.config.clone(), dirs.cache.clone()])
            .unwrap_or_default(),
    };
    // Case-insensitive checks are conservative even on a case-sensitive filesystem.
    let guarded = GuardedSet::new(&GateSettings::default(), &dirs, true)
        .map_err(|_| "cannot build the protected-file rules")?;
    let excluded = Arc::new(AtomicUsize::new(0));
    let excluded_for_walk = excluded.clone();
    let mut walk = WalkBuilder::new(&project);
    walk.hidden(false)
        .follow_links(false)
        .require_git(false)
        .git_global(false)
        .parents(false)
        .max_depth(Some(MAX_DEPTH))
        .sort_by_file_path(|left, right| left.cmp(right))
        .filter_entry(move |entry| {
            let allowed = entry.depth() == 0 || !excluded_directory(entry.file_name());
            if !allowed {
                excluded_for_walk.fetch_add(1, Ordering::Relaxed);
            }
            allowed
        });
    let started = Instant::now();
    let mut stats = SnapshotStats::default();
    let mut bytes_total = 0u64;
    let mut copied_dirs = BTreeSet::from([PathBuf::new()]);
    for item in walk.build() {
        if started.elapsed() >= limits.deadline {
            return Err(format!(
                "snapshot exceeded its {}-second limit",
                limits.deadline.as_secs()
            ));
        }
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => {
                stats.unsupported += 1;
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        let kind = match entry.file_type() {
            Some(kind) => kind,
            None => {
                stats.unsupported += 1;
                continue;
            }
        };
        if kind.is_dir() {
            if entry.depth() == MAX_DEPTH {
                stats.depth_limited = true;
            }
            continue;
        }
        if !kind.is_file() {
            stats.unsupported += 1;
            continue;
        }
        if sensitive_name(entry.file_name()) {
            stats.protected_or_secret += 1;
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(&project)
            .map_err(|_| "snapshot path escaped the project")?;
        if safe_relative(relative).is_none() {
            stats.unsupported += 1;
            continue;
        }
        if recode_core::paths::sensitive_project_path(relative) {
            stats.protected_or_secret += 1;
            continue;
        }
        let normal = recode_gate::paths::normalize(entry.path(), &project);
        if guarded.check(&normal).is_some() {
            stats.protected_or_secret += 1;
            continue;
        }
        let (bytes, permissions) =
            match read_file_beneath(&source_root, relative, limits.file_bytes) {
                Ok(file) => file,
                Err(_) => {
                    stats.unsupported += 1;
                    continue;
                }
            };
        let Ok(content) = std::str::from_utf8(&bytes) else {
            stats.unsupported += 1;
            continue;
        };
        if bytes.contains(&0) {
            stats.unsupported += 1;
            continue;
        }
        if crate::require_clean(&Value::String(content.to_string())).is_err() {
            stats.protected_or_secret += 1;
            continue;
        }
        if stats.copied >= limits.files {
            return Err(format!("snapshot exceeded its {}-file limit", limits.files));
        }
        bytes_total = bytes_total
            .checked_add(bytes.len() as u64)
            .ok_or("snapshot size overflow")?;
        if bytes_total > limits.total_bytes {
            return Err(format!(
                "snapshot exceeded its {} MiB limit",
                limits.total_bytes / (1024 * 1024)
            ));
        }
        if let Some(max_entries) = limits.entries {
            let mut ancestor = relative.parent();
            while let Some(dir) = ancestor {
                copied_dirs.insert(dir.to_path_buf());
                if dir.as_os_str().is_empty() {
                    break;
                }
                ancestor = dir.parent();
            }
            if copied_dirs.len() + stats.copied + 1 > max_entries {
                return Err(format!("snapshot exceeded its {max_entries}-entry limit"));
            }
        }
        for destination in [&base, &work] {
            let target = destination.join(relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|_| "cannot create a directory in the swarm copy")?;
            }
            fs::write(&target, &bytes).map_err(|_| "cannot write a file in the swarm copy")?;
            fs::set_permissions(&target, permissions.clone())
                .map_err(|_| "cannot preserve project file permissions")?;
        }
        stats.copied += 1;
    }
    stats.excluded_entries = excluded.load(Ordering::Relaxed);
    let path = temp
        .path()
        .to_str()
        .ok_or("swarm workspace path is not UTF-8")?;
    crate::require_clean(&Value::String(path.into()))
        .map_err(|_| "swarm workspace path resembles a credential")?;
    let root = temp.keep();
    Ok(Snapshot {
        base: root.join("base"),
        work: root.join("work"),
        project,
        root,
        stats,
    })
}

pub(super) fn files(root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    files_bounded(root, MAX_SCAN_ENTRIES)
}

fn files_bounded(root: &Path, max_entries: usize) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut result = BTreeMap::new();
    let started = Instant::now();
    let mut entries = 0usize;
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(false)
        .follow_links(false)
        .max_depth(Some(MAX_DEPTH + 1));
    for entry in walk.build() {
        if started.elapsed() >= DEADLINE {
            return Err("enumerating the swarm copy exceeded its 30-second limit".into());
        }
        let entry = entry.map_err(|_| "cannot enumerate the swarm copy")?;
        if entry.depth() == 0 {
            continue;
        }
        entries += 1;
        if entries > max_entries {
            return Err("the swarm copy exceeds its entry limit".into());
        }
        let kind = entry.file_type().ok_or("cannot inspect the swarm copy")?;
        if kind.is_dir() {
            if entry.depth() > MAX_DEPTH {
                return Err("the swarm copy exceeds its depth limit".into());
            }
            continue;
        }
        if !kind.is_file() {
            return Err("the swarm copy contains a symlink or special file".into());
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| "a swarm path escaped its workspace")?;
        let name = safe_relative(relative).ok_or("the swarm copy contains an unsupported path")?;
        result.insert(name, entry.into_path());
        if result.len() > MAX_FILES + MAX_CHANGED_FILES {
            return Err("the swarm copy exceeds its file limit".into());
        }
    }
    Ok(result)
}

pub(super) fn changes(snapshot: &Snapshot) -> Result<Changes, String> {
    changes_between(&snapshot.base, &snapshot.work)
}

pub(super) fn changes_between(base: &Path, work: &Path) -> Result<Changes, String> {
    changes_between_with_limit(base, work, MAX_TOTAL_BYTES * 2)
}

fn changes_between_with_limit(base: &Path, work: &Path, max_read: u64) -> Result<Changes, String> {
    for root in [base, work] {
        let metadata = fs::symlink_metadata(root).map_err(|_| "cannot inspect a swarm copy")?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("a swarm copy is not a directory".into());
        }
    }
    let base_root = recode_ffi::open_directory(base).map_err(|_| "cannot open a swarm copy")?;
    let work_root = recode_ffi::open_directory(work).map_err(|_| "cannot open a swarm copy")?;
    let before = files(base)?;
    let after = files(work)?;
    let names: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
    let mut result = Changes {
        paths: Vec::new(),
        diff: String::new(),
        truncated: false,
    };
    let mut read_bytes = 0u64;
    for name in names {
        let relative = Path::new(&name);
        let old = if before.contains_key(&name) {
            read_file_beneath(&base_root, relative, MAX_FILE_BYTES)?.0
        } else {
            Vec::new()
        };
        let new = if after.contains_key(&name) {
            read_file_beneath(&work_root, relative, MAX_FILE_BYTES)?.0
        } else {
            Vec::new()
        };
        read_bytes = read_bytes
            .checked_add(old.len() as u64)
            .and_then(|total| total.checked_add(new.len() as u64))
            .ok_or("retained swarm copy read size overflow")?;
        if read_bytes > max_read {
            return Err(format!(
                "retained swarm copies exceed the {max_read}-byte read limit"
            ));
        }
        if old == new && before.contains_key(&name) == after.contains_key(&name) {
            continue;
        }
        if result.paths.len() == MAX_CHANGED_FILES {
            return Err("the swarm changed more than 200 files".into());
        }
        result.paths.push(name.clone());
        check_large_diff_lines(&old, &new)?;
        let old_label = if before.contains_key(&name) {
            format!("a/{name}")
        } else {
            "/dev/null".into()
        };
        let new_label = if after.contains_key(&name) {
            format!("b/{name}")
        } else {
            "/dev/null".into()
        };
        let diff = recode_ffi::diff_unified(&old, &new, &old_label, &new_label)
            .map_err(|_| "the native diff engine could not compare a changed file")?;
        let rendered = if diff.text.is_empty() {
            format!("[{name}: empty file created or removed]\n")
        } else {
            diff.text
        };
        if result.diff.len().saturating_add(rendered.len()) > MAX_DIFF_BYTES {
            result.truncated = true;
        } else if !result.truncated {
            result.diff.push_str(&rendered);
        }
    }
    Ok(result)
}

pub(super) fn check_large_diff_lines(old: &[u8], new: &[u8]) -> Result<(), String> {
    for text in [old, new] {
        if text.len() > LARGE_FILE_THRESHOLD {
            let content = std::str::from_utf8(text).map_err(|_| "a changed file is not UTF-8")?;
            if content.lines().take(MAX_LARGE_DIFF_LINES + 1).count() > MAX_LARGE_DIFF_LINES {
                return Err(format!(
                    "a large changed file exceeds the {MAX_LARGE_DIFF_LINES}-line limit"
                ));
            }
        }
    }
    Ok(())
}

pub(super) enum DiffStage {
    Initial,
    Final,
    SinceReview,
}

pub(super) fn write_diff(
    root: &Path,
    diff: &str,
    truncated: bool,
    stage: DiffStage,
) -> Result<Option<PathBuf>, String> {
    if diff.is_empty() && !truncated {
        return Ok(None);
    }
    let path = root.join(match stage {
        DiffStage::Initial => "changes.diff",
        DiffStage::Final => "changes-after-review.diff",
        DiffStage::SinceReview => "changes-since-review.diff",
    });
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|_| "cannot create the diff report")?;
    let safe_diff: String = diff
        .chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                '\u{fffd}'
            } else {
                ch
            }
        })
        .collect();
    file.write_all(safe_diff.as_bytes())
        .map_err(|_| "cannot write the diff report")?;
    if safe_diff != diff {
        file.write_all(b"\n[terminal control characters replaced in this report]\n")
            .map_err(|_| "cannot write the diff report")?;
    }
    if truncated {
        file.write_all(b"\n[diff truncated; inspect the workspace for all changes]\n")
            .map_err(|_| "cannot write the diff report")?;
    }
    Ok(Some(path))
}

/// Run user-requested checks in a third copy so their byproducts do not change the proposed diff.
pub(super) fn check_copy(snapshot: &Snapshot) -> Result<PathBuf, String> {
    copy_work(snapshot, "check")
}

/// A fresh check copy for the repaired files; the original check copy remains available.
pub(super) fn recheck_copy(snapshot: &Snapshot) -> Result<PathBuf, String> {
    copy_work(snapshot, "check-after-repair")
}

/// Retain the regular files that a host check is about to receive, separately from its writable copy.
pub(super) fn check_reference(
    snapshot: &Snapshot,
    check_root: &Path,
    after_repair: bool,
) -> Result<PathBuf, String> {
    let reference = Snapshot {
        root: snapshot.root.clone(),
        project: snapshot.project.clone(),
        base: snapshot.base.clone(),
        work: check_root.to_path_buf(),
        stats: snapshot.stats.clone(),
    };
    copy_work(
        &reference,
        if after_repair {
            "check-after-repair-reference"
        } else {
            "check-reference"
        },
    )
}

/// Compare retained regular-file contents and modes using the already-open reference directory.
/// This does not claim directory or environment equality.
#[cfg(unix)]
pub(super) fn same_regular_files_with_reference(
    left: &Path,
    right: &Path,
    right_root: &File,
) -> Result<bool, String> {
    same_regular_files_with_reference_inner(left, right, right_root, || {})
}

#[cfg(unix)]
fn same_regular_files_with_reference_inner(
    left: &Path,
    right: &Path,
    right_root: &File,
    after_metadata: impl FnMut(),
) -> Result<bool, String> {
    let left_root = recode_ffi::open_directory(left).map_err(|_| "cannot open a swarm copy")?;
    let left_identity = left_root
        .metadata()
        .map_err(|_| "cannot inspect a swarm copy")?;
    let right_identity = right_root
        .metadata()
        .map_err(|_| "cannot inspect a swarm copy")?;
    if !directory_matches(left, &left_identity) || !directory_matches(right, &right_identity) {
        return Err("a swarm copy changed during comparison".into());
    }
    let result = compare_regular_files_pinned(left, right, &left_root, right_root, after_metadata);
    if !directory_matches(left, &left_identity) || !directory_matches(right, &right_identity) {
        return Err("a swarm copy changed during comparison".into());
    }
    result
}

#[cfg(unix)]
fn compare_regular_files_pinned(
    left: &Path,
    right: &Path,
    left_root: &File,
    right_root: &File,
    mut after_metadata: impl FnMut(),
) -> Result<bool, String> {
    use std::os::unix::fs::PermissionsExt;

    let left = files(left)?;
    let right = files(right)?;
    if left.keys().ne(right.keys()) {
        return Ok(false);
    }
    let mut total = 0u64;
    for name in left.keys() {
        let relative = Path::new(name);
        let left_file = open_file_beneath(left_root, relative)?;
        let right_file = open_file_beneath(right_root, relative)?;
        let left_meta = left_file
            .metadata()
            .map_err(|_| "cannot inspect a swarm file")?;
        let right_meta = right_file
            .metadata()
            .map_err(|_| "cannot inspect a swarm file")?;
        if left_meta.permissions().mode() & 0o7777 != right_meta.permissions().mode() & 0o7777 {
            return Ok(false);
        }
        after_metadata();
        if left_meta.len() > MAX_FILE_BYTES || right_meta.len() > MAX_FILE_BYTES {
            return Err("a swarm file exceeds the comparison limit".into());
        }
        let (left_bytes, left_read_metadata) =
            read_open_with_limit_inner(left_file, left_meta.len(), || {})?;
        let (right_bytes, right_read_metadata) =
            read_open_with_limit_inner(right_file, right_meta.len(), || {})?;
        if left_bytes.len() as u64 != left_meta.len()
            || right_bytes.len() as u64 != right_meta.len()
            || !unchanged_read_metadata(&left_meta, &left_read_metadata)
            || !unchanged_read_metadata(&right_meta, &right_read_metadata)
        {
            return Err("a swarm file changed during comparison".into());
        }
        total = total
            .checked_add(left_bytes.len() as u64)
            .and_then(|n| n.checked_add(right_bytes.len() as u64))
            .ok_or("comparison size overflow")?;
        if total > MAX_TOTAL_BYTES * 2 {
            return Err("the copies exceed the comparison limit".into());
        }
        if left_bytes != right_bytes {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(not(unix))]
pub(super) fn same_regular_files_with_reference(
    _left: &Path,
    _right: &Path,
    _right_root: &File,
) -> Result<bool, String> {
    Err("comparing swarm file modes requires Unix".into())
}

#[cfg(all(test, unix))]
fn same_regular_files(left: &Path, right: &Path) -> Result<bool, String> {
    let right_root = recode_ffi::open_directory(right).map_err(|_| "cannot open a swarm copy")?;
    same_regular_files_with_reference(left, right, &right_root)
}

/// Freeze the proposed files before an optional repair, so its incremental changes can be reviewed.
pub(super) fn review_copy(snapshot: &Snapshot) -> Result<PathBuf, String> {
    copy_work(snapshot, "review-before-repair")
}

/// Make a separate editable work copy before any helper starts, sharing the frozen baseline.
pub(super) fn editable_sibling(snapshot: &Snapshot, index: usize) -> Result<Snapshot, String> {
    let work = copy_work(snapshot, &format!("edit-work-{index}"))?;
    Ok(Snapshot {
        work,
        ..snapshot.clone()
    })
}

fn copy_work(snapshot: &Snapshot, name: &str) -> Result<PathBuf, String> {
    let destination = snapshot.root.join(name);
    fs::create_dir(&destination).map_err(|_| "cannot create the check copy")?;
    let source_root =
        recode_ffi::open_directory(&snapshot.work).map_err(|_| "cannot open the swarm copy")?;
    let source = files(&snapshot.work)?;
    let mut total = 0u64;
    for name in source.keys() {
        if recode_core::paths::sensitive_project_path(Path::new(name)) {
            return Err("the retained copy contains a sensitive path".into());
        }
        let (bytes, permissions) =
            read_file_beneath(&source_root, Path::new(name), MAX_FILE_BYTES)?;
        total = total
            .checked_add(bytes.len() as u64)
            .ok_or("check copy size overflow")?;
        if total > MAX_TOTAL_BYTES {
            return Err("the check copy exceeds its 64 MiB limit".into());
        }
        let text = String::from_utf8_lossy(&bytes);
        if crate::require_clean(&Value::String(text.into_owned())).is_err() {
            return Err("the retained copy contains credential-like text".into());
        }
        let target = destination.join(name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|_| "cannot create a directory in the check copy")?;
        }
        fs::write(&target, &bytes).map_err(|_| "cannot write a file in the check copy")?;
        fs::set_permissions(&target, permissions)
            .map_err(|_| "cannot preserve check file permissions")?;
    }
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_mode_change_during_comparison_is_unknown() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        for root in [&first, &second] {
            fs::write(root.join("a"), "contents").unwrap();
            fs::set_permissions(root.join("a"), fs::Permissions::from_mode(0o640)).unwrap();
        }
        let result = compare_helper_modes_inner(&[&first, &second], "a", || {
            fs::set_permissions(second.join("a"), fs::Permissions::from_mode(0o600)).unwrap();
        });
        assert!(matches!(
            result,
            (
                ModeComparison::Unknown,
                Some(ComparisonUnknown::Unavailable)
            )
        ));
    }

    #[cfg(unix)]
    #[test]
    fn bounded_open_read_refuses_a_link_added_after_open() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        fs::write(&path, "data").unwrap();
        let root = recode_ffi::open_directory(temp.path()).unwrap();
        let file = open_file_beneath(&root, Path::new("file")).unwrap();
        fs::hard_link(&path, temp.path().join("alias")).unwrap();
        assert!(read_open_with_metadata(file, 100).is_err());
    }

    #[test]
    fn check_copy_refuses_credentials_assembled_in_the_work_copy() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file"), "safe").unwrap();
        let snapshot = create(&project, temp.path(), temp.path(), None).unwrap();
        let fake_secret = format!("ghp_{}", "a".repeat(36));
        fs::write(snapshot.work.join("file"), &fake_secret).unwrap();
        let error = check_copy(&snapshot).unwrap_err();
        assert!(error.contains("credential-like"));
        assert!(!error.contains(&fake_secret));
        assert!(!snapshot.root.join("check/file").exists());
    }

    #[test]
    fn check_copy_refuses_sensitive_paths_without_recognized_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let snapshot = create(&project, temp.path(), temp.path(), None).unwrap();
        fs::write(snapshot.work.join(".env"), "short value").unwrap();
        let error = check_copy(&snapshot).unwrap_err();
        assert!(error.contains("sensitive"));
        assert!(!snapshot.root.join("check/.env").exists());
    }

    #[test]
    fn initial_and_check_copies_reject_contextual_credential_paths() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(project.join(".docker")).unwrap();
        fs::create_dir_all(project.join(".cargo")).unwrap();
        fs::write(project.join(".docker/config.json"), "short value").unwrap();
        fs::write(project.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();
        let snapshot = create(&project, temp.path(), temp.path(), None).unwrap();
        assert!(!snapshot.work.join(".docker/config.json").exists());
        assert!(snapshot.work.join(".cargo/config.toml").exists());
        fs::create_dir_all(snapshot.work.join(".docker")).unwrap();
        fs::write(snapshot.work.join(".docker/config.json"), "short value").unwrap();
        assert!(check_copy(&snapshot).is_err());
        assert!(!snapshot.root.join("check/.docker/config.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn bounded_open_read_refuses_observed_changes_after_inspection() {
        use std::os::unix::fs::PermissionsExt;

        for change in ["shrink", "grow", "same_size", "mode", "link"] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("file");
            fs::write(&path, "original").unwrap();
            let file = File::open(&path).unwrap();
            let result = read_open_with_limit_inner(file, 100, || match change {
                "shrink" => fs::write(&path, "x").unwrap(),
                "grow" => fs::write(&path, "original and more").unwrap(),
                "same_size" => {
                    fs::write(&path, "modified").unwrap();
                    File::open(&path)
                        .unwrap()
                        .set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
                        .unwrap();
                }
                "mode" => {
                    let mode = fs::metadata(&path).unwrap().permissions().mode();
                    fs::set_permissions(&path, fs::Permissions::from_mode(mode ^ 0o100)).unwrap();
                }
                "link" => fs::hard_link(&path, temp.path().join("alias")).unwrap(),
                _ => unreachable!(),
            });
            assert!(result.is_err(), "accepted {change}");
        }
    }

    #[test]
    fn helper_comparison_reports_unknown_if_files_change_after_inspection() {
        for change in ["shrink", "same_size"] {
            let temp = tempfile::tempdir().unwrap();
            let first = temp.path().join("first");
            let second = temp.path().join("second");
            fs::create_dir(&first).unwrap();
            fs::create_dir(&second).unwrap();
            fs::write(first.join("file"), "original").unwrap();
            fs::write(second.join("file"), "original").unwrap();
            let mut remaining = 100;
            let result =
                compare_helper_contents_inner(&[&first, &second], "file", &mut remaining, || {
                    for path in [first.join("file"), second.join("file")] {
                        fs::write(&path, if change == "shrink" { "" } else { "modified" }).unwrap();
                        if change == "same_size" {
                            File::open(&path)
                                .unwrap()
                                .set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
                                .unwrap();
                        }
                    }
                });
            assert!(matches!(
                result,
                (
                    ContentComparison::Unknown,
                    Some(ComparisonUnknown::Unavailable)
                )
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn retained_check_comparison_refuses_files_changed_after_inspection() {
        use std::os::unix::fs::PermissionsExt;

        for change in ["shrink", "same_size", "mode"] {
            let temp = tempfile::tempdir().unwrap();
            let left = temp.path().join("left");
            let right = temp.path().join("right");
            fs::create_dir(&left).unwrap();
            fs::create_dir(&right).unwrap();
            fs::write(left.join("file"), "original").unwrap();
            fs::write(right.join("file"), "original").unwrap();
            let right_root = recode_ffi::open_directory(&right).unwrap();
            let result =
                same_regular_files_with_reference_inner(&left, &right, &right_root, || {
                    for path in [left.join("file"), right.join("file")] {
                        match change {
                            "shrink" => fs::write(path, "").unwrap(),
                            "same_size" => {
                                fs::write(&path, "modified").unwrap();
                                File::open(&path)
                                    .unwrap()
                                    .set_times(
                                        fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
                                    )
                                    .unwrap();
                            }
                            "mode" => {
                                let mode = fs::metadata(&path).unwrap().permissions().mode();
                                fs::set_permissions(path, fs::Permissions::from_mode(mode ^ 0o100))
                                    .unwrap();
                            }
                            _ => unreachable!(),
                        }
                    }
                });
            assert!(result.is_err(), "accepted {change}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn retained_check_comparison_refuses_replaced_roots() {
        for replace_left in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let left = temp.path().join("left");
            let right = temp.path().join("right");
            fs::create_dir(&left).unwrap();
            fs::create_dir(&right).unwrap();
            fs::write(left.join("file"), "matching").unwrap();
            fs::write(right.join("file"), "matching").unwrap();
            let right_root = recode_ffi::open_directory(&right).unwrap();
            let root = if replace_left { &left } else { &right };
            let mut swapped = false;
            let result =
                same_regular_files_with_reference_inner(&left, &right, &right_root, || {
                    if !swapped {
                        fs::rename(root, temp.path().join("old-root")).unwrap();
                        fs::create_dir(root).unwrap();
                        fs::write(root.join("file"), "replacement").unwrap();
                        swapped = true;
                    }
                });
            assert!(result.is_err());
        }

        let temp = tempfile::tempdir().unwrap();
        let left = temp.path().join("left");
        let right = temp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        fs::write(left.join("file"), "matching").unwrap();
        fs::write(right.join("file"), "matching").unwrap();
        let right_root = recode_ffi::open_directory(&right).unwrap();
        fs::rename(&right, temp.path().join("old-root")).unwrap();
        fs::create_dir(&right).unwrap();
        fs::write(right.join("file"), "replacement").unwrap();
        assert!(same_regular_files_with_reference(&left, &right, &right_root).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn source_reader_refuses_a_file_swapped_for_links() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let outside = temp.path().join("outside.txt");
        fs::write(&outside, "outside data").unwrap();
        let target = project.join("file.txt");
        fs::write(&target, "project data").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let root = recode_ffi::open_directory(&project).unwrap();
        let (bytes, permissions) = read_file_beneath(&root, Path::new("file.txt"), 100).unwrap();
        assert_eq!(bytes, b"project data");
        assert_eq!(permissions.mode() & 0o777, 0o640);

        // The walk observed a regular file, but it became an outside link before the open.
        assert!(fs::symlink_metadata(&target).unwrap().is_file());
        fs::remove_file(&target).unwrap();
        symlink(&outside, &target).unwrap();
        assert!(read_file_beneath(&root, Path::new("file.txt"), 100).is_err());
        fs::remove_file(&target).unwrap();
        fs::hard_link(&outside, &target).unwrap();
        assert!(read_file_beneath(&root, Path::new("file.txt"), 100).is_err());
        assert!(read_file_beneath(&root, Path::new("../outside.txt"), 100).is_err());

        let outside_dir = temp.path().join("outside-dir");
        fs::create_dir(&outside_dir).unwrap();
        fs::write(outside_dir.join("nested.txt"), "outside data").unwrap();
        symlink(&outside_dir, project.join("linkdir")).unwrap();
        assert!(read_file_beneath(&root, Path::new("linkdir/nested.txt"), 100).is_err());

        // Replacing the project pathname does not redirect the already-open root handle.
        fs::remove_file(&target).unwrap();
        fs::write(&target, "pinned data").unwrap();
        fs::write(outside_dir.join("file.txt"), "outside replacement").unwrap();
        fs::rename(&project, temp.path().join("original-project")).unwrap();
        symlink(&outside_dir, &project).unwrap();
        let (bytes, _) = read_file_beneath(&root, Path::new("file.txt"), 100).unwrap();
        assert_eq!(bytes, b"pinned data");
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_omits_links_and_preserves_permissions_from_the_open_file() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let outside = temp.path().join("outside.txt");
        fs::write(&outside, "outside data").unwrap();
        fs::hard_link(&outside, project.join("hard.txt")).unwrap();
        symlink(&outside, project.join("link.txt")).unwrap();
        fs::write(project.join("regular.txt"), "safe data").unwrap();
        fs::set_permissions(
            project.join("regular.txt"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();

        let snapshot = create(&project, temp.path(), temp.path(), None).unwrap();
        assert_eq!(snapshot.stats.copied, 1);
        assert!(snapshot.stats.unsupported >= 2);
        for copy in [&snapshot.base, &snapshot.work] {
            assert_eq!(fs::read(copy.join("regular.txt")).unwrap(), b"safe data");
            assert_eq!(
                fs::metadata(copy.join("regular.txt"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
            assert!(!copy.join("hard.txt").exists());
            assert!(!copy.join("link.txt").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn retained_copy_reads_refuse_hardlinked_outside_files() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file.txt"), "project data").unwrap();
        fs::set_permissions(project.join("file.txt"), fs::Permissions::from_mode(0o600)).unwrap();
        let outside = temp.path().join("outside.txt");
        fs::write(&outside, "EXTERNAL_COPY_SENTINEL").unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o600)).unwrap();
        let snapshot = create(&project, temp.path(), temp.path(), None).unwrap();
        fs::remove_file(snapshot.work.join("file.txt")).unwrap();
        fs::hard_link(&outside, snapshot.work.join("file.txt")).unwrap();

        assert!(changes(&snapshot).is_err());
        assert!(same_regular_files(&snapshot.base, &snapshot.work).is_err());
        assert!(check_copy(&snapshot).is_err());
        assert!(!snapshot.root.join("check/file.txt").exists());
        assert_eq!(
            fs::read_to_string(outside).unwrap(),
            "EXTERNAL_COPY_SENTINEL"
        );
    }

    #[cfg(unix)]
    #[test]
    fn helper_content_comparison_distinguishes_bytes_presence_and_unknowns() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::write(first.join("file"), "abc").unwrap();
        fs::write(second.join("file"), "abc").unwrap();
        let roots = [first.as_path(), second.as_path()];
        let mut remaining = 20;
        assert!(matches!(
            compare_helper_contents(&roots, "file", &mut remaining),
            (ContentComparison::Identical, None)
        ));
        assert_eq!(remaining, 12);
        fs::write(second.join("file"), "def").unwrap();
        assert!(matches!(
            compare_helper_contents(&roots, "file", &mut remaining),
            (ContentComparison::Different, None)
        ));
        assert_eq!(remaining, 4);
        assert!(matches!(
            compare_helper_contents(&roots, "file", &mut remaining),
            (
                ContentComparison::Unknown,
                Some(ComparisonUnknown::ByteLimit)
            )
        ));
        assert_eq!(remaining, 4);
        assert!(matches!(
            compare_helper_contents(&roots, "missing", &mut remaining),
            (ContentComparison::Identical, None)
        ));
        fs::write(first.join("only-first"), "x").unwrap();
        assert!(matches!(
            compare_helper_contents(&roots, "only-first", &mut remaining),
            (ContentComparison::Different, None)
        ));
        symlink("file", second.join("link")).unwrap();
        assert!(matches!(
            compare_helper_contents(&roots, "link", &mut remaining),
            (
                ContentComparison::Unknown,
                Some(ComparisonUnknown::Unavailable)
            )
        ));
        fs::hard_link(second.join("file"), second.join("hard")).unwrap();
        assert!(matches!(
            compare_helper_contents(&roots, "hard", &mut remaining),
            (
                ContentComparison::Unknown,
                Some(ComparisonUnknown::Unavailable)
            )
        ));
        fs::remove_file(second.join("hard")).unwrap();
        assert!(matches!(
            compare_helper_contents(&roots, "../file", &mut remaining),
            (
                ContentComparison::Unknown,
                Some(ComparisonUnknown::Unavailable)
            )
        ));
        let third = temp.path().join("third");
        fs::create_dir(&third).unwrap();
        fs::write(second.join("file"), "abc").unwrap();
        fs::write(third.join("file"), "xyz").unwrap();
        let three = [first.as_path(), second.as_path(), third.as_path()];
        let mut remaining = 100;
        assert!(matches!(
            compare_helper_contents(&three, "file", &mut remaining),
            (ContentComparison::Different, None)
        ));
        fs::write(third.join("file"), "abc").unwrap();
        assert!(matches!(
            compare_helper_contents(&three, "file", &mut remaining),
            (ContentComparison::Identical, None)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn retained_check_comparison_detects_content_names_and_mode_changes() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let temp = tempfile::tempdir().unwrap();
        let left = temp.path().join("left");
        let right = temp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        fs::write(left.join("file"), "same").unwrap();
        fs::write(right.join("file"), "same").unwrap();
        assert!(same_regular_files(&left, &right).unwrap());

        fs::write(right.join("file"), "different").unwrap();
        assert!(!same_regular_files(&left, &right).unwrap());
        fs::write(right.join("file"), "same").unwrap();
        fs::set_permissions(right.join("file"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(left.join("file"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!same_regular_files(&left, &right).unwrap());
        fs::set_permissions(right.join("file"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(right.join("extra"), "x").unwrap();
        assert!(!same_regular_files(&left, &right).unwrap());
        fs::remove_file(right.join("extra")).unwrap();
        symlink("file", right.join("link")).unwrap();
        assert!(same_regular_files(&left, &right).is_err());
    }

    #[test]
    fn large_changed_files_are_bounded_by_line_count() {
        let valid = "text\n".repeat(100_000);
        let invalid = format!("{valid}extra\n");
        assert!(check_large_diff_lines(valid.as_bytes(), valid.as_bytes()).is_ok());
        assert!(check_large_diff_lines(valid.as_bytes(), invalid.as_bytes()).is_err());
        // Existing small files retain the old behavior even if they contain many short lines.
        let small = "\n".repeat(100_001);
        assert!(check_large_diff_lines(small.as_bytes(), small.as_bytes()).is_ok());
    }

    #[test]
    fn comparing_retained_copies_obeys_the_total_read_limit() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base");
        let work = temp.path().join("work");
        fs::create_dir(&base).unwrap();
        fs::create_dir(&work).unwrap();
        fs::write(base.join("file.txt"), "before").unwrap();
        fs::write(work.join("file.txt"), "after").unwrap();
        assert!(changes_between_with_limit(&base, &work, 11).is_ok());
        let error = match changes_between_with_limit(&base, &work, 10) {
            Ok(_) => panic!("comparison exceeded the read limit"),
            Err(error) => error,
        };
        assert!(error.contains("read limit"));
    }

    #[test]
    fn swarm_snapshot_copies_large_safe_files_and_omits_secrets_and_oversized_files() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("safe.txt"), "x".repeat(300_000)).unwrap();
        let fake_token = format!("ghp_{}", "a".repeat(36));
        fs::write(
            project.join("data.txt"),
            format!("{} {fake_token}", "x".repeat(300_000)),
        )
        .unwrap();
        fs::write(
            project.join("too-large.txt"),
            "x".repeat(8 * 1024 * 1024 + 1),
        )
        .unwrap();
        let snapshot = create(&project, temp.path(), temp.path(), None).unwrap();
        assert!(snapshot.work.join("safe.txt").exists());
        assert!(!snapshot.work.join("data.txt").exists());
        assert!(!snapshot.work.join("too-large.txt").exists());
        assert!(snapshot.stats.protected_or_secret >= 1);
        assert!(snapshot.stats.unsupported >= 1);
        let check = check_copy(&snapshot).unwrap();
        assert_eq!(fs::metadata(check.join("safe.txt")).unwrap().len(), 300_000);
        assert!(!check.join("data.txt").exists());
    }

    #[test]
    fn copy_enumeration_counts_directories_as_well_as_files() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("directory")).unwrap();
        fs::write(temp.path().join("directory/file"), "text").unwrap();
        assert!(files_bounded(temp.path(), 1).is_err());
        assert_eq!(files_bounded(temp.path(), 2).unwrap().len(), 1);
    }

    #[test]
    fn worker_copy_rejects_excess_bytes_before_writing_the_last_file() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let contents = "x".repeat(MAX_WORKER_FILE_BYTES as usize);
        for number in 0..33 {
            fs::write(project.join(format!("file-{number:02}.txt")), &contents).unwrap();
        }
        let error = match create_workers(&project, temp.path(), temp.path(), None) {
            Ok(_) => panic!("worker copy exceeded its size limit"),
            Err(error) => error,
        };
        assert!(error.contains("8 MiB"));
        assert_eq!(fs::read_dir(&project).unwrap().count(), 33);
        assert!(!fs::read_dir(temp.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("recode-swarm-")
        }));
    }

    #[test]
    fn worker_copy_counts_directories_and_files_before_copying() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(project.join("dir")).unwrap();
        fs::write(project.join("dir/a.txt"), "a").unwrap();
        fs::write(project.join("dir/b.txt"), "b").unwrap();
        let limits = |entries| CopyLimits {
            file_bytes: 16,
            total_bytes: 16,
            files: 8,
            entries: Some(entries),
            deadline: DEADLINE,
        };
        let snapshot =
            create_with_limit(&project, temp.path(), temp.path(), None, limits(4)).unwrap();
        assert_eq!(snapshot.stats.copied, 2);
        fs::remove_dir_all(snapshot.root).unwrap();
        let error = match create_with_limit(&project, temp.path(), temp.path(), None, limits(3)) {
            Ok(_) => panic!("worker copy exceeded its entry limit"),
            Err(error) => error,
        };
        assert!(error.contains("3-entry"));
        let file_limit = CopyLimits {
            file_bytes: 16,
            total_bytes: 16,
            files: 1,
            entries: Some(10),
            deadline: DEADLINE,
        };
        let error = match create_with_limit(&project, temp.path(), temp.path(), None, file_limit) {
            Ok(_) => panic!("worker copy exceeded its file limit"),
            Err(error) => error,
        };
        assert!(error.contains("1-file"));
        assert!(!fs::read_dir(temp.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("recode-swarm-")
        }));
    }
}
