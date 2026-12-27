//! Comparing the copied files that a plan does not change with the project as it is now.

use super::{
    CONTEXT_FORMAT, CONTEXT_MAX_BYTES, CONTEXT_MAX_FILES, CONTEXT_MAX_SECONDS, CopiedContextFile,
    HandoffError, MAX_FILE_BYTES, Plan, clean_text_bytes, guarded, invalid,
};
use crate::swarm::{restricted_path, snapshot};
use recode_core::paths::Dirs;
use serde::Serialize;
use std::collections::HashSet;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

/// An aggregate, unauthenticated comparison of unchanged files included in the starting copy.
/// The plan binds their paths and modes and, within limits, fingerprints of clean contents. It
/// does not bind or authenticate the current comparison result.
#[derive(Serialize)]
pub struct ContextReport<'a> {
    pub format: &'static str,
    pub plan_id: &'a str,
    pub scope: &'static str,
    pub compared_attributes: &'static str,
    pub plan_id_binds_scope: bool,
    pub plan_id_binds_context_contents: bool,
    pub plan_id_binds_context: bool,
    pub includes_omitted_files: bool,
    pub includes_project_additions: bool,
    pub includes_directories: bool,
    pub includes_execution_environment: bool,
    pub includes_ownership: bool,
    pub includes_acls_or_extended_attributes: bool,
    pub includes_timestamps: bool,
    pub atomic: bool,
    pub status: ContextStatus,
    pub copied_unchanged_files: usize,
    pub unbound_files: usize,
    pub examined: usize,
    pub identical: usize,
    pub different: usize,
    pub unknown: usize,
    pub unexamined: usize,
    pub stopped_at: Option<ContextStop>,
    pub authenticated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextStatus {
    Identical,
    Different,
    Unknown,
    NoFiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextStop {
    FileLimit,
    ByteLimit,
    TimeLimit,
}

/// Compare only copied baseline files that this plan does not change. No contents are returned.
/// Files omitted from the snapshot, additions, directory state and the execution environment are not
/// covered. Results are unauthenticated and may race filesystem changes.
pub fn compare_copied_context<'a>(
    plan: &'a Plan,
    home: &Path,
    dirs: Option<&Dirs>,
) -> Result<ContextReport<'a>, HandoffError> {
    compare_copied_context_with_limits(
        plan,
        home,
        dirs,
        CONTEXT_MAX_FILES,
        CONTEXT_MAX_BYTES,
        Duration::from_secs(CONTEXT_MAX_SECONDS),
        || {},
    )
}

pub(super) fn compare_copied_context_with_limits<'a>(
    plan: &'a Plan,
    home: &Path,
    dirs: Option<&Dirs>,
    max_files: usize,
    max_bytes: u64,
    deadline: Duration,
    after_inventory: impl FnOnce(),
) -> Result<ContextReport<'a>, HandoffError> {
    let base_path = plan.workspace.join("base");
    let baseline = recode_ffi::open_directory(&base_path)
        .map_err(|_| invalid("cannot open the retained baseline"))?;
    let project = recode_ffi::open_directory(&plan.project)
        .map_err(|_| invalid("cannot open the target project"))?;
    let baseline_identity = baseline
        .metadata()
        .map_err(|_| invalid("cannot inspect the retained baseline"))?;
    let project_identity = project
        .metadata()
        .map_err(|_| invalid("cannot inspect the target project"))?;
    if !snapshot::directory_matches(&base_path, &baseline_identity)
        || !snapshot::directory_matches(&plan.project, &project_identity)
    {
        return Err(invalid("a context directory changed during comparison"));
    }
    let guard = guarded(&plan.project, home, dirs)?;
    let names = snapshot::files(&base_path).map_err(invalid)?;
    after_inventory();
    let changed: HashSet<_> = plan
        .changes
        .iter()
        .map(|change| change.path.as_str())
        .collect();
    let candidates: Vec<_> = names
        .keys()
        .filter(|name| !changed.contains(name.as_str()))
        .collect();
    if candidates.len() != plan.copied_context.len()
        || candidates
            .iter()
            .map(|name| name.as_str())
            .ne(plan.copied_context.iter().map(|entry| entry.path.as_str()))
    {
        return Err(invalid(
            "the retained copied-context scope changed; review a fresh plan",
        ));
    }
    let total = plan.copied_context.len();
    let unbound = plan
        .copied_context
        .iter()
        .filter(|entry| entry.before_sha256.is_none())
        .count();
    let mut report = ContextReport {
        format: CONTEXT_FORMAT,
        plan_id: plan.id(),
        scope: "copied_unchanged_regular_files",
        compared_attributes: "contents_and_unix_mode_bits",
        plan_id_binds_scope: true,
        plan_id_binds_context_contents: total > 0 && unbound == 0,
        plan_id_binds_context: false,
        includes_omitted_files: false,
        includes_project_additions: false,
        includes_directories: false,
        includes_execution_environment: false,
        includes_ownership: false,
        includes_acls_or_extended_attributes: false,
        includes_timestamps: false,
        atomic: false,
        status: ContextStatus::NoFiles,
        copied_unchanged_files: total,
        unbound_files: unbound,
        examined: 0,
        identical: 0,
        different: 0,
        unknown: 0,
        unexamined: total,
        stopped_at: None,
        authenticated: false,
    };
    let start = Instant::now();
    let mut remaining = max_bytes;
    for entry in &plan.copied_context {
        if report.examined == max_files {
            report.stopped_at = Some(ContextStop::FileLimit);
            break;
        }
        if start.elapsed() >= deadline {
            report.stopped_at = Some(ContextStop::TimeLimit);
            break;
        }
        let relative = Path::new(&entry.path);
        let target = plan.project.join(relative);
        let normal = recode_gate::paths::normalize(&target, &plan.project);
        let result = if restricted_path(relative) || guard.check(&normal).is_some() {
            ContextFile::Unknown
        } else {
            compare_context_file(&baseline, &project, entry, &mut remaining)
        };
        match result {
            ContextFile::Identical => report.identical += 1,
            ContextFile::Different => report.different += 1,
            ContextFile::Unknown => report.unknown += 1,
            ContextFile::ByteLimit => {
                report.stopped_at = Some(ContextStop::ByteLimit);
                break;
            }
        }
        report.examined += 1;
    }
    report.unexamined = total - report.examined;
    report.status = if total == 0 {
        ContextStatus::NoFiles
    } else if report.different > 0 {
        ContextStatus::Different
    } else if report.unknown > 0 || report.unexamined > 0 {
        ContextStatus::Unknown
    } else {
        ContextStatus::Identical
    };
    if !snapshot::directory_matches(&base_path, &baseline_identity)
        || !snapshot::directory_matches(&plan.project, &project_identity)
    {
        return Err(invalid("a context directory changed during comparison"));
    }
    Ok(report)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ContextFile {
    Identical,
    Different,
    Unknown,
    ByteLimit,
}

#[cfg(unix)]
fn compare_context_file(
    baseline: &File,
    project: &File,
    entry: &CopiedContextFile,
    remaining: &mut u64,
) -> ContextFile {
    compare_context_file_inner(baseline, project, entry, remaining, || {})
}

#[cfg(not(unix))]
fn compare_context_file(
    _baseline: &File,
    _project: &File,
    _entry: &CopiedContextFile,
    _remaining: &mut u64,
) -> ContextFile {
    ContextFile::Unknown
}

#[cfg(unix)]
pub(super) fn compare_context_file_inner(
    baseline: &File,
    project: &File,
    entry: &CopiedContextFile,
    remaining: &mut u64,
    after_metadata: impl FnOnce(),
) -> ContextFile {
    use std::os::unix::fs::PermissionsExt;

    let Some(expected_digest) = &entry.before_sha256 else {
        return ContextFile::Unknown;
    };
    let relative = Path::new(&entry.path);
    let Ok(before) = recode_ffi::open_regular_beneath(baseline, relative) else {
        return ContextFile::Unknown;
    };
    let current = match recode_ffi::open_regular_beneath(project, relative) {
        Ok(file) => Some(file),
        Err(recode_ffi::NativeError::Native { os_error, .. })
            if os_error != 0
                && std::io::Error::from_raw_os_error(os_error).kind()
                    == std::io::ErrorKind::NotFound =>
        {
            None
        }
        Err(_) => return ContextFile::Unknown,
    };
    let Ok(before_meta) = before.metadata() else {
        return ContextFile::Unknown;
    };
    if before_meta.len() > MAX_FILE_BYTES || before_meta.permissions().mode() & 0o7777 != entry.mode
    {
        return ContextFile::Unknown;
    }
    let current_meta = match current.as_ref().map(File::metadata).transpose() {
        Ok(meta) => meta,
        Err(_) => return ContextFile::Unknown,
    };
    let metadata_differs = current_meta.as_ref().is_none_or(|meta| {
        before_meta.len() != meta.len() || meta.permissions().mode() & 0o7777 != entry.mode
    });
    let needed = before_meta.len().checked_add(1).and_then(|size| {
        if metadata_differs {
            Some(size)
        } else {
            size.checked_mul(2)
        }
    });
    let Some(needed) = needed else {
        return ContextFile::Unknown;
    };
    if needed > *remaining {
        return ContextFile::ByteLimit;
    }
    *remaining -= needed;
    after_metadata();
    let Ok((before, before_read_meta)) =
        snapshot::read_open_with_metadata(before, before_meta.len())
    else {
        return ContextFile::Unknown;
    };
    if before.len() as u64 != before_meta.len()
        || !snapshot::unchanged_read_metadata(&before_meta, &before_read_meta)
        || clean_text_bytes(&before).is_err()
        || hex::encode(recode_ffi::sha256(&before)) != *expected_digest
    {
        return ContextFile::Unknown;
    }
    if metadata_differs {
        return ContextFile::Different;
    }
    let (Some(current), Some(current_meta)) = (current, current_meta) else {
        return ContextFile::Unknown;
    };
    let Ok((current, current_read_meta)) =
        snapshot::read_open_with_metadata(current, current_meta.len())
    else {
        return ContextFile::Unknown;
    };
    if current.len() as u64 != current_meta.len()
        || !snapshot::unchanged_read_metadata(&current_meta, &current_read_meta)
    {
        return ContextFile::Unknown;
    }
    if before == current {
        ContextFile::Identical
    } else {
        ContextFile::Different
    }
}
