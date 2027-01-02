//! What a command changed in the project: a snapshot of the files before it and one after.
//!
//! # Limits
//!
//! - A snapshot ends after 15,000 entries or 80 milliseconds. A change in the part that was not
//!   scanned is then missed, and the report says that the scan was cut short.
//! - A change that leaves size, inode and both times as they were is found only in files that were
//!   changed in the two seconds before the command, as only those are hashed as well.

use super::ReadPolicy;
use crate::parallel::{map_in_order, threads};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_SNAPSHOT_ENTRIES: usize = 15_000;
const MAX_SNAPSHOT_MS: u64 = 80;
const MAX_SMALL_HASH_BYTES: u64 = 16 * 1024;
const MAX_SMALL_HASH_FILES: usize = 512;
const MAX_SMALL_HASH_TOTAL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DISPLAYED_CHANGED_FILES: usize = 50;
/// Inspecting fewer files than this is not worth another thread.
const FILES_PER_THREAD: usize = 128;
const SKIPPED_SNAPSHOT_DIRS: &[&str] = &[
    ".git",
    "target",
    "cargo-target",
    "node_modules",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
    ".tox",
    ".tmp",
    ".next",
    "dist",
    "build",
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    mtime_nanos: Option<i128>,
    ctime_nanos: Option<i128>,
    ino: Option<u64>,
    small_hash: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct WorkspaceSnapshot {
    /// When it was begun, in nanoseconds since the Unix epoch.
    begun_nanos: Option<i128>,
    /// By full path, as the walk gave it. Names relative to the project are made only for the few
    /// files that a report mentions.
    files: HashMap<OsString, FileFingerprint>,
    truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ShellChangeReport {
    pub(super) added: Vec<String>,
    pub(super) modified: Vec<String>,
    pub(super) deleted: Vec<String>,
    pub(super) truncated: bool,
}

impl ShellChangeReport {
    pub(super) fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }
}

/// The files of the project and what tells whether they changed. `previous` is the snapshot taken
/// before the command, when this is the one after it.
///
/// The walk takes every type from the directory listings. Only regular files are inspected, for
/// their size and times, and that is shared between a few threads.
pub(super) fn snapshot_workspace(
    root: &Path,
    read_allowed: Option<&ReadPolicy>,
    previous: Option<&WorkspaceSnapshot>,
) -> WorkspaceSnapshot {
    if !root.is_dir() {
        return WorkspaceSnapshot::default();
    }
    let start = Instant::now();
    let late = || start.elapsed() >= Duration::from_millis(MAX_SNAPSHOT_MS);
    let now_nanos = crate::graph_cache::now_unix_nanos();
    let (paths, mut truncated) = files_under(root, late);
    let stamps = map_in_order(
        &paths,
        &mut (),
        &mut vec![(); threads() - 1],
        FILES_PER_THREAD,
        |(), path| {
            if late() {
                return Stamped::Late;
            }
            std::fs::symlink_metadata(path).map_or(Stamped::Gone, |meta| {
                Stamped::At(crate::graph_cache::file_stamp(&meta))
            })
        },
    );

    let mut files = HashMap::with_capacity(paths.len());
    let mut hashed_files = 0usize;
    let mut hashed_bytes = 0u64;
    let mut hash_buf = [0u8; 4096];
    for (path, stamped) in paths.into_iter().zip(stamps) {
        let stamp = match stamped {
            Stamped::At(stamp) => stamp,
            Stamped::Gone => continue,
            Stamped::Late => {
                truncated = true;
                continue;
            }
        };
        // On Unix, kernel ctime changes on every write/truncate/utimes, so files untouched for
        // >2s on sub-second filesystems never need content hashing before or after the command.
        let needs_hash = match previous {
            Some(before) => before.files.get(path.as_os_str()).is_some_and(|p| {
                p.small_hash.is_some()
                    && p.len == stamp.len
                    && p.mtime_nanos == stamp.mtime_nanos
                    && p.ctime_nanos == stamp.ctime_nanos
                    && p.ino == stamp.ino
            }),
            None => !crate::graph_cache::is_cacheable(stamp, now_nanos),
        };
        let small_hash = if needs_hash
            && stamp.len <= MAX_SMALL_HASH_BYTES
            && hashed_files < MAX_SMALL_HASH_FILES
            && hashed_bytes.saturating_add(stamp.len) <= MAX_SMALL_HASH_TOTAL_BYTES
            && read_allowed.is_none_or(|allowed| allowed(&path))
        {
            let h =
                crate::graph_cache::fnv1a_file(&path, MAX_SMALL_HASH_BYTES as usize, &mut hash_buf);
            if h.is_some() {
                hashed_files += 1;
                hashed_bytes = hashed_bytes.saturating_add(stamp.len);
            }
            h
        } else {
            None
        };

        files.insert(
            path.into_os_string(),
            FileFingerprint {
                len: stamp.len,
                mtime_nanos: stamp.mtime_nanos,
                ctime_nanos: stamp.ctime_nanos,
                ino: stamp.ino,
                small_hash,
            },
        );
    }

    WorkspaceSnapshot {
        begun_nanos: now_nanos,
        files,
        truncated,
    }
}

/// What inspecting one file gave.
enum Stamped {
    At(crate::graph_cache::FileStamp),
    /// It was removed since it was listed, or it cannot be inspected.
    Gone,
    /// The time for the snapshot was over.
    Late,
}

/// The regular files under `root`, without inspecting any, and whether a limit cut the walk short.
fn files_under(root: &Path, late: impl Fn() -> bool) -> (Vec<PathBuf>, bool) {
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .ignore(true)
        .follow_links(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|ft| ft.is_dir())
                || entry
                    .file_name()
                    .to_str()
                    .is_none_or(|name| !SKIPPED_SNAPSHOT_DIRS.contains(&name))
        });
    let mut paths = Vec::new();
    for (idx, entry) in builder.build().enumerate() {
        if idx >= MAX_SNAPSHOT_ENTRIES || (idx > 0 && idx % 64 == 0 && late()) {
            return (paths, true);
        }
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_some_and(|ft| ft.is_file()) {
            paths.push(entry.into_path());
        }
    }
    (paths, false)
}

fn is_gone(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// Whether a file's inode changed after `begun`. The kernel's clock for files may be a few
/// milliseconds behind. A file with no such time counts as changed.
fn changed_since(file: &FileFingerprint, begun: Option<i128>) -> bool {
    const CLOCK_SLACK_NANOS: i128 = 10_000_000;
    match (file.ctime_nanos, begun) {
        (Some(changed), Some(begun)) => changed >= begun - CLOCK_SLACK_NANOS,
        _ => true,
    }
}

pub(super) fn diff_snapshots(
    root: &Path,
    before: &WorkspaceSnapshot,
    after: &WorkspaceSnapshot,
) -> ShellChangeReport {
    let mut added = Vec::new();
    let mut modified = Vec::new();
    for (path, now) in &after.files {
        match before.files.get(path) {
            Some(was) if was == now => {}
            Some(_) => modified.push(path),
            // Missing from a scan that was cut short, and older than it: it was only not seen.
            None if before.truncated && !changed_since(now, before.begun_nanos) => {}
            None => added.push(path),
        }
    }
    // A scan that was cut short did not see every file that is there.
    let deleted = before
        .files
        .keys()
        .filter(|path| !after.files.contains_key(*path))
        .filter(|path| !after.truncated || is_gone(Path::new(path)))
        .collect();
    ShellChangeReport {
        added: shown_names(root, added),
        modified: shown_names(root, modified),
        deleted: shown_names(root, deleted),
        truncated: before.truncated || after.truncated,
    }
}

/// The files' names in the project, in order, without anything that looks like a credential.
fn shown_names(root: &Path, paths: Vec<&OsString>) -> Vec<String> {
    let mut names: Vec<String> = paths
        .into_iter()
        .filter_map(|path| Path::new(path).strip_prefix(root).ok())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
        .iter()
        .map(|name| recode_tape::redact::redact_string(name).0)
        .collect()
}

pub(super) fn format_change_report(report: &ShellChangeReport) -> String {
    let mut lines = Vec::new();
    for path in &report.added {
        lines.push(format!("+ {path}"));
    }
    for path in &report.modified {
        lines.push(format!("M {path}"));
    }
    for path in &report.deleted {
        lines.push(format!("- {path}"));
    }
    let total = lines.len();
    let shown = lines
        .into_iter()
        .take(MAX_DISPLAYED_CHANGED_FILES)
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = format!("\n--- changed files (shell) ---\n{shown}");
    if total > MAX_DISPLAYED_CHANGED_FILES {
        out.push_str(&format!(
            "\n... (+{} more)",
            total - MAX_DISPLAYED_CHANGED_FILES
        ));
    }
    if report.truncated {
        out.push_str("\n(workspace scan truncated by entry/time budget)");
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn cut_short(
        root: &Path,
        mut snapshot: WorkspaceSnapshot,
        missing: &[&str],
    ) -> WorkspaceSnapshot {
        snapshot.truncated = true;
        for path in missing {
            snapshot.files.remove(root.join(path).as_os_str()).unwrap();
        }
        snapshot
    }

    #[test]
    fn a_scan_that_was_cut_short_reports_only_what_the_command_changed() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for name in ["kept", "unseen", "removed"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        std::thread::sleep(Duration::from_millis(30));
        let before = cut_short(root, snapshot_workspace(root, None, None), &["unseen"]);
        let untouched = snapshot_workspace(root, None, Some(&before));
        assert!(diff_snapshots(root, &before, &untouched).is_empty());

        std::fs::remove_file(root.join("removed")).unwrap();
        std::fs::write(root.join("new"), "new").unwrap();
        let after = cut_short(
            root,
            snapshot_workspace(root, None, Some(&before)),
            &["kept"],
        );
        let report = diff_snapshots(root, &before, &after);
        assert_eq!(report.added, ["new"]);
        assert_eq!(report.deleted, ["removed"], "`kept` was only not seen");
        assert!(report.modified.is_empty() && report.truncated);
    }

    #[test]
    fn every_change_among_many_files_is_found() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for index in 0..600 {
            let part = root.join(format!("part{}", index % 7));
            std::fs::create_dir_all(&part).unwrap();
            std::fs::write(part.join(format!("{index}.txt")), "one").unwrap();
        }
        let before = snapshot_workspace(root, None, None);
        assert_eq!(before.files.len(), 600);
        std::fs::write(root.join("part3/3.txt"), "two").unwrap();
        std::fs::remove_file(root.join("part4/599.txt")).unwrap();
        std::fs::write(root.join("part0/new.txt"), "").unwrap();
        let after = snapshot_workspace(root, None, Some(&before));
        let report = diff_snapshots(root, &before, &after);
        assert_eq!(report.modified, ["part3/3.txt"]);
        assert_eq!(report.deleted, ["part4/599.txt"]);
        assert_eq!(report.added, ["part0/new.txt"]);
    }

    #[test]
    fn build_and_temp_artifact_dirs_are_skipped_by_snapshot() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn a() {}\n").unwrap();

        let before = snapshot_workspace(root, None, None);

        // Simulate cargo/pytest/ruff/temp build artifacts created during a command.
        for artifact in [
            ".tmp/cargo-target/debug/deps/crate-abc.rcgu.o",
            "cargo-target/debug/deps/crate-def.rmeta",
            "target/debug/deps/crate-ghi.d",
            ".ruff_cache/0.5/entry",
            ".cache/pip/wheel.whl",
            ".tox/py312/bin/python",
        ] {
            let full = root.join(artifact);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, "artifact").unwrap();
        }
        std::fs::write(root.join("src/lib.rs"), "pub fn a() -> i32 { 1 }\n").unwrap();

        let after = snapshot_workspace(root, None, Some(&before));
        let report = diff_snapshots(root, &before, &after);
        assert_eq!(report.added, Vec::<String>::new());
        assert_eq!(report.deleted, Vec::<String>::new());
        assert_eq!(report.modified, ["src/lib.rs"]);
    }
}
