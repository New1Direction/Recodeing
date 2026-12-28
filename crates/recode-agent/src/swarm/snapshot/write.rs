//! Symlink-safe writes for swarm snapshots and diff reports.

use super::{DiffStage, MAX_FILE_BYTES, MAX_TOTAL_BYTES, Snapshot, files, read_file_beneath};
use std::fs;
use std::path::{Path, PathBuf};

pub(in crate::swarm) fn write_diff(
    root: &Path,
    diff: &str,
    truncated: bool,
    stage: DiffStage,
) -> Result<Option<PathBuf>, String> {
    if diff.is_empty() && !truncated {
        return Ok(None);
    }
    let name = match stage {
        DiffStage::Initial => "changes.diff",
        DiffStage::Final => "changes-after-review.diff",
        DiffStage::SinceReview => "changes-since-review.diff",
    };
    let root_held =
        recode_tools::HeldFolder::open(root).map_err(|_| "cannot hold the swarm folder")?;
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
    let mut out = safe_diff.clone();
    if safe_diff != diff {
        out.push_str("\n[terminal control characters replaced in this report]\n");
    }
    if truncated {
        out.push_str("\n[diff truncated; inspect the workspace for all changes]\n");
    }
    root_held
        .write_new_file(Path::new(name), out.as_bytes(), Some(0o600))
        .map_err(|_| "cannot write the diff report")?;
    Ok(Some(root.join(name)))
}

/// Run user-requested checks in a third copy so their byproducts do not change the proposed diff.
pub(in crate::swarm) fn check_copy(snapshot: &Snapshot) -> Result<PathBuf, String> {
    copy_work(snapshot, "check")
}

/// A fresh check copy for the repaired files; the original check copy remains available.
pub(in crate::swarm) fn recheck_copy(snapshot: &Snapshot) -> Result<PathBuf, String> {
    copy_work(snapshot, "check-after-repair")
}

/// Retain the regular files that a host check is about to receive, separately from its writable copy.
pub(in crate::swarm) fn check_reference(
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

/// Freeze the proposed files before an optional repair, so its incremental changes can be reviewed.
pub(in crate::swarm) fn review_copy(snapshot: &Snapshot) -> Result<PathBuf, String> {
    copy_work(snapshot, "review-before-repair")
}

/// Make a separate editable work copy before any helper starts, sharing the frozen baseline.
pub(in crate::swarm) fn editable_sibling(
    snapshot: &Snapshot,
    index: usize,
) -> Result<Snapshot, String> {
    let work = copy_work(snapshot, &format!("edit-work-{index}"))?;
    Ok(Snapshot {
        work,
        ..snapshot.clone()
    })
}

fn copy_work(snapshot: &Snapshot, name: &str) -> Result<PathBuf, String> {
    let root_held = recode_tools::HeldFolder::open(&snapshot.root)
        .map_err(|_| "cannot hold the swarm folder")?;
    let dest_held = root_held
        .create_subdir(std::ffi::OsStr::new(name))
        .map_err(|_| "cannot create the check copy")?;
    let destination = snapshot.root.join(name);
    let source_held =
        recode_tools::HeldFolder::open(&snapshot.work).map_err(|_| "cannot open the swarm copy")?;
    let source_root = source_held
        .open_dir(Path::new(""))
        .map_err(|_| "cannot open the swarm copy")?;
    let source = files(source_held.as_ref())?;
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
        if !recode_tape::redact::is_clean_str(text.as_ref()) {
            return Err("the retained copy contains credential-like text".into());
        }
        dest_held
            .write_new_file(Path::new(name), &bytes, unix_mode(&permissions))
            .map_err(|_| "cannot write a file in the check copy")?;
    }
    Ok(destination)
}

pub(super) fn unix_mode(permissions: &fs::Permissions) -> Option<u32> {
    #[cfg(unix)]
    {
        Some(std::os::unix::fs::PermissionsExt::mode(permissions) & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = permissions;
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::{check_copy, create};
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn write_diff_refuses_a_replaced_root_or_planted_diff_link() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (root, outside) = (top.join("root"), top.join("outside"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();

        // Planted symlink at `changes.diff` must never be followed into `outside`.
        symlink(outside.join("leak.diff"), root.join("changes.diff")).unwrap();
        assert!(write_diff(&root, "+line\n", false, DiffStage::Initial).is_err());
        assert!(!outside.join("leak.diff").exists());

        // Replaced snapshot root must be refused outright.
        fs::remove_dir_all(&root).unwrap();
        symlink(&outside, &root).unwrap();
        assert!(write_diff(&root, "+line\n", false, DiffStage::Final).is_err());
        assert!(!outside.join("changes-after-review.diff").exists());
    }

    #[test]
    fn check_copy_refuses_a_replaced_snapshot_root() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (project, parent, outside) =
            (top.join("project"), top.join("parent"), top.join("outside"));
        for dir in [&project, &parent, &outside] {
            fs::create_dir(dir).unwrap();
        }
        fs::write(project.join("a.txt"), "hello\n").unwrap();
        let snapshot = create(&project, &top, &parent, None).unwrap();

        // Replace `snapshot.root` with a symlink to `outside`; `check_copy` must fail and write nothing there.
        let moved = top.join("moved-root");
        fs::rename(&snapshot.root, &moved).unwrap();
        symlink(&outside, &snapshot.root).unwrap();
        let mutated = Snapshot {
            work: moved.join("work"),
            ..snapshot.clone()
        };
        assert!(check_copy(&mutated).is_err());
        assert!(!outside.join("check").exists());
    }
}
