//! Applying a reviewed plan to the project, one recorded file at a time.

use super::check::{check_matches_current_proposal, check_progress};
use super::journal::record;
use super::target::check_target;
use super::{
    Change, CheckState, ContextStatus, HandoffError, JOURNAL_NAME, Plan, clean_path,
    compare_copied_context, invalid,
};
use recode_core::paths::Dirs;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::Write;
use std::path::Path;

/// Explicitly apply an already reviewed plan. The ID must match a previously displayed plan.
pub fn apply(plan: Plan, expected_id: &str) -> Result<usize, HandoffError> {
    apply_inner(
        plan,
        expected_id,
        ApplyRequirements::default(),
        None,
        |_| Ok(()),
    )
}

/// Apply only if a passed check was observed to match the plan and still matches on recheck.
/// This is local, unauthenticated evidence, not an atomic guarantee or proof of test coverage.
pub fn apply_with_matching_check(plan: Plan, expected_id: &str) -> Result<usize, HandoffError> {
    apply_inner(
        plan,
        expected_id,
        ApplyRequirements {
            check_match: true,
            context_match: false,
        },
        None,
        |_| Ok(()),
    )
}

/// Optional preconditions checked before creating the application journal or writing the project.
#[derive(Clone, Copy, Debug, Default)]
pub struct ApplyRequirements {
    pub check_match: bool,
    pub context_match: bool,
}

/// Apply with explicit check and copied-context requirements. These are unauthenticated,
/// non-atomic observations; copied-context matching does not cover omitted or newly added files.
pub fn apply_with_requirements(
    plan: Plan,
    expected_id: &str,
    home: &Path,
    dirs: Option<&Dirs>,
    requirements: ApplyRequirements,
) -> Result<usize, HandoffError> {
    apply_inner(plan, expected_id, requirements, Some((home, dirs)), |_| {
        Ok(())
    })
}

fn require_matching_check(plan: &Plan) -> Result<(), HandoffError> {
    if plan.check != CheckState::Passed {
        return Err(HandoffError::CheckRequired);
    }
    let require_match = |result| match result {
        Some(true) => Ok(()),
        Some(false) => Err(HandoffError::CheckMismatch),
        None => Err(HandoffError::CheckUnverified),
    };
    require_match(plan.check_matches_current_proposal)?;
    if check_progress(&plan.workspace)? != CheckState::Passed {
        return Err(HandoffError::CheckRequired);
    }
    require_match(check_matches_current_proposal(
        &plan.workspace,
        plan.check,
        &plan.changes,
        || {},
    ))
}

pub(super) fn apply_inner(
    plan: Plan,
    expected_id: &str,
    requirements: ApplyRequirements,
    context: Option<(&Path, Option<&Dirs>)>,
    mut after_write: impl FnMut(usize) -> Result<(), String>,
) -> Result<usize, HandoffError> {
    if plan.id != expected_id {
        return Err(HandoffError::PlanChanged);
    }
    if plan.changes.is_empty() {
        return Err(invalid("there are no changes to apply"));
    }
    if fs::symlink_metadata(plan.workspace.join(JOURNAL_NAME)).is_ok() {
        return Err(HandoffError::AlreadyAttempted);
    }
    if requirements.check_match {
        require_matching_check(&plan)?;
    }
    if requirements.context_match {
        let (home, dirs) = context.ok_or(HandoffError::ContextUnverified)?;
        let report = compare_copied_context(&plan, home, dirs)
            .map_err(|_| HandoffError::ContextUnverified)?;
        match report.status {
            ContextStatus::Identical if report.copied_unchanged_files > 0 => {}
            ContextStatus::Different => return Err(HandoffError::ContextMismatch),
            _ => return Err(HandoffError::ContextUnverified),
        }
    }
    // No project write begins until every target has been checked a second time.
    for change in &plan.changes {
        check_target(&plan.project, change)?;
    }
    let journal_path = plan.workspace.join(JOURNAL_NAME);
    let mut journal = match OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(&journal_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(HandoffError::AlreadyAttempted);
        }
        Err(error) => return Err(error.into()),
    };
    record(
        &mut journal,
        "started",
        Some(&plan.id),
        Some(clean_path(&plan.project)?),
        None,
    )?;
    File::open(&plan.workspace)?.sync_all()?;
    for (index, change) in plan.changes.iter().enumerate() {
        record(&mut journal, "file_started", None, None, Some(&change.path)).map_err(|error| {
            HandoffError::Interrupted {
                path: change.path.clone(),
                reason: error.to_string(),
            }
        })?;
        let result = apply_one(&plan.project, change).and_then(|()| after_write(index));
        if let Err(reason) = result {
            return Err(HandoffError::Interrupted {
                path: change.path.clone(),
                reason,
            });
        }
        record(
            &mut journal,
            "file_finished",
            None,
            None,
            Some(&change.path),
        )
        .map_err(|error| HandoffError::Interrupted {
            path: change.path.clone(),
            reason: error.to_string(),
        })?;
    }
    record(&mut journal, "complete", None, None, None).map_err(|error| {
        HandoffError::Interrupted {
            path: "the final journal record".into(),
            reason: error.to_string(),
        }
    })?;
    Ok(plan.changes.len())
}

fn apply_one(project: &Path, change: &Change) -> Result<(), String> {
    let target = project.join(&change.path);
    let parent = target.parent().ok_or("invalid destination")?;
    let original = check_target(project, change).map_err(|error| error.to_string())?;
    fs::create_dir_all(parent).map_err(|_| "cannot create a parent directory")?;
    // Check again after directory creation and immediately before preparing the replacement.
    if check_target(project, change).map_err(|error| error.to_string())? != original {
        return Err("the destination metadata changed".into());
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "cannot create the temporary file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = original.as_ref().map(|p| p.mode).unwrap_or(change.new_mode);
        if let Some(existing) = &original {
            let metadata = temp
                .as_file()
                .metadata()
                .map_err(|_| "cannot inspect temporary file ownership")?;
            if metadata.uid() != existing.uid || metadata.gid() != existing.gid {
                return Err("cannot preserve the original file ownership".into());
            }
            match (
                recode_ffi::file_has_visible_xattrs(temp.as_file()),
                recode_ffi::file_has_acls(temp.as_file()),
            ) {
                (Ok(false), Ok(false)) => {}
                (Ok(true), _) | (_, Ok(true)) => {
                    return Err("the temporary file inherited extended attributes or ACLs".into());
                }
                (Err(_), _) | (_, Err(_)) => {
                    return Err("cannot verify temporary file attributes".into());
                }
            }
        }
        temp.as_file()
            .set_permissions(Permissions::from_mode(mode))
            .map_err(|_| "cannot set file permissions")?;
    }
    temp.write_all(&change.after)
        .map_err(|_| "cannot write the temporary file")?;
    temp.as_file()
        .sync_all()
        .map_err(|_| "cannot sync the temporary file")?;
    if check_target(project, change).map_err(|error| error.to_string())? != original {
        return Err("the destination metadata changed".into());
    }
    if change.before.is_some() {
        temp.persist(&target)
            .map_err(|_| "cannot replace the original file")?;
    } else {
        temp.persist_noclobber(&target)
            .map_err(|_| "cannot create the new file without replacing another file")?;
    }
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| "cannot sync the destination directory")?;
    Ok(())
}
