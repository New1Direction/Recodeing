//! Review and explicitly apply a finished swarm proposal to a project.
//!
//! A plan binds the target, workspace and exact proposed bytes to an ID. All affected target
//! files are checked before an apply starts. Each replacement is written via a temporary file
//! and recorded in an append-only journal. An interrupted attempt is never retried automatically.
//! This is not a filesystem transaction: concurrent writers can race path checks, and a crash or
//! I/O failure can leave some files applied. The journal and local workspace are trusted inputs.

use super::{progress, restricted_path, snapshot};
use recode_core::Coded;
use recode_core::config::GateSettings;
use recode_core::paths::Dirs;
use recode_gate::{GuardDirs, GuardedSet};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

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

fn compare_copied_context_with_limits<'a>(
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
enum ContextFile {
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

#[cfg(unix)]
fn compare_context_file_inner(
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

#[cfg(not(unix))]
fn compare_context_file(
    _baseline: &File,
    _project: &File,
    _entry: &CopiedContextFile,
    _remaining: &mut u64,
) -> ContextFile {
    ContextFile::Unknown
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
struct Seal<'a> {
    format: &'static str,
    workspace: &'a str,
    project: &'a str,
    check: CheckState,
    check_matches_current_proposal: Option<bool>,
    copied_context: &'a [CopiedContextFile],
    changes: Vec<SealChange<'a>>,
}

#[derive(Serialize)]
struct CopiedContextFile {
    path: String,
    before_sha256: Option<String>,
    mode: u32,
}

struct ContextFingerprintBudget {
    remaining_files: usize,
    remaining_bytes: u64,
}

impl ContextFingerprintBudget {
    fn capture(&mut self, bytes: &[u8]) -> Option<String> {
        let size = u64::try_from(bytes.len()).ok()?;
        if self.remaining_files == 0 || size > self.remaining_bytes {
            return None;
        }
        self.remaining_files -= 1;
        self.remaining_bytes -= size;
        // Never hash unscanned, binary or credential-like retained content.
        clean_text_bytes(bytes).ok()?;
        Some(hex::encode(recode_ffi::sha256(bytes)))
    }
}

#[derive(Serialize)]
struct SealChange<'a> {
    path: &'a str,
    before_sha256: Option<String>,
    after_sha256: String,
    new_mode: u32,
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

fn check_progress(workspace: &Path) -> Result<CheckState, HandoffError> {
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
fn check_matches_current_proposal(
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
fn planned_changes_match_reference(directory: &File, changes: &[Change]) -> Option<bool> {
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
fn planned_changes_match_reference(_reference: &File, _changes: &[Change]) -> Option<bool> {
    None
}

/// Compare the retained proposal with an explicitly selected project, without changing either.
/// This checks only files the proposal changes; other project files may have changed.
pub fn plan(
    workspace: &Path,
    project: &Path,
    home: &Path,
    dirs: Option<&Dirs>,
) -> Result<Plan, HandoffError> {
    plan_inner(workspace, project, home, dirs, || {}, || {}, || {})
}

fn plan_inner(
    workspace: &Path,
    project: &Path,
    home: &Path,
    dirs: Option<&Dirs>,
    after_check: impl FnOnce(),
    after_changes: impl FnOnce(),
    after_work_comparison: impl FnOnce(),
) -> Result<Plan, HandoffError> {
    if !cfg!(unix) {
        return Err(invalid("handoff currently requires Unix metadata checks"));
    }
    let workspace = workspace
        .canonicalize()
        .map_err(|_| invalid("cannot open the swarm workspace"))?;
    let project = project
        .canonicalize()
        .map_err(|_| invalid("cannot open the target project"))?;
    clean_path(&workspace)?;
    clean_path(&project)?;
    if !workspace.is_dir()
        || !project.is_dir()
        || workspace.starts_with(&project)
        || project.starts_with(&workspace)
    {
        return Err(invalid(
            "workspace and project must be separate directories",
        ));
    }
    let check = check_progress(&workspace)?;
    after_check();
    let guard = guarded(&project, home, dirs)?;
    let base = workspace.join("base");
    let work = workspace.join("work");
    for root in [&base, &work] {
        let meta = fs::symlink_metadata(root).map_err(|_| invalid("a retained copy is missing"))?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(invalid("a retained copy is not a directory"));
        }
    }
    let base_root = recode_ffi::open_directory(&base)
        .map_err(|_| invalid("cannot open the retained baseline"))?;
    let work_root = recode_ffi::open_directory(&work)
        .map_err(|_| invalid("cannot open the retained proposal"))?;
    let before = snapshot::files(&base).map_err(invalid)?;
    let after = snapshot::files(&work).map_err(invalid)?;
    let names: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
    let mut total = 0usize;
    let mut changes = Vec::new();
    let mut copied_context = Vec::new();
    let mut context_budget = ContextFingerprintBudget {
        remaining_files: CONTEXT_MAX_FILES,
        remaining_bytes: CONTEXT_MAX_BYTES,
    };
    let mut diff = String::new();
    let mut diff_truncated = false;
    for name in names {
        let relative = Path::new(&name);
        let old_entry = if before.contains_key(&name) {
            Some(
                snapshot::read_file_beneath(&base_root, relative, MAX_FILE_BYTES)
                    .map_err(invalid)?,
            )
        } else {
            None
        };
        let new_entry = if after.contains_key(&name) {
            Some(
                snapshot::read_file_beneath(&work_root, relative, MAX_FILE_BYTES)
                    .map_err(invalid)?,
            )
        } else {
            None
        };
        #[cfg(unix)]
        if let (Some((_, old_permissions)), Some((_, new_permissions))) = (&old_entry, &new_entry) {
            use std::os::unix::fs::PermissionsExt;
            if old_permissions.mode() & 0o7777 != new_permissions.mode() & 0o7777 {
                return Err(invalid(
                    "permission changes for existing files are unsupported",
                ));
            }
        }
        let (old, old_permissions) = match old_entry {
            Some((bytes, permissions)) => (Some(bytes), Some(permissions)),
            None => (None, None),
        };
        let (new, new_permissions) = match new_entry {
            Some((bytes, permissions)) => (Some(bytes), Some(permissions)),
            None => (None, None),
        };
        total = total
            .checked_add(old.as_ref().map_or(0, Vec::len))
            .and_then(|n| n.checked_add(new.as_ref().map_or(0, Vec::len)))
            .ok_or_else(|| invalid("retained copies exceed the read limit"))?;
        if total > MAX_TOTAL_READ {
            return Err(invalid("retained copies exceed the read limit"));
        }
        if old == new {
            if let (Some(bytes), Some(permissions)) = (&old, &old_permissions) {
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    permissions.mode() & 0o7777
                };
                #[cfg(not(unix))]
                return Err(invalid("handoff requires Unix-style permissions"));
                let normal = recode_gate::paths::normalize(&project.join(relative), &project);
                let before_sha256 = if restricted_path(relative) || guard.check(&normal).is_some() {
                    None
                } else {
                    context_budget.capture(bytes)
                };
                copied_context.push(CopiedContextFile {
                    path: name,
                    before_sha256,
                    mode,
                });
            }
            continue;
        }
        snapshot::check_large_diff_lines(
            old.as_deref().unwrap_or_default(),
            new.as_deref().unwrap_or_default(),
        )
        .map_err(invalid)?;
        if changes.len() == MAX_CHANGES {
            return Err(invalid("more than 200 files changed"));
        }
        if snapshot::safe_relative(relative).as_deref() != Some(name.as_str())
            || restricted_path(relative)
        {
            return Err(invalid("a proposed path is protected or unsupported"));
        }
        let target = project.join(relative);
        let normal = recode_gate::paths::normalize(&target, &project);
        if guard.check(&normal).is_some() {
            return Err(invalid("a proposed path is protected"));
        }
        let new = new.ok_or_else(|| invalid("file deletions are not supported by handoff"))?;
        if let Some(old) = &old {
            clean_text_bytes(old)?;
        }
        clean_text_bytes(&new)?;
        #[cfg(unix)]
        let new_mode = {
            use std::os::unix::fs::PermissionsExt;
            let permissions =
                new_permissions.ok_or_else(|| invalid("a proposed file is missing"))?;
            if permissions.mode() & 0o7000 != 0 {
                return Err(invalid("special permission bits are unsupported"));
            }
            permissions.mode() & 0o777
        };
        #[cfg(not(unix))]
        return Err(invalid("handoff requires Unix-style permissions"));
        let old_label = if old.is_some() {
            format!("a/{name}")
        } else {
            "/dev/null".to_string()
        };
        let new_label = format!("b/{name}");
        let patch = recode_ffi::diff_unified(
            old.as_deref().unwrap_or_default(),
            &new,
            &old_label,
            &new_label,
        )
        .map_err(|_| invalid("cannot prepare the diff"))?;
        let text = if patch.text.is_empty() {
            format!("[{name}: empty file created]\n")
        } else {
            patch.text
        };
        if diff.len().saturating_add(text.len()) > MAX_DIFF {
            diff_truncated = true;
        } else if !diff_truncated {
            diff.push_str(&text);
        }
        let kind = if old.is_some() {
            ChangeKind::Update
        } else {
            ChangeKind::Create
        };
        let change = Change {
            path: name,
            kind,
            before: old,
            after: new,
            new_mode,
        };
        check_target(&project, &change)?;
        changes.push(change);
    }
    after_changes();
    let check_matches_current_proposal =
        check_matches_current_proposal(&workspace, check, &changes, after_work_comparison);
    let seal = Seal {
        format: PLAN_FORMAT,
        workspace: clean_path(&workspace)?,
        project: clean_path(&project)?,
        check,
        check_matches_current_proposal,
        copied_context: &copied_context,
        changes: changes
            .iter()
            .map(|change| SealChange {
                path: &change.path,
                before_sha256: change
                    .before
                    .as_ref()
                    .map(|bytes| hex::encode(recode_ffi::sha256(bytes))),
                after_sha256: hex::encode(recode_ffi::sha256(&change.after)),
                new_mode: change.new_mode,
            })
            .collect(),
    };
    let encoded =
        serde_json::to_vec(&seal).map_err(|_| invalid("cannot encode the handoff plan"))?;
    crate::require_clean(&Value::String(diff.clone()))
        .map_err(|_| invalid("the proposed diff contains credential-like text"))?;
    let id = hex::encode(recode_ffi::sha256(&encoded));
    Ok(Plan {
        id,
        workspace,
        project,
        check,
        check_matches_current_proposal,
        changes,
        copied_context,
        diff,
        diff_truncated,
    })
}

/// Check every existing component for links and compare the target with the retained baseline.
/// These checks are not atomic with later writes; unrelated concurrent writers must be stopped.
#[derive(Debug, PartialEq, Eq)]
struct ExistingMetadata {
    mode: u32,
    uid: u32,
    gid: u32,
    device: u64,
    inode: u64,
}

/// Open an existing target beneath the project without following path links.
fn open_target_file(project: &Path, change: &Change) -> Result<File, HandoffError> {
    let unavailable = || HandoffError::Conflict {
        path: change.path.clone(),
        reason: "cannot read the original file",
    };
    let directory = recode_ffi::open_directory(project).map_err(|_| unavailable())?;
    recode_ffi::open_regular_beneath(&directory, Path::new(&change.path)).map_err(|_| unavailable())
}

fn check_target(project: &Path, change: &Change) -> Result<Option<ExistingMetadata>, HandoffError> {
    let relative = Path::new(&change.path);
    let parts: Vec<_> = relative.components().collect();
    let mut path = project.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err(invalid("invalid project path"));
        };
        path.push(name);
        let last = index + 1 == parts.len();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return if change.before.is_some() {
                    Err(HandoffError::Conflict {
                        path: change.path.clone(),
                        reason: "the original file is missing",
                    })
                } else {
                    Ok(None)
                };
            }
            Err(_) => {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "cannot inspect the destination",
                });
            }
        };
        if metadata.file_type().is_symlink() {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the destination contains a symlink",
            });
        }
        if !last {
            if !metadata.is_dir() {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "a parent is not a directory",
                });
            }
            continue;
        }
        if !metadata.is_file() {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the destination is not a regular file",
            });
        }
        let Some(expected) = &change.before else {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "a new-file destination already exists",
            });
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mode = metadata.permissions().mode();
            if mode & 0o7000 != 0 || mode & 0o222 == 0 {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "special or read-only permissions are unsupported",
                });
            }
            if metadata.nlink() != 1 {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "hard-linked files are unsupported",
                });
            }
        }
        let file = open_target_file(project, change)?;
        let opened = file.metadata().map_err(|_| HandoffError::Conflict {
            path: change.path.clone(),
            reason: "cannot inspect the original file",
        })?;
        #[cfg(unix)]
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        #[cfg(unix)]
        if !opened.is_file()
            || opened.dev() != metadata.dev()
            || opened.ino() != metadata.ino()
            || opened.nlink() != 1
            || opened.mode() != metadata.mode()
            || opened.uid() != metadata.uid()
            || opened.gid() != metadata.gid()
        {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the original file changed while being inspected",
            });
        }
        match (
            recode_ffi::file_has_visible_xattrs(&file),
            recode_ffi::file_has_acls(&file),
        ) {
            (Ok(false), Ok(false)) => {}
            (Ok(true), _) | (_, Ok(true)) => {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "visible extended attributes or ACLs are unsupported",
                });
            }
            (Err(_), _) | (_, Err(_)) => {
                return Err(HandoffError::Conflict {
                    path: change.path.clone(),
                    reason: "cannot verify extended attributes",
                });
            }
        }
        let mut current = Vec::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut current)
            .map_err(|_| HandoffError::Conflict {
                path: change.path.clone(),
                reason: "cannot read the original file",
            })?;
        if current.len() as u64 > MAX_FILE_BYTES {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the original file exceeds the size limit",
            });
        }
        if &current != expected {
            return Err(HandoffError::Conflict {
                path: change.path.clone(),
                reason: "the original file has changed since the snapshot",
            });
        }
        #[cfg(unix)]
        return Ok(Some(ExistingMetadata {
            mode: metadata.permissions().mode() & 0o777,
            uid: metadata.uid(),
            gid: metadata.gid(),
            device: metadata.dev(),
            inode: metadata.ino(),
        }));
        #[cfg(not(unix))]
        return Err(invalid("handoff requires Unix-style metadata"));
    }
    Err(invalid("empty project path"))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
}

fn record(
    file: &mut File,
    event: &str,
    plan_id: Option<&str>,
    project: Option<&str>,
    path: Option<&str>,
) -> Result<(), HandoffError> {
    let entry = Record {
        format: JOURNAL_FORMAT.into(),
        event: event.into(),
        plan_id: plan_id.map(str::to_owned),
        project: project.map(str::to_owned),
        path: path.map(str::to_owned),
    };
    let mut bytes =
        serde_json::to_vec(&entry).map_err(|_| invalid("cannot encode application journal"))?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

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

fn apply_inner(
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

/// Read-only state of an application attempt. An unfinished or torn journal is never replayed.
#[derive(Serialize)]
pub struct ApplyStatus {
    pub plan_id: Option<String>,
    pub project: Option<String>,
    pub applied: Vec<String>,
    pub active: Option<String>,
    pub complete: bool,
    pub incomplete_tail: bool,
}

pub fn inspect(workspace: &Path) -> Result<Option<ApplyStatus>, HandoffError> {
    let mut bytes = match progress::read_workspace_file(workspace, JOURNAL_NAME, MAX_JOURNAL) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(None),
        Err(progress::ProgressError::Io(error)) => return Err(error.into()),
        Err(_) => return Err(invalid("application journal is not safely readable")),
    };
    let incomplete_tail = !bytes.is_empty() && bytes.last() != Some(&b'\n');
    if incomplete_tail {
        bytes.truncate(
            bytes
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |i| i + 1),
        );
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid("invalid application journal"))?;
    let mut status: Option<ApplyStatus> = None;
    let mut seen = HashSet::new();
    for line in text.lines() {
        let item: Record =
            serde_json::from_str(line).map_err(|_| invalid("invalid application journal"))?;
        if item.format != JOURNAL_FORMAT {
            return Err(invalid("unsupported application journal"));
        }
        match (item.event.as_str(), &mut status) {
            ("started", None) if item.path.is_none() => {
                let id = item.plan_id.ok_or_else(|| invalid("missing plan ID"))?;
                let project = item
                    .project
                    .ok_or_else(|| invalid("missing project path"))?;
                if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(invalid("invalid plan ID"));
                }
                if !Path::new(&project).is_absolute() {
                    return Err(invalid("invalid application project path"));
                }
                clean_path(Path::new(&project))?;
                status = Some(ApplyStatus {
                    plan_id: Some(id),
                    project: Some(project),
                    applied: Vec::new(),
                    active: None,
                    complete: false,
                    incomplete_tail,
                });
            }
            ("file_started", Some(state))
                if !state.complete
                    && state.active.is_none()
                    && item.plan_id.is_none()
                    && item.project.is_none() =>
            {
                let path = item
                    .path
                    .ok_or_else(|| invalid("missing application path"))?;
                if snapshot::safe_relative(Path::new(&path)).as_deref() != Some(path.as_str())
                    || restricted_path(Path::new(&path))
                    || !seen.insert(path.clone())
                {
                    return Err(invalid("invalid application path"));
                }
                state.active = Some(path);
            }
            ("file_finished", Some(state))
                if !state.complete
                    && item.plan_id.is_none()
                    && item.project.is_none()
                    && item.path == state.active
                    && state.active.is_some() =>
            {
                if let Some(path) = state.active.take() {
                    state.applied.push(path);
                }
            }
            ("complete", Some(state))
                if !state.complete
                    && state.active.is_none()
                    && item.plan_id.is_none()
                    && item.project.is_none()
                    && item.path.is_none() =>
            {
                state.complete = true;
            }
            _ => return Err(invalid("invalid application journal sequence")),
        }
    }
    Ok(Some(status.unwrap_or(ApplyStatus {
        plan_id: None,
        project: None,
        applied: Vec::new(),
        active: None,
        complete: false,
        incomplete_tail,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Fixture {
        temp: tempfile::TempDir,
        workspace: PathBuf,
        project: PathBuf,
    }

    impl Fixture {
        fn new(check: Option<bool>) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let workspace = temp.path().join("swarm");
            let project = temp.path().join("project");
            fs::create_dir(&workspace).unwrap();
            fs::create_dir(&project).unwrap();
            fs::create_dir(workspace.join("base")).unwrap();
            fs::create_dir(workspace.join("work")).unwrap();
            let mut writer = progress::Writer::create(&workspace).unwrap();
            writer
                .record(progress::Phase::Build, progress::Status::Started)
                .unwrap();
            writer
                .record(progress::Phase::Build, progress::Status::Finished)
                .unwrap();
            if let Some(passed) = check {
                writer
                    .record(progress::Phase::Check, progress::Status::Started)
                    .unwrap();
                writer
                    .record(
                        progress::Phase::Check,
                        if passed {
                            progress::Status::Finished
                        } else {
                            progress::Status::Failed
                        },
                    )
                    .unwrap();
            }
            writer
                .record(progress::Phase::Review, progress::Status::Started)
                .unwrap();
            writer
                .record(progress::Phase::Review, progress::Status::Finished)
                .unwrap();
            writer
                .record(progress::Phase::Run, progress::Status::Complete)
                .unwrap();
            Self {
                temp,
                workspace,
                project,
            }
        }
        fn put(&self, directory: &str, name: &str, text: &str) {
            let root = match directory {
                "project" => self.project.clone(),
                other => self.workspace.join(other),
            };
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn plan(&self) -> Result<Plan, HandoffError> {
            plan(&self.workspace, &self.project, self.temp.path(), None)
        }
    }

    fn checked_fixture() -> Fixture {
        let f = Fixture::new(Some(true));
        f.put("base", "file.c", "old\n");
        f.put("project", "file.c", "old\n");
        f.put("work", "file.c", "checked\n");
        f.put("check-reference", "file.c", "checked\n");
        let role = serde_json::json!({
            "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
        });
        let summary = serde_json::json!({
            "format": "recode-swarm-summary@v2", "investigator": role,
            "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
            "check": {"is_error": false, "completed": true, "stale": false,
                      "snapshot_stage": "initial"}
        });
        fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
        f
    }

    #[test]
    fn copied_context_reports_drift_and_unavailable_files_without_contents() {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        let original_context = "x".repeat(40);
        for directory in ["base", "work", "project"] {
            f.put(directory, "context.txt", &original_context);
        }
        let plan = f.plan().unwrap();
        let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(context.status, ContextStatus::Identical);
        assert_eq!(context.copied_unchanged_files, 1);
        assert_eq!(
            (
                context.examined,
                context.identical,
                context.different,
                context.unknown
            ),
            (1, 1, 0, 0)
        );
        assert_eq!(context.unexamined, 0);

        let target = f.project.join("context.txt");
        let original_mode = fs::metadata(&target).unwrap().permissions().mode();
        fs::set_permissions(&target, Permissions::from_mode(original_mode ^ 0o100)).unwrap();
        let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(context.status, ContextStatus::Different);
        fs::set_permissions(&target, Permissions::from_mode(original_mode)).unwrap();

        let fake_secret = format!("ghp_{}", "a".repeat(36));
        f.put("project", "context.txt", &fake_secret);
        let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(context.status, ContextStatus::Different);
        assert_eq!(context.different, 1);
        let rendered = serde_json::to_string(&context).unwrap();
        assert!(!rendered.contains(&fake_secret));
        assert!(!rendered.contains("context.txt"));
        assert!(!rendered.contains(&original_context));

        fs::remove_file(f.project.join("context.txt")).unwrap();
        let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(context.status, ContextStatus::Different);
        let outside = f.temp.path().join("outside");
        fs::write(&outside, &original_context).unwrap();
        fs::hard_link(&outside, f.project.join("context.txt")).unwrap();
        let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(context.status, ContextStatus::Unknown);
        assert_eq!(context.unknown, 1);
    }

    #[test]
    fn copied_context_keeps_limits_and_empty_scope_explicit() {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        let plan = f.plan().unwrap();
        let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(context.status, ContextStatus::NoFiles);
        assert_eq!(context.copied_unchanged_files, 0);
        assert!(!context.plan_id_binds_context_contents);
        assert_eq!(context.unbound_files, 0);

        for directory in ["base", "work", "project"] {
            f.put(directory, "context.txt", "unchanged\n");
        }
        let plan = f.plan().unwrap();
        let limited = compare_copied_context_with_limits(
            &plan,
            f.temp.path(),
            None,
            0,
            1024,
            Duration::from_secs(5),
            || {},
        )
        .unwrap();
        assert_eq!(limited.status, ContextStatus::Unknown);
        assert_eq!(limited.stopped_at, Some(ContextStop::FileLimit));
        assert_eq!((limited.examined, limited.unexamined), (0, 1));
        let limited = compare_copied_context_with_limits(
            &plan,
            f.temp.path(),
            None,
            1,
            1,
            Duration::from_secs(5),
            || {},
        )
        .unwrap();
        assert_eq!(limited.status, ContextStatus::Unknown);
        assert_eq!(limited.stopped_at, Some(ContextStop::ByteLimit));
        assert_eq!((limited.examined, limited.unexamined), (0, 1));
        let limited = compare_copied_context_with_limits(
            &plan,
            f.temp.path(),
            None,
            1,
            1024,
            Duration::ZERO,
            || {},
        )
        .unwrap();
        assert_eq!(limited.status, ContextStatus::Unknown);
        assert_eq!(limited.stopped_at, Some(ContextStop::TimeLimit));

        for directory in ["base", "work", "project"] {
            f.put(directory, "z-context.txt", "also unchanged\n");
        }
        let plan = f.plan().unwrap();
        f.put("project", "context.txt", "different size\n");
        let limited = compare_copied_context_with_limits(
            &plan,
            f.temp.path(),
            None,
            1,
            1024,
            Duration::from_secs(5),
            || {},
        )
        .unwrap();
        assert_eq!(limited.status, ContextStatus::Different);
        assert_eq!((limited.different, limited.unexamined), (1, 1));
        assert_eq!(limited.stopped_at, Some(ContextStop::FileLimit));
    }

    #[test]
    fn copied_context_does_not_read_protected_paths() {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, ".env", "sensitive-test-data\n");
        }
        let plan = f.plan().unwrap();
        let context = compare_copied_context(&plan, f.temp.path(), None).unwrap();
        assert_eq!(context.status, ContextStatus::Unknown);
        assert_eq!(context.unknown, 1);
        assert_eq!(context.unbound_files, 1);
        assert!(plan.copied_context[0].before_sha256.is_none());
        let rendered = serde_json::to_string(&context).unwrap();
        assert!(!rendered.contains(".env"));
        assert!(!rendered.contains("sensitive-test-data"));
    }

    #[test]
    fn copied_context_reports_unknown_if_both_files_shrink_during_reading() {
        let temp = tempfile::tempdir().unwrap();
        let baseline_path = temp.path().join("base");
        let project_path = temp.path().join("project");
        fs::create_dir(&baseline_path).unwrap();
        fs::create_dir(&project_path).unwrap();
        fs::write(baseline_path.join("file"), "contents").unwrap();
        fs::write(project_path.join("file"), "contents").unwrap();
        let baseline = recode_ffi::open_directory(&baseline_path).unwrap();
        let project = recode_ffi::open_directory(&project_path).unwrap();
        let entry = CopiedContextFile {
            path: "file".to_string(),
            before_sha256: Some(hex::encode(recode_ffi::sha256(b"contents"))),
            mode: fs::metadata(baseline_path.join("file"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
        };
        let mut remaining = 100;
        let result =
            compare_context_file_inner(&baseline, &project, &entry, &mut remaining, || {
                fs::write(baseline_path.join("file"), "").unwrap();
                fs::write(project_path.join("file"), "").unwrap();
            });
        assert_eq!(result, ContextFile::Unknown);
    }

    #[test]
    fn copied_context_reports_unknown_if_target_changes_after_inspection() {
        let temp = tempfile::tempdir().unwrap();
        let baseline_path = temp.path().join("base");
        let project_path = temp.path().join("project");
        fs::create_dir(&baseline_path).unwrap();
        fs::create_dir(&project_path).unwrap();
        fs::write(baseline_path.join("file"), "original").unwrap();
        fs::write(project_path.join("file"), "modified").unwrap();
        let baseline = recode_ffi::open_directory(&baseline_path).unwrap();
        let project = recode_ffi::open_directory(&project_path).unwrap();
        let entry = CopiedContextFile {
            path: "file".to_string(),
            before_sha256: Some(hex::encode(recode_ffi::sha256(b"original"))),
            mode: fs::metadata(baseline_path.join("file"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
        };
        let mut remaining = 100;
        let result =
            compare_context_file_inner(&baseline, &project, &entry, &mut remaining, || {
                let path = project_path.join("file");
                fs::write(&path, "original").unwrap();
                File::open(&path)
                    .unwrap()
                    .set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
                    .unwrap();
            });
        assert_eq!(result, ContextFile::Unknown);
    }

    #[test]
    fn copied_context_refuses_replaced_roots() {
        for replace_project in [false, true] {
            let f = Fixture::new(None);
            f.put("base", "file.c", "old\n");
            f.put("work", "file.c", "new\n");
            f.put("project", "file.c", "old\n");
            for directory in ["base", "work", "project"] {
                f.put(directory, "context.txt", "same\n");
            }
            let plan = f.plan().unwrap();
            let root = if replace_project {
                f.project.clone()
            } else {
                f.workspace.join("base")
            };
            let moved = f.temp.path().join("moved-root");
            let result = compare_copied_context_with_limits(
                &plan,
                f.temp.path(),
                None,
                10,
                1024,
                Duration::from_secs(5),
                || {
                    fs::rename(&root, &moved).unwrap();
                    fs::create_dir(&root).unwrap();
                },
            );
            assert!(result.is_err());
        }
    }

    #[test]
    fn strict_apply_refuses_missing_or_unverifiable_checks_without_writing() {
        for check in [None, Some(true)] {
            let f = Fixture::new(check);
            f.put("base", "file.c", "old\n");
            f.put("project", "file.c", "old\n");
            f.put("work", "file.c", "new\n");
            let plan = f.plan().unwrap();
            let id = plan.id().to_owned();
            let error = apply_with_matching_check(plan, &id).unwrap_err();
            assert_eq!(
                error.code(),
                if check.is_none() {
                    "handoff_check_required"
                } else {
                    "handoff_check_unverified"
                }
            );
            assert_eq!(
                fs::read_to_string(f.project.join("file.c")).unwrap(),
                "old\n"
            );
            assert!(!f.workspace.join("apply.jsonl").exists());
        }
    }

    #[test]
    fn strict_apply_rechecks_mismatched_or_missing_evidence_before_writing() {
        let f = checked_fixture();
        f.put("check-reference", "file.c", "different\n");
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        assert!(matches!(
            apply_with_matching_check(plan, &id),
            Err(HandoffError::CheckMismatch)
        ));
        assert!(!f.workspace.join("apply.jsonl").exists());

        let f = checked_fixture();
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        f.put("work", "file.c", "changed after review\n");
        assert!(matches!(
            apply_with_matching_check(plan, &id),
            Err(HandoffError::CheckMismatch)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());

        let f = checked_fixture();
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        fs::remove_dir_all(f.workspace.join("check-reference")).unwrap();
        assert!(matches!(
            apply_with_matching_check(plan, &id),
            Err(HandoffError::CheckUnverified)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());
    }

    #[test]
    fn strict_apply_accepts_a_matching_checked_plan() {
        let f = checked_fixture();
        let plan = f.plan().unwrap();
        assert!(matches!(
            apply_with_matching_check(plan, "incorrect-plan-id"),
            Err(HandoffError::PlanChanged)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());

        let f = checked_fixture();
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        assert_eq!(plan.check_matches_current_proposal(), Some(true));
        assert_eq!(apply_with_matching_check(plan, &id).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "checked\n"
        );
        assert!(inspect(&f.workspace).unwrap().unwrap().complete);
    }

    #[test]
    fn context_requirement_refuses_drift_or_unknown_without_writing() {
        let requirements = ApplyRequirements {
            check_match: true,
            context_match: true,
        };
        let f = checked_fixture();
        for directory in ["base", "work", "check-reference", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        f.put("project", "context.txt", "drift\n");
        let error =
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap_err();
        assert_eq!(error.code(), "handoff_context_mismatch");
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());

        let f = checked_fixture();
        for directory in ["base", "work", "check-reference", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        let outside = f.temp.path().join("outside");
        fs::write(&outside, "same\n").unwrap();
        fs::remove_file(f.project.join("context.txt")).unwrap();
        fs::hard_link(outside, f.project.join("context.txt")).unwrap();
        let error =
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap_err();
        assert_eq!(error.code(), "handoff_context_unverified");
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());

        let f = checked_fixture();
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        let error =
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap_err();
        assert_eq!(error.code(), "handoff_context_unverified");
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());
    }

    #[test]
    fn context_requirement_refuses_a_shrunken_retained_scope() {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, "a-context.txt", "same\n");
            f.put(directory, "b-context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        fs::remove_file(f.workspace.join("base/b-context.txt")).unwrap();
        fs::remove_file(f.workspace.join("work/b-context.txt")).unwrap();
        f.put("project", "b-context.txt", "changed\n");
        let requirements = ApplyRequirements {
            check_match: false,
            context_match: true,
        };
        assert!(matches!(
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements),
            Err(HandoffError::ContextUnverified)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());
    }

    #[test]
    fn plan_id_changes_when_copied_unchanged_scope_shrinks() {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, "a-context.txt", "same\n");
            f.put(directory, "b-context.txt", "same\n");
        }
        let original = f.plan().unwrap().id().to_owned();
        fs::remove_file(f.workspace.join("base/b-context.txt")).unwrap();
        fs::remove_file(f.workspace.join("work/b-context.txt")).unwrap();
        f.put("project", "b-context.txt", "changed\n");
        let revised = f.plan().unwrap().id().to_owned();
        assert_ne!(original, revised);
    }

    #[test]
    fn context_requirement_refuses_rewritten_retained_contents_and_modes() {
        for change_mode in [false, true] {
            let f = Fixture::new(None);
            f.put("base", "file.c", "old\n");
            f.put("work", "file.c", "new\n");
            f.put("project", "file.c", "old\n");
            for directory in ["base", "work", "project"] {
                f.put(directory, "context.txt", "same\n");
            }
            let plan = f.plan().unwrap();
            let id = plan.id().to_owned();
            if change_mode {
                for path in [
                    f.workspace.join("base/context.txt"),
                    f.workspace.join("work/context.txt"),
                    f.project.join("context.txt"),
                ] {
                    let mode = fs::metadata(&path).unwrap().permissions().mode();
                    fs::set_permissions(path, Permissions::from_mode(mode ^ 0o100)).unwrap();
                }
            } else {
                for directory in ["base", "work", "project"] {
                    f.put(directory, "context.txt", "rewritten\n");
                }
            }
            let requirements = ApplyRequirements {
                check_match: false,
                context_match: true,
            };
            assert!(matches!(
                apply_with_requirements(plan, &id, f.temp.path(), None, requirements),
                Err(HandoffError::ContextUnverified)
            ));
            assert_eq!(
                fs::read_to_string(f.project.join("file.c")).unwrap(),
                "old\n"
            );
            assert!(!f.workspace.join("apply.jsonl").exists());
        }
    }

    #[test]
    fn context_requirement_refuses_unclean_baselines_without_disclosing_them() {
        let fake_secret = format!("ghp_{}", "a".repeat(36));
        for contents in [fake_secret.as_bytes(), &[0xff, 0x00, 0x01]] {
            let f = Fixture::new(None);
            f.put("base", "file.c", "old\n");
            f.put("work", "file.c", "new\n");
            f.put("project", "file.c", "old\n");
            for root in [
                &f.workspace.join("base"),
                &f.workspace.join("work"),
                &f.project,
            ] {
                fs::write(root.join("context.txt"), contents).unwrap();
            }
            let plan = f.plan().unwrap();
            assert!(plan.copied_context[0].before_sha256.is_none());
            let report = compare_copied_context(&plan, f.temp.path(), None).unwrap();
            assert_eq!(report.status, ContextStatus::Unknown);
            assert_eq!(report.unbound_files, 1);
            assert_eq!(report.unknown, 1);
            assert!(!report.plan_id_binds_context_contents);
            let report_json = serde_json::to_string(&report).unwrap();
            let handoff_json = serde_json::to_string(&plan.handoff()).unwrap();
            assert!(!report_json.contains(&fake_secret));
            assert!(!handoff_json.contains(&fake_secret));
            let id = plan.id().to_owned();
            let requirements = ApplyRequirements {
                check_match: false,
                context_match: true,
            };
            assert!(matches!(
                apply_with_requirements(plan, &id, f.temp.path(), None, requirements),
                Err(HandoffError::ContextUnverified)
            ));
            assert_eq!(
                fs::read_to_string(f.project.join("file.c")).unwrap(),
                "old\n"
            );
            assert!(!f.workspace.join("apply.jsonl").exists());
        }
    }

    #[test]
    fn context_reports_unknown_for_a_rewritten_baseline_even_when_target_differs() {
        for missing_target in [false, true] {
            let f = Fixture::new(None);
            f.put("base", "file.c", "old\n");
            f.put("work", "file.c", "new\n");
            f.put("project", "file.c", "old\n");
            for directory in ["base", "work", "project"] {
                f.put(directory, "context.txt", "same\n");
            }
            let plan = f.plan().unwrap();
            f.put("base", "context.txt", "rewritten baseline\n");
            if missing_target {
                fs::remove_file(f.project.join("context.txt")).unwrap();
            } else {
                f.put("project", "context.txt", "a different target length\n");
            }
            let report = compare_copied_context(&plan, f.temp.path(), None).unwrap();
            assert_eq!(report.status, ContextStatus::Unknown);
            assert_eq!((report.unknown, report.different), (1, 0));
        }
    }

    #[test]
    fn fingerprint_budget_limits_files_and_scanned_bytes() {
        let mut budget = ContextFingerprintBudget {
            remaining_files: 2,
            remaining_bytes: 3,
        };
        assert!(budget.capture(b"too long").is_none());
        assert!(budget.capture(b"ok").is_some());
        assert!(budget.capture(&[0xff]).is_none());
        assert!(budget.capture(b"").is_none());
        assert_eq!(budget.remaining_bytes, 0);
    }

    #[test]
    fn plan_id_changes_when_copied_unchanged_contents_or_modes_change() {
        for change_mode in [false, true] {
            let f = Fixture::new(None);
            f.put("base", "file.c", "old\n");
            f.put("work", "file.c", "new\n");
            f.put("project", "file.c", "old\n");
            for directory in ["base", "work", "project"] {
                f.put(directory, "context.txt", "same\n");
            }
            let original = f.plan().unwrap().id().to_owned();
            if change_mode {
                for directory in ["base", "work"] {
                    let path = f.workspace.join(directory).join("context.txt");
                    let mode = fs::metadata(&path).unwrap().permissions().mode();
                    fs::set_permissions(path, Permissions::from_mode(mode ^ 0o100)).unwrap();
                }
            } else {
                f.put("base", "context.txt", "rewritten\n");
                f.put("work", "context.txt", "rewritten\n");
            }
            let revised = f.plan().unwrap().id().to_owned();
            assert_ne!(original, revised);
        }
    }

    #[test]
    fn matching_check_and_copied_context_allow_apply_together() {
        let f = checked_fixture();
        for directory in ["base", "work", "check-reference", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        let requirements = ApplyRequirements {
            check_match: true,
            context_match: true,
        };
        assert_eq!(
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap(),
            1
        );
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "checked\n"
        );
        assert_eq!(
            fs::read_to_string(f.project.join("context.txt")).unwrap(),
            "same\n"
        );
        assert!(inspect(&f.workspace).unwrap().unwrap().complete);

        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        for directory in ["base", "work", "project"] {
            f.put(directory, "context.txt", "same\n");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        let requirements = ApplyRequirements {
            check_match: false,
            context_match: true,
        };
        assert_eq!(
            apply_with_requirements(plan, &id, f.temp.path(), None, requirements).unwrap(),
            1
        );
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "new\n"
        );
    }

    #[test]
    fn review_then_apply_updates_existing_and_creates_new_files() {
        let f = Fixture::new(Some(true));
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        fs::set_permissions(f.project.join("file.c"), Permissions::from_mode(0o640)).unwrap();
        f.put("work", "new/empty.txt", "");
        f.put("work", "new/code.c", "int x;\n");
        f.put("project", "unrelated", "keep\n");
        let plan = f.plan().unwrap();
        assert_eq!(plan.check(), CheckState::Passed);
        let handoff = serde_json::to_value(plan.handoff()).unwrap();
        assert_eq!(handoff["check"]["status"], "passed");
        assert!(handoff["check"]["matches_current_proposal"].is_null());
        assert_eq!(plan.changes().len(), 3);
        assert!(plan.diff().contains("-old\n+new"));
        assert!(plan.diff().contains("empty file created"));
        let id = plan.id().to_owned();
        assert_eq!(apply(plan, &id).unwrap(), 3);
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "new\n"
        );
        assert_eq!(
            fs::read_to_string(f.project.join("new/code.c")).unwrap(),
            "int x;\n"
        );
        assert!(f.project.join("new/empty.txt").exists());
        assert_eq!(
            fs::read_to_string(f.project.join("unrelated")).unwrap(),
            "keep\n"
        );
        assert_eq!(
            fs::metadata(f.project.join("file.c"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
        let state = inspect(&f.workspace).unwrap().unwrap();
        assert!(state.complete && state.active.is_none() && !state.incomplete_tail);
        assert_eq!(state.plan_id.as_deref(), Some(id.as_str()));
        assert_eq!(state.applied, vec!["file.c", "new/code.c", "new/empty.txt"]);
    }

    #[test]
    fn check_input_comparison_is_bound_to_the_plan_and_old_runs_remain_unknown() {
        let f = Fixture::new(Some(true));
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        f.put("check-reference", "file.c", "new\n");
        let role = serde_json::json!({
            "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
        });
        let mut summary = serde_json::json!({
            "format": "recode-swarm-summary@v2", "investigator": role,
            "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
            "check": {"is_error": false, "completed": true, "stale": false,
                      "snapshot_stage": "initial"}
        });
        let summary_path = f.workspace.join("summary.json");
        fs::write(&summary_path, summary.to_string()).unwrap();

        let reviewed = f.plan().unwrap();
        assert_eq!(reviewed.check_matches_current_proposal(), Some(true));
        let id = reviewed.id().to_owned();
        f.put("check-reference", "file.c", "different\n");
        let changed = f.plan().unwrap();
        assert_eq!(changed.check_matches_current_proposal(), Some(false));
        assert_ne!(id, changed.id());
        assert!(matches!(
            apply(changed, &id),
            Err(HandoffError::PlanChanged)
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("file.c")).unwrap(),
            "old\n"
        );
        assert!(!f.workspace.join("apply.jsonl").exists());

        summary["check"]["stale"] = serde_json::json!(true);
        fs::write(&summary_path, summary.to_string()).unwrap();
        assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);
        summary["check"]["stale"] = serde_json::json!(false);
        summary["check"]["snapshot_stage"] = serde_json::json!("recheck");
        fs::write(&summary_path, summary.to_string()).unwrap();
        assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);

        fs::remove_dir_all(f.workspace.join("check-reference")).unwrap();
        summary["check"]["snapshot_stage"] = serde_json::json!("initial");
        fs::write(&summary_path, summary.to_string()).unwrap();
        assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);
        summary["format"] = serde_json::json!("recode-swarm-summary@v1");
        summary["check"]
            .as_object_mut()
            .unwrap()
            .remove("snapshot_stage");
        fs::write(&summary_path, summary.to_string()).unwrap();
        assert_eq!(f.plan().unwrap().check_matches_current_proposal(), None);
    }

    #[test]
    fn check_comparison_uses_the_bytes_the_plan_will_apply() {
        let f = Fixture::new(Some(true));
        f.put("base", "file.c", "old\n");
        f.put("project", "file.c", "old\n");
        f.put("work", "file.c", "checked\n");
        f.put("check-reference", "file.c", "checked\n");
        let role = serde_json::json!({
            "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
        });
        let summary = serde_json::json!({
            "format": "recode-swarm-summary@v2", "investigator": role,
            "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
            "check": {"is_error": false, "completed": true, "stale": false,
                      "snapshot_stage": "initial"}
        });
        fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();

        let plan = plan_inner(
            &f.workspace,
            &f.project,
            f.temp.path(),
            None,
            || {
                f.put("work", "file.c", "changed after comparison\n");
            },
            || {},
            || {},
        )
        .unwrap();
        assert_eq!(plan.changes[0].after, b"changed after comparison\n");
        assert_eq!(plan.check_matches_current_proposal(), Some(false));
    }

    #[test]
    fn check_comparison_does_not_substitute_restored_work_for_planned_bytes() {
        let f = Fixture::new(Some(true));
        f.put("base", "file.c", "old\n");
        f.put("project", "file.c", "old\n");
        f.put("work", "file.c", "checked\n");
        f.put("check-reference", "file.c", "checked\n");
        let role = serde_json::json!({
            "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
        });
        let summary = serde_json::json!({
            "format": "recode-swarm-summary@v2", "investigator": role,
            "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
            "check": {"is_error": false, "completed": true, "stale": false,
                      "snapshot_stage": "initial"}
        });
        fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
        let plan = plan_inner(
            &f.workspace,
            &f.project,
            f.temp.path(),
            None,
            || f.put("work", "file.c", "planned but unchecked\n"),
            || f.put("work", "file.c", "checked\n"),
            || {},
        )
        .unwrap();
        assert_eq!(plan.changes[0].after, b"planned but unchecked\n");
        assert_eq!(plan.check_matches_current_proposal(), Some(false));
    }

    #[test]
    fn check_comparison_does_not_reopen_a_replaced_reference() {
        let f = Fixture::new(Some(true));
        f.put("base", "file.c", "old\n");
        f.put("project", "file.c", "old\n");
        f.put("work", "file.c", "checked\n");
        f.put("check-reference", "file.c", "checked\n");
        let role = serde_json::json!({
            "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
        });
        let summary = serde_json::json!({
            "format": "recode-swarm-summary@v2", "investigator": role,
            "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
            "check": {"is_error": false, "completed": true, "stale": false,
                      "snapshot_stage": "initial"}
        });
        fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
        let plan = plan_inner(
            &f.workspace,
            &f.project,
            f.temp.path(),
            None,
            || f.put("work", "file.c", "planned but unchecked\n"),
            || f.put("work", "file.c", "checked\n"),
            || {
                fs::rename(
                    f.workspace.join("check-reference"),
                    f.workspace.join("old-reference"),
                )
                .unwrap();
                f.put("check-reference", "file.c", "planned but unchecked\n");
            },
        )
        .unwrap();
        assert_eq!(plan.changes[0].after, b"planned but unchecked\n");
        assert_eq!(plan.check_matches_current_proposal(), None);
    }

    #[test]
    fn check_match_becomes_unknown_if_a_root_changes_after_work_comparison() {
        for replace_work in [false, true] {
            let f = checked_fixture();
            assert_eq!(
                f.plan().unwrap().check_matches_current_proposal(),
                Some(true)
            );
            let root = f.workspace.join(if replace_work {
                "work"
            } else {
                "check-reference"
            });
            let plan = plan_inner(
                &f.workspace,
                &f.project,
                f.temp.path(),
                None,
                || {},
                || {},
                || {
                    fs::rename(&root, f.workspace.join("old-copy")).unwrap();
                    fs::create_dir(&root).unwrap();
                    fs::write(root.join("file.c"), "replacement\n").unwrap();
                },
            )
            .unwrap();
            assert_eq!(plan.check_matches_current_proposal(), None);
            let id = plan.id().to_owned();
            assert!(matches!(
                apply_with_matching_check(plan, &id),
                Err(HandoffError::CheckUnverified)
            ));
            assert_eq!(
                fs::read_to_string(f.project.join("file.c")).unwrap(),
                "old\n"
            );
            assert!(!f.workspace.join("apply.jsonl").exists());
        }
    }

    #[test]
    fn planned_bytes_comparison_reports_differences_and_unavailable_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let reference = temp.path().join("reference");
        fs::create_dir(&reference).unwrap();
        let file = reference.join("file.c");
        fs::write(&file, "checked\n").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
        let directory = recode_ffi::open_directory(&reference).unwrap();
        let changes = [Change {
            path: "file.c".into(),
            kind: ChangeKind::Update,
            before: Some(b"old\n".to_vec()),
            after: b"checked\n".to_vec(),
            new_mode: 0o644,
        }];
        assert_eq!(
            planned_changes_match_reference(&directory, &changes),
            Some(true)
        );
        fs::write(&file, "other\n").unwrap();
        assert_eq!(
            planned_changes_match_reference(&directory, &changes),
            Some(false)
        );
        fs::write(&file, "checked\n").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            planned_changes_match_reference(&directory, &changes),
            Some(false)
        );
        fs::remove_file(&file).unwrap();
        assert_eq!(planned_changes_match_reference(&directory, &changes), None);
        let outside = temp.path().join("outside");
        fs::write(&outside, "checked\n").unwrap();
        fs::hard_link(&outside, &file).unwrap();
        assert_eq!(planned_changes_match_reference(&directory, &changes), None);
    }

    #[test]
    fn a_recheck_compares_against_its_own_retained_input() {
        let f = Fixture::new(None);
        f.put("base", "file.c", "old\n");
        f.put("work", "file.c", "new\n");
        f.put("project", "file.c", "old\n");
        f.put("check-reference", "file.c", "earlier\n");
        f.put("check-after-repair-reference", "file.c", "new\n");
        fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
        let mut journal = progress::Writer::create(&f.workspace).unwrap();
        for phase in [
            progress::Phase::Build,
            progress::Phase::Check,
            progress::Phase::Review,
            progress::Phase::Repair,
            progress::Phase::Check,
            progress::Phase::Review,
        ] {
            journal.record(phase, progress::Status::Started).unwrap();
            journal.record(phase, progress::Status::Finished).unwrap();
        }
        journal
            .record(progress::Phase::Run, progress::Status::Complete)
            .unwrap();
        let role = serde_json::json!({
            "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
        });
        let summary = serde_json::json!({
            "format": "recode-swarm-summary@v2", "investigator": role,
            "test_scout": role, "builder": role, "first_review": role, "reviewer": role,
            "check": {"is_error": false, "completed": true, "stale": false,
                      "snapshot_stage": "recheck"}
        });
        fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
        assert_eq!(
            f.plan().unwrap().check_matches_current_proposal(),
            Some(true)
        );
        f.put("check-after-repair-reference", "file.c", "changed\n");
        assert_eq!(
            f.plan().unwrap().check_matches_current_proposal(),
            Some(false)
        );
    }

    #[test]
    fn all_targets_are_rechecked_before_the_first_write() {
        let f = Fixture::new(None);
        for name in ["a", "z"] {
            f.put("base", name, "old\n");
            f.put("work", name, "new\n");
            f.put("project", name, "old\n");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        f.put("project", "z", "someone else's edit\n");
        assert!(matches!(
            apply(plan, &id),
            Err(HandoffError::Conflict { .. })
        ));
        assert_eq!(fs::read_to_string(f.project.join("a")).unwrap(), "old\n");
        assert_eq!(
            fs::read_to_string(f.project.join("z")).unwrap(),
            "someone else's edit\n"
        );
        assert!(inspect(&f.workspace).unwrap().is_none());
    }

    #[test]
    fn changed_proposal_requires_a_new_review_id() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "first");
        f.put("project", "file", "old");
        let previous = f.plan().unwrap().id().to_owned();
        f.put("work", "file", "second");
        let current = f.plan().unwrap();
        assert_ne!(previous, current.id());
        assert!(matches!(
            apply(current, &previous),
            Err(HandoffError::PlanChanged)
        ));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
        assert!(inspect(&f.workspace).unwrap().is_none());
    }

    #[test]
    fn interrupted_write_is_recorded_and_cannot_be_replayed() {
        let f = Fixture::new(None);
        for name in ["a", "b"] {
            f.put("base", name, "old");
            f.put("work", name, "new");
            f.put("project", name, "old");
        }
        let first = f.plan().unwrap();
        let second = f.plan().unwrap();
        let id = first.id().to_owned();
        assert!(matches!(
            apply_inner(first, &id, ApplyRequirements::default(), None, |_| Err(
                "simulated interruption".into()
            )),
            Err(HandoffError::Interrupted { .. })
        ));
        let state = inspect(&f.workspace).unwrap().unwrap();
        assert_eq!(state.active.as_deref(), Some("a"));
        assert!(!state.complete);
        assert!(state.applied.is_empty());
        assert_eq!(fs::read_to_string(f.project.join("a")).unwrap(), "new");
        assert_eq!(fs::read_to_string(f.project.join("b")).unwrap(), "old");
        assert!(matches!(
            apply(second, &id),
            Err(HandoffError::AlreadyAttempted)
        ));
    }

    #[test]
    fn competing_application_attempts_cannot_both_start() {
        use std::sync::{Arc, Barrier};
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        let plans = [f.plan().unwrap(), f.plan().unwrap()];
        let barrier = Arc::new(Barrier::new(2));
        let workers: Vec<_> = plans
            .into_iter()
            .map(|plan| {
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let id = plan.id().to_owned();
                    barrier.wait();
                    apply(plan, &id)
                })
            })
            .collect();
        let results: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "new");
        assert!(inspect(&f.workspace).unwrap().unwrap().complete);
    }

    #[test]
    fn a_torn_start_record_is_unknown_and_blocks_another_attempt() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        fs::write(
            f.workspace.join(JOURNAL_NAME),
            b"{\"format\":\"recode-swarm-apply",
        )
        .unwrap();
        let state = inspect(&f.workspace).unwrap().unwrap();
        assert!(state.incomplete_tail && !state.complete);
        assert!(state.plan_id.is_none() && state.project.is_none());
        assert!(matches!(
            apply(plan, &id),
            Err(HandoffError::AlreadyAttempted)
        ));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    }

    #[test]
    fn partial_multi_file_application_reports_completed_and_unknown_files() {
        let f = Fixture::new(None);
        for name in ["a", "b", "c"] {
            f.put("base", name, "old");
            f.put("work", name, "new");
            f.put("project", name, "old");
        }
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        let result = apply_inner(plan, &id, ApplyRequirements::default(), None, |index| {
            if index == 1 {
                Err("simulated interruption".into())
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(HandoffError::Interrupted { .. })));
        let state = inspect(&f.workspace).unwrap().unwrap();
        assert_eq!(state.applied, vec!["a"]);
        assert_eq!(state.active.as_deref(), Some("b"));
        assert!(!state.complete);
        assert_eq!(fs::read_to_string(f.project.join("a")).unwrap(), "new");
        assert_eq!(fs::read_to_string(f.project.join("b")).unwrap(), "new");
        assert_eq!(fs::read_to_string(f.project.join("c")).unwrap(), "old");
    }

    #[test]
    fn incomplete_runs_and_new_file_collisions_are_refused() {
        let f = Fixture::new(None);
        f.put("work", "new", "proposed");
        let plan = f.plan().unwrap();
        let id = plan.id().to_owned();
        f.put("project", "new", "existing");
        assert!(matches!(
            apply(plan, &id),
            Err(HandoffError::Conflict { .. })
        ));
        assert_eq!(
            fs::read_to_string(f.project.join("new")).unwrap(),
            "existing"
        );
        assert!(inspect(&f.workspace).unwrap().is_none());

        fs::write(f.workspace.join("progress.jsonl"),
            "{\"format\":\"recode-swarm-progress@v1\",\"phase\":\"build\",\"status\":\"started\"}\n").unwrap();
        assert!(matches!(f.plan(), Err(HandoffError::Incomplete)));
    }

    #[test]
    fn hardlinked_application_journal_is_not_used_to_report_recovery_state() {
        let f = Fixture::new(None);
        fs::write(f.workspace.join(JOURNAL_NAME), b"").unwrap();
        fs::hard_link(f.workspace.join(JOURNAL_NAME), f.workspace.join("alias")).unwrap();
        assert!(inspect(&f.workspace).is_err());
    }

    #[test]
    fn missing_workspace_is_not_mistaken_for_a_missing_application_journal() {
        let temp = tempfile::tempdir().unwrap();
        assert!(inspect(&temp.path().join("missing")).is_err());
    }

    #[test]
    fn failed_repair_cannot_be_disguised_as_a_completed_handoff() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
        let mut journal = progress::Writer::create(&f.workspace).unwrap();
        for phase in [progress::Phase::Build, progress::Phase::Review] {
            journal.record(phase, progress::Status::Started).unwrap();
            journal.record(phase, progress::Status::Finished).unwrap();
        }
        journal
            .record(progress::Phase::Repair, progress::Status::Started)
            .unwrap();
        journal
            .record(progress::Phase::Repair, progress::Status::Failed)
            .unwrap();
        journal
            .record(progress::Phase::Run, progress::Status::Complete)
            .unwrap();
        assert!(matches!(f.plan(), Err(HandoffError::Incomplete)));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    }

    #[test]
    fn a_passed_recheck_after_a_failed_check_can_be_planned() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
        let mut journal = progress::Writer::create(&f.workspace).unwrap();
        for (phase, outcome) in [
            (progress::Phase::Build, progress::Status::Finished),
            (progress::Phase::Check, progress::Status::Failed),
            (progress::Phase::Review, progress::Status::Finished),
            (progress::Phase::Repair, progress::Status::Finished),
            (progress::Phase::Check, progress::Status::Finished),
            (progress::Phase::Review, progress::Status::Finished),
        ] {
            journal.record(phase, progress::Status::Started).unwrap();
            journal.record(phase, outcome).unwrap();
        }
        journal
            .record(progress::Phase::Run, progress::Status::Complete)
            .unwrap();
        assert_eq!(f.plan().unwrap().check(), CheckState::Passed);
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    }

    #[test]
    fn repair_without_a_followup_review_cannot_be_planned() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        fs::remove_file(f.workspace.join("progress.jsonl")).unwrap();
        let mut journal = progress::Writer::create(&f.workspace).unwrap();
        for phase in [
            progress::Phase::Build,
            progress::Phase::Review,
            progress::Phase::Repair,
        ] {
            journal.record(phase, progress::Status::Started).unwrap();
            journal.record(phase, progress::Status::Finished).unwrap();
        }
        journal
            .record(progress::Phase::Run, progress::Status::Complete)
            .unwrap();
        assert!(matches!(f.plan(), Err(HandoffError::Incomplete)));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    }

    #[test]
    fn failed_checks_symlinks_and_protected_files_are_refused() {
        let failed = Fixture::new(Some(false));
        assert!(matches!(failed.plan(), Err(HandoffError::CheckFailed)));
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "other", "old");
        std::os::unix::fs::symlink("other", f.project.join("file")).unwrap();
        assert!(matches!(f.plan(), Err(HandoffError::Conflict { .. })));
        fs::remove_file(f.project.join("file")).unwrap();
        f.put("project", "file", "old");
        f.put("work", ".env", "not a secret");
        assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
    }

    #[test]
    fn hard_linked_targets_are_refused_without_changing_either_name() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        fs::hard_link(f.project.join("file"), f.project.join("alias")).unwrap();
        assert!(matches!(
            f.plan(),
            Err(HandoffError::Conflict {
                reason: "hard-linked files are unsupported",
                ..
            })
        ));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
        assert_eq!(fs::read_to_string(f.project.join("alias")).unwrap(), "old");
    }

    #[test]
    fn target_open_refuses_links_swapped_in_after_inspection() {
        use std::os::unix::fs::symlink;

        let f = Fixture::new(None);
        f.put("project", "file", "original");
        let change = Change {
            path: "file".into(),
            kind: ChangeKind::Update,
            before: Some(b"original".to_vec()),
            after: b"proposed".to_vec(),
            new_mode: 0o600,
        };
        let mut file = open_target_file(&f.project, &change).unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "original");
        drop(file);

        let target = f.project.join("file");
        let outside = f.temp.path().join("outside.txt");
        fs::write(&outside, "outside data").unwrap();
        assert!(fs::symlink_metadata(&target).unwrap().is_file());
        fs::remove_file(&target).unwrap();
        symlink(&outside, &target).unwrap();
        assert!(matches!(
            open_target_file(&f.project, &change),
            Err(HandoffError::Conflict { .. })
        ));
        fs::remove_file(&target).unwrap();
        fs::hard_link(&outside, &target).unwrap();
        assert!(matches!(
            open_target_file(&f.project, &change),
            Err(HandoffError::Conflict { .. })
        ));
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside data");
    }

    #[test]
    fn hard_linked_retained_files_are_refused_without_reading_them_into_a_plan() {
        for directory in ["base", "work"] {
            let f = Fixture::new(None);
            f.put("base", "file", "old");
            f.put("work", "file", "new");
            f.put("project", "file", "old");
            let outside = f.temp.path().join("outside.txt");
            let value = if directory == "base" { "old" } else { "new" };
            fs::write(&outside, value).unwrap();
            let linked = f.workspace.join(directory).join("file");
            fs::remove_file(&linked).unwrap();
            fs::hard_link(&outside, &linked).unwrap();

            assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
            assert!(!f.workspace.join("apply.jsonl").exists());
            assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
            assert_eq!(fs::read_to_string(outside).unwrap(), value);
        }
    }

    #[test]
    fn mode_only_changes_are_refused_instead_of_being_silently_lost() {
        let f = Fixture::new(None);
        f.put("base", "file", "same");
        f.put("work", "file", "same");
        f.put("project", "file", "same");
        fs::set_permissions(f.workspace.join("base/file"), Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(f.workspace.join("work/file"), Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "same");
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn targets_with_visible_extended_attributes_are_refused() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        #[cfg(target_os = "macos")]
        let outcome = std::process::Command::new("/usr/bin/xattr")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["-w", "user.recode_test", "value"])
            .arg(f.project.join("file"))
            .output();
        #[cfg(target_os = "linux")]
        let outcome = std::process::Command::new("/usr/bin/python3")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("PYTHONNOUSERSITE", "1")
            .arg("-c")
            .arg("import os, sys; os.setxattr(sys.argv[1], 'user.recode_test', b'value')")
            .arg(f.project.join("file"))
            .output();
        if !outcome.as_ref().is_ok_and(|output| output.status.success()) {
            eprintln!("skipped: extended attributes tool unavailable on this filesystem");
            return;
        }
        assert!(matches!(
            f.plan(),
            Err(HandoffError::Conflict {
                reason: "visible extended attributes or ACLs are unsupported",
                ..
            })
        ));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn targets_with_extended_acls_are_refused() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "new");
        f.put("project", "file", "old");
        let outcome = std::process::Command::new("/bin/chmod")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["+a", "everyone deny write"])
            .arg(f.project.join("file"))
            .output();
        if !outcome.as_ref().is_ok_and(|output| output.status.success()) {
            eprintln!("skipped: chmod +a ACLs unavailable on this filesystem");
            return;
        }
        assert!(matches!(
            f.plan(),
            Err(HandoffError::Conflict {
                reason: "visible extended attributes or ACLs are unsupported",
                ..
            })
        ));
        assert_eq!(fs::read_to_string(f.project.join("file")).unwrap(), "old");
    }

    #[test]
    fn secret_like_proposed_text_and_file_deletions_are_refused() {
        let f = Fixture::new(None);
        f.put("base", "file", "old");
        f.put("work", "file", "API_TOKEN=abcdefghijklmnopqrstuvwx\n");
        f.put("project", "file", "old");
        assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
        fs::remove_file(f.workspace.join("work/file")).unwrap();
        assert!(matches!(f.plan(), Err(HandoffError::Invalid(_))));
        assert!(inspect(&f.workspace).unwrap().is_none());
    }
}
