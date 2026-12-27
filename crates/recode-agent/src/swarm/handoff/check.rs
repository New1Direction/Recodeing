//! What the run's own check says about a plan: whether it passed, and on the same bytes.

use super::{Change, CheckState, HandoffError, MAX_FILE_BYTES, MAX_TOTAL_READ};
use crate::swarm::{progress, snapshot};
use std::fs::File;
use std::path::Path;

pub(super) fn check_progress(workspace: &Path) -> Result<CheckState, HandoffError> {
    let summary = progress::inspect(workspace).map_err(|_| HandoffError::Incomplete)?;
    if !summary.complete || summary.incomplete_tail || summary.active.is_some() {
        return Err(HandoffError::Incomplete);
    }
    for phase in [progress::Phase::Build, progress::Phase::Review] {
        if !summary
            .records
            .iter()
            .any(|record| record.phase == phase && record.status == progress::Status::Finished)
        {
            return Err(HandoffError::Incomplete);
        }
    }
    match summary.records.iter().rev().find(|record| {
        record.phase == progress::Phase::Check
            && matches!(
                record.status,
                progress::Status::Finished | progress::Status::Failed
            )
    }) {
        Some(record) if record.status == progress::Status::Failed => Err(HandoffError::CheckFailed),
        Some(_) => Ok(CheckState::Passed),
        None => Ok(CheckState::NotRequested),
    }
}

/// Compare the retained check input with both the current work copy and the bytes in this plan.
/// Missing or inconsistent evidence is unknown; the observations are not atomic or authenticated.
pub(super) fn check_matches_current_proposal(
    workspace: &Path,
    check: CheckState,
    changes: &[Change],
    after_work_comparison: impl FnOnce(),
) -> Option<bool> {
    if check != CheckState::Passed {
        return None;
    }
    let journal = progress::inspect(workspace).ok()?;
    if !journal.complete || journal.incomplete_tail || journal.active.is_some() {
        return None;
    }
    let checks: Vec<_> = journal
        .records
        .iter()
        .filter(|record| {
            record.phase == progress::Phase::Check
                && matches!(
                    record.status,
                    progress::Status::Finished | progress::Status::Failed
                )
        })
        .collect();
    let summary = progress::read_summary(workspace).ok()??;
    let latest = summary.check?;
    if latest.is_error || !latest.completed || latest.stale {
        return None;
    }
    let stage = latest.snapshot_stage?;
    if !matches!(
        (checks.len(), stage),
        (1, progress::CheckedSnapshot::Initial) | (2, progress::CheckedSnapshot::Recheck)
    ) || checks.last()?.status != progress::Status::Finished
    {
        return None;
    }
    let work = workspace.join("work");
    let reference = workspace.join(stage.directory());
    let work_directory = recode_ffi::open_directory(&work).ok()?;
    let directory = recode_ffi::open_directory(&reference).ok()?;
    let work_identity = work_directory.metadata().ok()?;
    let reference_identity = directory.metadata().ok()?;
    if !snapshot::directory_matches(&work, &work_identity)
        || !snapshot::directory_matches(&reference, &reference_identity)
    {
        return None;
    }
    if !snapshot::same_regular_files_with_reference(&work, &reference, &directory).ok()? {
        return Some(false);
    }
    after_work_comparison();
    let result = planned_changes_match_reference(&directory, changes);
    if !snapshot::directory_matches(&work, &work_identity)
        || !snapshot::directory_matches(&reference, &reference_identity)
    {
        return None;
    }
    result
}

#[cfg(unix)]
pub(super) fn planned_changes_match_reference(
    directory: &File,
    changes: &[Change],
) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt;

    let mut read_bytes = 0usize;
    for change in changes {
        let remaining = MAX_TOTAL_READ
            .checked_sub(read_bytes)?
            .checked_sub(change.after.len())?;
        let limit = MAX_FILE_BYTES.min(remaining as u64);
        let (bytes, permissions) =
            snapshot::read_file_beneath(directory, Path::new(&change.path), limit).ok()?;
        read_bytes = read_bytes
            .checked_add(bytes.len())?
            .checked_add(change.after.len())?;
        if bytes != change.after || permissions.mode() & 0o7777 != change.new_mode {
            return Some(false);
        }
    }
    Some(true)
}

#[cfg(not(unix))]
pub(super) fn planned_changes_match_reference(
    _reference: &File,
    _changes: &[Change],
) -> Option<bool> {
    None
}
