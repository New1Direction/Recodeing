//! Review and explicitly apply a finished swarm proposal to a project.
//!
//! A plan binds the target, workspace and exact proposed bytes to an ID. All affected target
//! files are checked before an apply starts. Each replacement is written via a temporary file
//! and recorded in an append-only journal. An interrupted attempt is never retried automatically.
//! This is not a filesystem transaction: concurrent writers can race path checks, and a crash or
//! I/O failure can leave some files applied. The journal and local workspace are trusted inputs.

use super::snapshot;
use recode_core::Coded;
use recode_core::config::GateSettings;
use recode_core::paths::Dirs;
use recode_gate::{GuardDirs, GuardedSet};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

mod applying;
mod check;
mod context;
mod journal;
mod planning;
mod target;

pub use applying::{ApplyRequirements, apply, apply_with_matching_check, apply_with_requirements};
pub use context::{ContextReport, ContextStatus, ContextStop, compare_copied_context};
pub use journal::{ApplyStatus, inspect};
pub use planning::plan;

const PLAN_FORMAT: &str = "recode-swarm-plan@v4";
/// The versioned, machine-readable view of a reviewed plan.
pub const HANDOFF_FORMAT: &str = "recode-swarm-handoff@v1";
const JOURNAL_FORMAT: &str = "recode-swarm-apply@v1";
const JOURNAL_NAME: &str = "apply.jsonl";
const MAX_JOURNAL: u64 = 1024 * 1024;
const MAX_TOTAL_READ: usize = 128 * 1024 * 1024;
const MAX_CHANGES: usize = 200;
const MAX_DIFF: usize = 128 * 1024;
const MAX_FILE_BYTES: u64 = snapshot::MAX_FILE_BYTES;
/// Format of the optional, local copied-context comparison.
pub const CONTEXT_FORMAT: &str = "recode-swarm-context@v3";
pub const CONTEXT_MAX_FILES: usize = 2_000;
pub const CONTEXT_MAX_BYTES: u64 = 16 * 1024 * 1024;
pub const CONTEXT_MAX_SECONDS: u64 = 5;

#[derive(Debug, thiserror::Error)]
pub enum HandoffError {
    #[error("the workspace is not a completed swarm run; inspect it before applying")]
    Incomplete,
    #[error("the most recent requested check failed; inspect the run before applying")]
    CheckFailed,
    #[error("a passed check is required before applying this plan")]
    CheckRequired,
    #[error("the checked input differs from this plan; review and check the proposal again")]
    CheckMismatch,
    #[error("the check input could not be verified against this plan; review the evidence again")]
    CheckUnverified,
    #[error(
        "copied unchanged project context differs from the retained baseline; review it before applying"
    )]
    ContextMismatch,
    #[error(
        "copied unchanged project context could not be fully verified; review the comparison before applying"
    )]
    ContextUnverified,
    #[error("cannot prepare the handoff: {0}")]
    Invalid(String),
    #[error("project conflict at {path}: {reason}")]
    Conflict { path: String, reason: &'static str },
    #[error("the plan ID does not match this workspace and project; review a fresh plan")]
    PlanChanged,
    #[error(
        "an application attempt is already recorded; inspect the workspace before doing anything else"
    )]
    AlreadyAttempted,
    #[error(
        "application stopped while processing {path}; inspect the application journal and project: {reason}"
    )]
    Interrupted { path: String, reason: String },
    #[error("cannot read or write the application journal: {0}")]
    Journal(#[from] std::io::Error),
}

impl Coded for HandoffError {
    fn code(&self) -> &'static str {
        match self {
            Self::Incomplete => "handoff_incomplete",
            Self::CheckFailed => "handoff_check_failed",
            Self::CheckRequired => "handoff_check_required",
            Self::CheckMismatch => "handoff_check_mismatch",
            Self::CheckUnverified => "handoff_check_unverified",
            Self::ContextMismatch => "handoff_context_mismatch",
            Self::ContextUnverified => "handoff_context_unverified",
            Self::Invalid(_) => "handoff_invalid",
            Self::Conflict { .. } => "handoff_conflict",
            Self::PlanChanged => "handoff_plan_changed",
            Self::AlreadyAttempted => "handoff_already_attempted",
            Self::Interrupted { .. } => "handoff_interrupted",
            Self::Journal(_) => "handoff_journal_io",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Passed,
    NotRequested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Update,
    Create,
}

/// Information to display to the person reviewing the plan.
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    new_mode: u32,
}

/// An in-memory, reviewed plan. Proposed bytes are not copied into the journal.
pub struct Plan {
    id: String,
    workspace: PathBuf,
    project: PathBuf,
    check: CheckState,
    check_matches_current_proposal: Option<bool>,
    changes: Vec<Change>,
    copied_context: Vec<CopiedContextFile>,
    diff: String,
    diff_truncated: bool,
}

/// A local, unauthenticated description of the same plan shown to a person.
/// It contains project paths and a potentially sensitive diff; sharing it is explicit.
#[derive(Serialize)]
pub struct PlanHandoff<'a> {
    pub format: &'static str,
    pub plan_id: &'a str,
    pub project: &'a Path,
    pub workspace: &'a Path,
    pub check: HandoffCheck,
    pub changes: Vec<HandoffChange<'a>>,
    pub diff: &'a str,
    pub diff_truncated: bool,
    pub authenticated: bool,
}

/// The phase journal's last check and any local comparison to its recorded input and plan bytes.
#[derive(Serialize)]
pub struct HandoffCheck {
    pub status: CheckState,
    pub matches_current_proposal: Option<bool>,
}

/// Hashes bind the bytes examined for the plan, not any later filesystem state.
#[derive(Serialize)]
pub struct HandoffChange<'a> {
    pub path: &'a str,
    pub kind: ChangeKind,
    pub before_sha256: Option<String>,
    pub after_sha256: String,
    pub new_mode: u32,
}

impl Plan {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }
    pub fn project(&self) -> &Path {
        &self.project
    }
    pub fn check(&self) -> CheckState {
        self.check
    }
    pub fn check_matches_current_proposal(&self) -> Option<bool> {
        self.check_matches_current_proposal
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn diff(&self) -> &str {
        &self.diff
    }
    pub fn diff_truncated(&self) -> bool {
        self.diff_truncated
    }

    /// Export this exact plan without writing to the project or rerunning a check.
    pub fn handoff(&self) -> PlanHandoff<'_> {
        PlanHandoff {
            format: HANDOFF_FORMAT,
            plan_id: &self.id,
            project: &self.project,
            workspace: &self.workspace,
            check: HandoffCheck {
                status: self.check,
                matches_current_proposal: self.check_matches_current_proposal,
            },
            changes: self
                .changes
                .iter()
                .map(|change| HandoffChange {
                    path: &change.path,
                    kind: change.kind,
                    before_sha256: change
                        .before
                        .as_ref()
                        .map(|bytes| hex::encode(recode_ffi::sha256(bytes))),
                    after_sha256: hex::encode(recode_ffi::sha256(&change.after)),
                    new_mode: change.new_mode,
                })
                .collect(),
            diff: &self.diff,
            diff_truncated: self.diff_truncated,
            authenticated: false,
        }
    }
}

#[derive(Serialize)]
struct CopiedContextFile {
    path: String,
    before_sha256: Option<String>,
    mode: u32,
}

fn invalid(reason: impl Into<String>) -> HandoffError {
    HandoffError::Invalid(reason.into())
}

fn clean_text_bytes(bytes: &[u8]) -> Result<(), HandoffError> {
    if bytes.contains(&0) {
        return Err(invalid("a proposed file is binary"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("a proposed file is not UTF-8"))?;
    crate::require_clean(&Value::String(text.to_owned()))
        .map_err(|_| invalid("a proposed file contains credential-like text"))
}

fn clean_path(path: &Path) -> Result<&str, HandoffError> {
    let text = path
        .to_str()
        .ok_or_else(|| invalid("a path is not UTF-8"))?;
    if text.chars().any(char::is_control) {
        return Err(invalid("a path contains control characters"));
    }
    crate::require_clean(&Value::String(text.to_owned()))
        .map_err(|_| invalid("a path contains credential-like text"))?;
    Ok(text)
}

fn guarded(project: &Path, home: &Path, dirs: Option<&Dirs>) -> Result<GuardedSet, HandoffError> {
    let guard_dirs = GuardDirs {
        home: crate::guard_forms(home, project),
        roots: crate::guard_forms(project, project),
        config: dirs
            .map(|dirs| crate::guard_forms(&dirs.config, project))
            .unwrap_or_default(),
        data: dirs
            .map(|dirs| crate::guard_forms(&dirs.data, project))
            .unwrap_or_default(),
    };
    GuardedSet::new(&GateSettings::default(), &guard_dirs, true)
        .map_err(|_| invalid("cannot build protected-file rules"))
}

#[cfg(test)]
mod tests;
