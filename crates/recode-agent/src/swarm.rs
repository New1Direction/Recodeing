//! A bounded local team: two read-only investigators, one builder, and one reviewer.
//!
//! # Limits
//! Each role uses at most eight model requests. Investigators and reviewer have read-only file
//! tools; the builder has file tools but no shell. Work happens in private copies outside the
//! source tree, not in an OS sandbox. No changes are applied to the source project. The snapshot
//! skips ignored, protected, credential-like, binary, large, symlinked and hard-linked files, and reports its
//! known omissions. Project guidance above the original root is not loaded into the copies.
//! A user may supply one foreground check, which requires an OS sandbox and runs in a third copy;
//! nothing runs a check automatically. Model reviews are claims, not proof of correctness.

mod check;
mod copies;
mod editable;
pub mod handoff;
mod options;
pub mod progress;
mod roles;
mod run;
mod snapshot;
mod worker_fingerprint;
pub mod workers;
use crate::AgentError;
use recode_core::{CancellationToken, Coded, TakeId};
use std::path::PathBuf;

pub(crate) use copies::{compare_edit_overlaps, editable_copy, readonly_copy};
pub(crate) use editable::EditableCopy;
pub use options::{SwarmCheck, SwarmOptions, SwarmProviders};
pub(crate) use roles::{RoleRequests, run_helper_turn};
pub use run::run;
pub use snapshot::SnapshotStats;

pub(crate) const EDIT_OVERLAP_COMPARE_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const EDIT_OVERLAP_COMPARE_SECONDS: u64 = 5;
pub(crate) const EDIT_SOURCE_COMPARE_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const EDIT_SOURCE_COMPARE_SECONDS: u64 = 5;

/// Maximum UTF-8 bytes in a swarm task after credential redaction.
pub const MAX_TASK_BYTES: usize = 16 * 1024;

pub(super) fn restricted_path(path: &std::path::Path) -> bool {
    // Leave invalid traversal or absolute paths to the normal path validator so its existing
    // diagnostic is preserved. The name checks below still refuse protected components.
    if path.components().all(|part| {
        matches!(
            part,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) && recode_core::paths::sensitive_project_path(path)
    {
        return true;
    }
    path.components().any(|part| match part {
        std::path::Component::Normal(name) => {
            snapshot::excluded_directory(name) || snapshot::sensitive_name(name)
        }
        _ => false,
    })
}

/// Do not let a proposed new file replace source content that was omitted from the snapshot.
pub(super) fn check_write_scope(
    work: &std::path::Path,
    source: &std::path::Path,
    baseline: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), &'static str> {
    use std::path::Component;
    let relative = target
        .strip_prefix(work)
        .map_err(|_| "write is outside the swarm copy")?;
    let parts: Vec<_> = relative
        .components()
        .filter_map(|component| match component {
            Component::CurDir => None,
            Component::Normal(name) => Some(Ok(name)),
            _ => Some(Err("invalid swarm write path")),
        })
        .collect::<Result<_, _>>()?;
    if parts.is_empty() {
        return Err("invalid swarm write path");
    }
    let mut current = source.to_path_buf();
    let mut source_file_exists = false;
    for (index, name) in parts.iter().enumerate() {
        current.push(name);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err("source path contains a symlink");
            }
            Ok(metadata) if index + 1 == parts.len() => {
                if !metadata.is_file() {
                    return Err("the source destination is not a regular file");
                }
                source_file_exists = true;
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err("a source path component is not a directory");
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("cannot inspect the source destination"),
        }
    }
    let baseline_exists = match std::fs::symlink_metadata(baseline.join(relative)) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => true,
        Ok(_) => return Err("the baseline destination is not a regular file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Err("cannot inspect the baseline destination"),
    };
    match (baseline_exists, source_file_exists) {
        (false, true) => {
            Err("the source file was omitted from the snapshot; refusing to replace it")
        }
        (true, false) => Err("the source file disappeared after the snapshot"),
        _ => Ok(()),
    }
}

/// Progress a front end can show while roles are working.
pub enum SwarmUpdate<'a> {
    Workspace {
        path: &'a std::path::Path,
        stats: &'a SnapshotStats,
    },
    Phase(&'static str),
    Take {
        role: &'static str,
        id: &'a TakeId,
    },
    Warning(&'a str),
}

/// One role's final report and whether any of its tool calls failed.
#[derive(Clone)]
pub struct RoleReport {
    pub text: String,
    pub tool_errors: usize,
    /// Write or edit calls attempted, including calls later refused by the gate.
    pub write_attempts: usize,
    pub take: Option<TakeId>,
    /// Bounded per-call statuses from any local worker batches requested by this role.
    pub worker_statuses: Vec<String>,
    /// Additional worker statuses omitted from this report because the bound was reached.
    pub worker_statuses_omitted: usize,
}

/// The check tool's redacted result. An error can mean the check failed or could not be run.
#[derive(Clone)]
pub struct CheckReport {
    pub text: String,
    pub is_error: bool,
    pub take: Option<TakeId>,
    /// A repair attempted a write or a content difference was observed after the check.
    pub stale: bool,
    /// A definite process exit was observed, so an explicitly requested recheck is possible.
    pub completed: bool,
    /// A separate retained input copy for a host check, if one was created.
    pub snapshot_stage: Option<progress::CheckedSnapshot>,
}

/// What changed between the first review and the follow-up review.
pub struct RepairReport {
    pub first_review: RoleReport,
    pub first_check: Option<CheckReport>,
    pub changed_paths: Vec<String>,
    pub incremental_diff: String,
    pub incremental_diff_file: Option<PathBuf>,
    pub diff_truncated: bool,
}

/// Work stays in `workspace/work`; `workspace/base` is the frozen copy used for the diff.
pub struct SwarmReport {
    pub workspace: PathBuf,
    pub progress_file: PathBuf,
    pub stats: SnapshotStats,
    pub investigator: RoleReport,
    pub test_scout: RoleReport,
    pub builder: RoleReport,
    pub reviewer: RoleReport,
    pub check: Option<CheckReport>,
    pub repair: Option<RepairReport>,
    pub changed_paths: Vec<String>,
    pub diff: String,
    pub diff_file: Option<PathBuf>,
    pub diff_truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum SwarmError {
    #[error("cannot prepare or compare the swarm workspace: {0}")]
    Workspace(String),
    #[error("{role} failed; the workspace is kept at {workspace}: {source}")]
    Role {
        role: &'static str,
        workspace: PathBuf,
        #[source]
        source: AgentError,
    },
    #[error("the swarm worker stopped unexpectedly; the workspace may need review")]
    Worker,
    #[error("cannot compare the swarm copy; it is kept at {workspace}: {reason}")]
    Compare { workspace: PathBuf, reason: String },
    #[error("cannot write swarm progress records in {workspace}: {source}")]
    Progress {
        workspace: PathBuf,
        #[source]
        source: progress::ProgressError,
    },
    #[error(
        "swarm interrupted; inspect the retained workspace at {workspace}; in-flight outcomes may be unknown and no work was retried"
    )]
    Cancelled { workspace: PathBuf },
    #[error("swarm interrupted before snapshot creation; no model call was made")]
    CancelledBeforeStart,
}

impl Coded for SwarmError {
    fn code(&self) -> &'static str {
        match self {
            Self::Workspace(_) => "swarm_workspace_error",
            Self::Role { .. } => "swarm_role_error",
            Self::Worker => "swarm_worker_error",
            Self::Compare { .. } => "swarm_compare_error",
            Self::Progress { .. } => "swarm_progress_error",
            Self::Cancelled { .. } | Self::CancelledBeforeStart => "swarm_cancelled",
        }
    }
}

fn check_cancelled(options: &SwarmOptions, workspace: &std::path::Path) -> Result<(), SwarmError> {
    if options
        .cancel
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Err(SwarmError::Cancelled {
            workspace: workspace.to_path_buf(),
        });
    }
    Ok(())
}

/// Work on the files of a swarm's workspace, away from the threads that wait for models.
async fn in_background<T: Send + 'static>(
    workspace: &std::path::Path,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, SwarmError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| SwarmError::Worker)?
        .map_err(|reason| SwarmError::Compare {
            workspace: workspace.to_path_buf(),
            reason,
        })
}
