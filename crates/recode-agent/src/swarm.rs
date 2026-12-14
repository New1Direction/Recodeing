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

pub mod handoff;
pub mod progress;
mod snapshot;
mod worker_fingerprint;
pub mod workers;
use crate::{Agent, AgentError, AgentProfile, TurnObservation, Update, clean_text};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Answer, CancellationToken, Coded, Provider, TakeId, ToolCall};
use recode_store::Store;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// Providers for the four roles. They may all point to the same provider.
pub struct SwarmProviders {
    pub investigator: Arc<dyn Provider>,
    pub test_scout: Arc<dyn Provider>,
    pub builder: Arc<dyn Provider>,
    pub reviewer: Arc<dyn Provider>,
}

impl SwarmProviders {
    pub fn single(provider: Arc<dyn Provider>) -> Self {
        Self {
            investigator: provider.clone(),
            test_scout: provider.clone(),
            builder: provider.clone(),
            reviewer: provider,
        }
    }
}

/// Settings for one swarm run. The workspace parent must already exist outside the project.
pub struct SwarmOptions {
    pub project: PathBuf,
    pub home: PathBuf,
    pub workspace_parent: PathBuf,
    pub model: String,
    pub gate_mode: GateMode,
    pub store: Option<Arc<Store>>,
    /// Optional user config and initial guidance; mention expansion is disabled by the agent.
    pub dirs: Option<Dirs>,
    /// An explicitly requested check, or `None` to run no commands.
    pub check: Option<SwarmCheck>,
    /// Shared across all roles; absent preserves the per-role limits only.
    pub budget: Option<Arc<crate::budget::RunBudget>>,
    /// Ask the builder to consider one reviewer report, then review the resulting changes again.
    pub review_repair: bool,
    /// Allow swarm roles to request bounded local worker batches with temporary snapshots.
    pub local_workers: bool,
    /// Request interruption of role turns and the optional check; in-flight effects are not undone.
    pub cancel: Option<CancellationToken>,
}

/// A user-requested foreground command. The sandbox is always required.
pub struct SwarmCheck {
    pub command: String,
    pub launcher: Option<PathBuf>,
    pub timeout_ms: u64,
    pub vm: Option<Arc<recode_tools::VmConfig>>,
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

async fn make_role(
    provider: Arc<dyn Provider>,
    profile: AgentProfile,
    role: &'static str,
    root: &std::path::Path,
    workspace: &std::path::Path,
    options: &SwarmOptions,
    update: &mut impl FnMut(SwarmUpdate<'_>),
) -> Result<(Agent, Option<TakeId>), SwarmError> {
    check_cancelled(options, workspace)?;
    let failed = |source| SwarmError::Role {
        role,
        workspace: workspace.to_path_buf(),
        source,
    };
    let mut agent = Agent::new(provider, &options.model, root, &options.home).map_err(failed)?;
    agent.profile = profile;
    agent.set_execution_options(recode_tools::ExecutionOptions {
        cancel: options.cancel.clone(),
        ..Default::default()
    });
    if options.local_workers && !matches!(profile, AgentProfile::Normal) {
        let dirs = options.dirs.clone().ok_or_else(|| {
            failed(AgentError::Session(
                "local workers require configured user directories".into(),
            ))
        })?;
        agent.enable_local_workers(dirs);
    }
    if let Some(budget) = &options.budget {
        agent.set_budget(budget.clone());
    }
    agent.set_gate_mode(options.gate_mode).map_err(failed)?;
    let take = if let Some(store) = &options.store {
        let take = agent
            .attach_store(store.clone(), None)
            .await
            .map_err(failed)?;
        update(SwarmUpdate::Take { role, id: &take });
        Some(take)
    } else {
        None
    };
    if !matches!(profile, AgentProfile::Normal)
        && let Some(dirs) = &options.dirs
    {
        let mut dirs = dirs.clone();
        // Avoid loading unrelated guidance from ancestors of the temporary workspace.
        dirs.home = workspace.to_path_buf();
        for warning in agent.load_initial_guidance(dirs).await.map_err(failed)? {
            update(SwarmUpdate::Warning(&warning));
        }
    }
    Ok((agent, take))
}

pub(crate) async fn run_role(
    agent: &mut Agent,
    take: Option<TakeId>,
    prompt: String,
) -> Result<RoleReport, AgentError> {
    run_role_measured(agent, take, prompt)
        .await
        .map(|(report, _)| report)
}

/// Observed for this role alone, even when its request budget is shared with other agents.
#[derive(Default)]
pub(crate) struct RoleRequests {
    pub started: u32,
    pub completed: u32,
    input: crate::budget::Count,
    output: crate::budget::Count,
    cache_read: crate::budget::Count,
    cache_write: crate::budget::Count,
    reasoning: crate::budget::Count,
    cost_micro_usd: crate::budget::Count,
}

#[derive(serde::Serialize)]
pub(crate) struct RoleUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    reasoning_tokens: Option<u64>,
    cost_micro_usd: Option<u64>,
}

impl RoleRequests {
    fn observe_completion(&mut self, usage: recode_core::Usage, cost_micro_usd: Option<u64>) {
        self.completed += 1;
        self.input.observe(usage.input);
        self.output.observe(usage.output);
        self.cache_read.observe(usage.cache_read);
        self.cache_write.observe(usage.cache_write);
        self.reasoning.observe(usage.reasoning);
        self.cost_micro_usd.observe(cost_micro_usd);
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        self.started = self.started.saturating_add(other.started);
        self.completed = self.completed.saturating_add(other.completed);
        self.input.merge(&other.input);
        self.output.merge(&other.output);
        self.cache_read.merge(&other.cache_read);
        self.cache_write.merge(&other.cache_write);
        self.reasoning.merge(&other.reasoning);
        self.cost_micro_usd.merge(&other.cost_micro_usd);
    }

    pub(crate) fn usage(&self) -> RoleUsage {
        let complete = self.started > 0 && self.started == self.completed;
        RoleUsage {
            input_tokens: self.input.reported(complete),
            output_tokens: self.output.reported(complete),
            cache_read_tokens: self.cache_read.reported(complete),
            cache_write_tokens: self.cache_write.reported(complete),
            reasoning_tokens: self.reasoning.reported(complete),
            cost_micro_usd: self.cost_micro_usd.reported(complete),
        }
    }
}

/// Run a swarm role's turn. An empty final report is an error: a swarm cannot go on without it.
pub(crate) async fn run_role_measured(
    agent: &mut Agent,
    take: Option<TakeId>,
    prompt: String,
) -> Result<(RoleReport, RoleRequests), AgentError> {
    let (report, requests) = run_turn_measured(agent, take, prompt).await?;
    if report.text.trim().is_empty() {
        return Err(AgentError::Session(
            "the role returned an empty final report".into(),
        ));
    }
    Ok((report, requests))
}

/// Run a helper's turn. Its report comes back even when empty: the helper tools fail that call
/// on their own, without stopping the parent's turn.
pub(crate) async fn run_helper_turn(
    agent: &mut Agent,
    prompt: String,
) -> Result<(RoleReport, RoleRequests), AgentError> {
    run_turn_measured(agent, None, prompt).await
}

async fn run_turn_measured(
    agent: &mut Agent,
    take: Option<TakeId>,
    prompt: String,
) -> Result<(RoleReport, RoleRequests), AgentError> {
    let mut tool_errors = 0;
    let mut write_attempts = 0;
    let mut batch_active = false;
    let mut worker_statuses = Vec::new();
    let mut worker_statuses_omitted = 0usize;
    let mut requests = RoleRequests::default();
    let role_model = agent.model.clone();
    let role_price = agent.provider.caps(&role_model).price;
    let cancel = agent.execution.cancel.clone().unwrap_or_default();
    agent
        .turn_asking_observed_with_cancel(
            &prompt,
            |event| match event {
                Update::ToolCall(call) => {
                    batch_active = call.name == "batch_read";
                    let is_write = call.name == "write_file"
                        || (call.name == "patch"
                            && call.input.get("dry_run").and_then(Value::as_bool) == Some(false));
                    if is_write {
                        write_attempts += 1;
                    }
                }
                Update::ToolResult(output) => {
                    if output.is_error
                        || (batch_active
                            && output
                                .data
                                .get("worker_has_failure")
                                .and_then(Value::as_bool)
                                == Some(true))
                    {
                        tool_errors += 1;
                    }
                    if batch_active
                        && let Some(statuses) =
                            output.data.get("worker_statuses").and_then(Value::as_array)
                    {
                        for status in statuses.iter().filter_map(Value::as_str) {
                            if worker_statuses.len() < 64 {
                                worker_statuses.push(status.to_owned());
                            } else {
                                worker_statuses_omitted = worker_statuses_omitted.saturating_add(1);
                            }
                        }
                    }
                    batch_active = false;
                }
                _ => {}
            },
            |observation| match observation {
                TurnObservation::RequestStarted { .. } => requests.started += 1,
                TurnObservation::ModelCompleted { usage, .. } => {
                    let cost = recode_llm::caps::request_cost_micro_usd(
                        &role_model,
                        role_price,
                        &usage,
                        recode_core::Tempo::Steady,
                    );
                    requests.observe_completion(usage, cost);
                }
                _ => {}
            },
            false,
            |_| Answer::Unavailable,
            cancel,
        )
        .await?;
    let text = agent
        .messages
        .last()
        .map(|message| message.text())
        .unwrap_or_default();
    Ok((
        RoleReport {
            text,
            tool_errors,
            write_attempts,
            take,
            worker_statuses,
            worker_statuses_omitted,
        },
        requests,
    ))
}

/// Create a bounded filtered copy for an opt-in read-only helper.
pub(crate) fn readonly_copy(
    project: &std::path::Path,
    home: &std::path::Path,
    parent: &std::path::Path,
    dirs: &Dirs,
) -> Result<(PathBuf, SnapshotStats), String> {
    let snapshot = snapshot::create_workers(project, home, parent, Some(dirs))?;
    Ok((snapshot.base, snapshot.stats))
}

/// A temporary editable helper copy, with its source and frozen baseline kept for scope checks.
pub(crate) struct EditableCopy(snapshot::Snapshot);

impl EditableCopy {
    pub(crate) fn work(&self) -> &std::path::Path {
        &self.0.work
    }

    pub(crate) fn source(&self) -> &std::path::Path {
        &self.0.project
    }

    pub(crate) fn baseline(&self) -> &std::path::Path {
        &self.0.base
    }

    pub(crate) fn stats(&self) -> &SnapshotStats {
        &self.0.stats
    }

    pub(crate) fn changes(&self) -> Result<(Vec<String>, String, bool), String> {
        let changes = snapshot::changes(&self.0)?;
        Ok((changes.paths, changes.diff, changes.truncated))
    }

    /// Compare only the paths included in the bounded proposal, before its copies are removed.
    pub(crate) fn source_check(&self, paths: &[String], max_paths: usize) -> Value {
        compare_source_paths_with_limits(
            self.baseline(),
            self.source(),
            paths,
            max_paths,
            EDIT_SOURCE_COMPARE_BYTES,
            Duration::from_secs(EDIT_SOURCE_COMPARE_SECONDS),
        )
    }

    /// Clone the unmodified work copy before dispatch; later edits stay separate.
    pub(crate) fn into_parallel(self, count: usize) -> Result<Vec<Self>, String> {
        if !(2..=3).contains(&count) {
            return Err("an editable batch needs two or three copies".into());
        }
        let mut extra = Vec::with_capacity(count - 1);
        for index in 1..count {
            extra.push(Self(snapshot::editable_sibling(&self.0, index)?));
        }
        let mut copies = Vec::with_capacity(count);
        copies.push(self);
        copies.extend(extra);
        Ok(copies)
    }
}

fn compare_source_paths_with_limits(
    baseline: &std::path::Path,
    source: &std::path::Path,
    paths: &[String],
    max_paths: usize,
    max_bytes: u64,
    max_time: Duration,
) -> Value {
    let started = Instant::now();
    let mut remaining = max_bytes;
    let mut comparisons = Vec::with_capacity(paths.len().min(max_paths));
    for path in paths.iter().take(max_paths) {
        let (comparison, reason) = if started.elapsed() >= max_time {
            (
                snapshot::ContentComparison::Unknown,
                Some(snapshot::ComparisonUnknown::TimeLimit),
            )
        } else {
            snapshot::compare_helper_contents(&[baseline, source], path, &mut remaining)
        };
        let (mode, mode_reason) = if started.elapsed() >= max_time {
            (
                snapshot::ModeComparison::Unknown,
                Some(snapshot::ComparisonUnknown::TimeLimit),
            )
        } else {
            snapshot::compare_helper_modes(&[baseline, source], path)
        };
        comparisons.push(
            serde_json::json!({"content_comparison":comparison,"unknown_reason":reason,
            "mode_comparison":mode,"mode_unknown_reason":mode_reason}),
        );
    }
    serde_json::json!({"scope":"listed_changed_paths", "comparison_authenticated":false,
        "comparison_read_limit_bytes":max_bytes, "comparison_time_limit_seconds":max_time.as_secs(),
        "comparisons":comparisons})
}

/// Inspect only the bounded displayed exact-path overlaps, after all helpers settle.
pub(crate) fn compare_edit_overlaps(
    copies: &[EditableCopy],
    ids: &[String],
    changes: &[(Vec<String>, String, bool)],
    max_paths: usize,
) -> Result<Value, String> {
    compare_edit_overlaps_with_limits(
        copies,
        ids,
        changes,
        max_paths,
        EDIT_OVERLAP_COMPARE_BYTES,
        Duration::from_secs(EDIT_OVERLAP_COMPARE_SECONDS),
    )
}

fn compare_edit_overlaps_with_limits(
    copies: &[EditableCopy],
    ids: &[String],
    changes: &[(Vec<String>, String, bool)],
    max_paths: usize,
    max_bytes: u64,
    max_time: Duration,
) -> Result<Value, String> {
    if copies.len() != ids.len() || changes.len() != ids.len() {
        return Err("editable helper comparison inputs are incomplete".into());
    }
    let mut changed_by = BTreeMap::<String, Vec<usize>>::new();
    for (index, (paths, _, _)) in changes.iter().enumerate() {
        for path in paths {
            changed_by.entry(path.clone()).or_default().push(index);
        }
    }
    let matching: Vec<_> = changed_by
        .into_iter()
        .filter(|(_, indices)| indices.len() > 1)
        .collect();
    let count = matching.len();
    let omitted = count.saturating_sub(max_paths);
    let started = Instant::now();
    let mut remaining = max_bytes;
    let mut paths = Vec::with_capacity(count.min(max_paths));
    for (path, indices) in matching.into_iter().take(max_paths) {
        let helpers: Vec<_> = indices.iter().map(|index| ids[*index].clone()).collect();
        let roots: Vec<_> = indices.iter().map(|index| copies[*index].work()).collect();
        let (comparison, reason) = if started.elapsed() >= max_time {
            (
                snapshot::ContentComparison::Unknown,
                Some(snapshot::ComparisonUnknown::TimeLimit),
            )
        } else {
            snapshot::compare_helper_contents(&roots, &path, &mut remaining)
        };
        paths.push(serde_json::json!({"path":path,"helpers":helpers,
            "content_comparison":comparison,"unknown_reason":reason}));
    }
    Ok(
        serde_json::json!({"exact_paths_only":true,"path_count":count,
        "paths_omitted":omitted,"paths":paths,
        "content_comparison":"final_copy_bytes", "comparison_authenticated":false,
        "comparison_read_limit_bytes":max_bytes,
        "comparison_time_limit_seconds":max_time.as_secs()}),
    )
}

#[cfg(all(test, unix))]
mod overlap_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn source_comparison_reports_mode_drift_and_unknowns_separately_from_contents() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let baseline = temp.path().join("baseline");
        let source = temp.path().join("source");
        fs::create_dir(&baseline).unwrap();
        fs::create_dir(&source).unwrap();
        for dir in [&baseline, &source] {
            fs::write(dir.join("same"), "ordinary content").unwrap();
            fs::write(dir.join("mode_changed"), "ordinary content").unwrap();
            fs::set_permissions(dir.join("same"), fs::Permissions::from_mode(0o640)).unwrap();
            fs::set_permissions(dir.join("mode_changed"), fs::Permissions::from_mode(0o640))
                .unwrap();
        }
        fs::set_permissions(
            source.join("mode_changed"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        symlink("same", source.join("link")).unwrap();
        fs::write(baseline.join("link"), "ordinary content").unwrap();
        let paths = ["same", "mode_changed", "missing", "link"].map(str::to_owned);
        let result = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths,
            4,
            1024,
            Duration::from_secs(5),
        );
        assert_eq!(result["comparisons"][0]["mode_comparison"], "identical");
        assert_eq!(result["comparisons"][1]["content_comparison"], "identical");
        assert_eq!(result["comparisons"][1]["mode_comparison"], "different");
        assert_eq!(
            result["comparisons"][2]["mode_comparison"],
            "not_applicable"
        );
        assert_eq!(result["comparisons"][3]["mode_comparison"], "unknown");
        assert_eq!(
            result["comparisons"][3]["mode_unknown_reason"],
            "unavailable"
        );
        assert!(!result.to_string().contains("ordinary content"));
        let limited = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths[1..2],
            1,
            1,
            Duration::from_secs(5),
        );
        assert_eq!(limited["comparisons"][0]["content_comparison"], "unknown");
        assert_eq!(limited["comparisons"][0]["unknown_reason"], "byte_limit");
        assert_eq!(limited["comparisons"][0]["mode_comparison"], "different");
        let timed_out =
            compare_source_paths_with_limits(&baseline, &source, &paths, 1, 1024, Duration::ZERO);
        assert_eq!(timed_out["comparisons"][0]["mode_comparison"], "unknown");
        assert_eq!(
            timed_out["comparisons"][0]["mode_unknown_reason"],
            "time_limit"
        );
    }

    #[test]
    fn source_comparison_reports_contents_presence_limits_and_omissions() {
        let temp = tempfile::tempdir().unwrap();
        let baseline = temp.path().join("baseline");
        let source = temp.path().join("source");
        fs::create_dir(&baseline).unwrap();
        fs::create_dir(&source).unwrap();
        for path in ["same", "different", "removed", "link", "hard"] {
            fs::write(baseline.join(path), "PRIVATE_SOURCE_BYTES").unwrap();
        }
        fs::write(source.join("same"), "PRIVATE_SOURCE_BYTES").unwrap();
        fs::write(source.join("different"), "changed").unwrap();
        symlink("same", source.join("link")).unwrap();
        fs::write(source.join("hard-target"), "PRIVATE_SOURCE_BYTES").unwrap();
        fs::hard_link(source.join("hard-target"), source.join("hard")).unwrap();
        let paths: Vec<String> = [
            "same",
            "different",
            "removed",
            "new",
            "link",
            "hard",
            "omitted",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let result = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths,
            6,
            1024,
            Duration::from_secs(5),
        );
        assert_eq!(result["scope"], "listed_changed_paths");
        assert_eq!(result["comparison_authenticated"], false);
        assert_eq!(
            result["comparisons"],
            serde_json::json!([
                {"content_comparison":"identical","unknown_reason":null,"mode_comparison":"identical","mode_unknown_reason":null},
                {"content_comparison":"different","unknown_reason":null,"mode_comparison":"identical","mode_unknown_reason":null},
                {"content_comparison":"different","unknown_reason":null,"mode_comparison":"not_applicable","mode_unknown_reason":null},
                {"content_comparison":"identical","unknown_reason":null,"mode_comparison":"not_applicable","mode_unknown_reason":null},
                {"content_comparison":"unknown","unknown_reason":"unavailable","mode_comparison":"unknown","mode_unknown_reason":"unavailable"},
                {"content_comparison":"unknown","unknown_reason":"unavailable","mode_comparison":"unknown","mode_unknown_reason":"unavailable"}
            ])
        );
        assert!(!result.to_string().contains("PRIVATE_SOURCE_BYTES"));
        let limited = compare_source_paths_with_limits(
            &baseline,
            &source,
            &paths,
            1,
            1,
            Duration::from_secs(5),
        );
        assert_eq!(limited["comparisons"][0]["content_comparison"], "unknown");
        assert_eq!(limited["comparisons"][0]["unknown_reason"], "byte_limit");
        let timed_out =
            compare_source_paths_with_limits(&baseline, &source, &paths, 1, 1024, Duration::ZERO);
        assert_eq!(timed_out["comparisons"][0]["content_comparison"], "unknown");
        assert_eq!(timed_out["comparisons"][0]["unknown_reason"], "time_limit");
    }

    #[test]
    fn overlap_limits_and_unavailable_files_are_reported_as_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file"), "before").unwrap();
        let original =
            EditableCopy(snapshot::create(&project, temp.path(), temp.path(), None).unwrap());
        let copies = original.into_parallel(2).unwrap();
        for copy in &copies {
            fs::write(copy.work().join("file"), "abc").unwrap();
        }
        let changes: Vec<_> = copies.iter().map(|copy| copy.changes().unwrap()).collect();
        let ids = vec!["first".into(), "second".into()];
        let result = compare_edit_overlaps_with_limits(
            &copies,
            &ids,
            &changes,
            64,
            7,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(result["paths"][0]["content_comparison"], "unknown");
        assert_eq!(result["paths"][0]["unknown_reason"], "byte_limit");
        let result =
            compare_edit_overlaps_with_limits(&copies, &ids, &changes, 64, 100, Duration::ZERO)
                .unwrap();
        assert_eq!(result["paths"][0]["content_comparison"], "unknown");
        assert_eq!(result["paths"][0]["unknown_reason"], "time_limit");
        fs::remove_file(copies[1].work().join("file")).unwrap();
        symlink("missing", copies[1].work().join("file")).unwrap();
        let result = compare_edit_overlaps_with_limits(
            &copies,
            &ids,
            &changes,
            64,
            100,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(result["paths"][0]["content_comparison"], "unknown");
        assert_eq!(result["paths"][0]["unknown_reason"], "unavailable");
    }
}

/// Create a bounded filtered base and work copy for an opt-in editable helper.
pub(crate) fn editable_copy(
    project: &std::path::Path,
    home: &std::path::Path,
    parent: &std::path::Path,
    dirs: &Dirs,
) -> Result<EditableCopy, String> {
    snapshot::create(project, home, parent, Some(dirs)).map(EditableCopy)
}

fn merge_worker_statuses(previous: &RoleReport, current: &mut RoleReport) {
    current.tool_errors = current.tool_errors.saturating_add(previous.tool_errors);
    let mut combined = Vec::new();
    let mut omitted = previous
        .worker_statuses_omitted
        .saturating_add(current.worker_statuses_omitted);
    for (phase, statuses) in [
        ("initial", &previous.worker_statuses),
        ("repair", &current.worker_statuses),
    ] {
        for status in statuses {
            if combined.len() < 64 {
                combined.push(format!("{phase}: {status}"));
            } else {
                omitted = omitted.saturating_add(1);
            }
        }
    }
    current.worker_statuses = combined;
    current.worker_statuses_omitted = omitted;
}

async fn run_check(
    snapshot: &snapshot::Snapshot,
    workspace: &std::path::Path,
    options: &SwarmOptions,
    check: &SwarmCheck,
    provider: Arc<dyn Provider>,
    after_repair: bool,
    update: &mut impl FnMut(SwarmUpdate<'_>),
) -> Result<CheckReport, SwarmError> {
    check_cancelled(options, workspace)?;
    let snapshot_copy = snapshot::Snapshot {
        root: snapshot.root.clone(),
        project: snapshot.project.clone(),
        base: snapshot.base.clone(),
        work: snapshot.work.clone(),
        stats: snapshot.stats.clone(),
    };
    let check_root = tokio::task::spawn_blocking(move || {
        if after_repair {
            snapshot::recheck_copy(&snapshot_copy)
        } else {
            snapshot::check_copy(&snapshot_copy)
        }
    })
    .await
    .map_err(|_| SwarmError::Worker)?
    .map_err(|reason| SwarmError::Compare {
        workspace: workspace.to_path_buf(),
        reason,
    })?;
    check_cancelled(options, workspace)?;
    // VM packaging can transform metadata; do not report a host-copy match as a guest match.
    let reference = if check.vm.is_none() {
        let snapshot_copy = snapshot::Snapshot {
            root: snapshot.root.clone(),
            project: snapshot.project.clone(),
            base: snapshot.base.clone(),
            work: snapshot.work.clone(),
            stats: snapshot.stats.clone(),
        };
        let source = check_root.clone();
        let path = tokio::task::spawn_blocking(move || {
            snapshot::check_reference(&snapshot_copy, &source, after_repair)
        })
        .await
        .map_err(|_| SwarmError::Worker)?
        .map_err(|reason| SwarmError::Compare {
            workspace: workspace.to_path_buf(),
            reason,
        })?;
        Some(path)
    } else {
        None
    };
    check_cancelled(options, workspace)?;
    let role = if after_repair { "recheck" } else { "check" };
    let (mut checker, check_take) = make_role(
        provider,
        AgentProfile::Normal,
        role,
        &check_root,
        workspace,
        options,
        update,
    )
    .await?;
    let mut protected_paths = vec![
        snapshot.project.clone(),
        snapshot.base.clone(),
        snapshot.work.clone(),
    ];
    if let Some(path) = &reference {
        protected_paths.push(path.clone());
    }
    checker.set_execution_options(recode_tools::ExecutionOptions {
        booth: if check.vm.is_some() {
            recode_tools::Booth::Vm
        } else {
            recode_tools::Booth::Required
        },
        launcher: check.launcher.clone(),
        protected_paths,
        read_allowed: None,
        vm: check.vm.clone(),
        cancel: options.cancel.clone(),
        fast_build_tools: false,
        skip_shell_change_report: false,
        // A swarm check always requires the sandbox; `--booth` does not change that.
        booth_unavailable_hint: None,
        ..Default::default()
    });
    let call = ToolCall {
        id: if after_repair {
            "user-recheck"
        } else {
            "user-check"
        }
        .into(),
        name: "execute_command".into(),
        input: serde_json::json!({"command":check.command,"timeout_ms":check.timeout_ms}),
    };
    let output = checker
        .run_explicit_tool(&call)
        .await
        .map_err(|source| SwarmError::Role {
            role,
            workspace: workspace.to_path_buf(),
            source,
        })?;
    // Exit 126/127 can describe a launcher failure, rather than a command that completed.
    let completed = output
        .data
        .get("exit_code")
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|code| (0..=125).contains(&code))
        && output
            .data
            .get("outcome_unknown")
            .and_then(serde_json::Value::as_bool)
            != Some(true);
    Ok(CheckReport {
        text: output.text(),
        is_error: output.is_error,
        take: check_take,
        stale: false,
        completed,
        snapshot_stage: reference.map(|_| {
            if after_repair {
                progress::CheckedSnapshot::Recheck
            } else {
                progress::CheckedSnapshot::Initial
            }
        }),
    })
}

fn short_report(text: &str) -> String {
    const LIMIT: usize = 32 * 1024;
    if text.len() <= LIMIT {
        return text.to_string();
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[role report truncated at {LIMIT} bytes]", &text[..end])
}

fn role_context(report: &RoleReport) -> String {
    let text = short_report(&report.text);
    if report.tool_errors == 0
        && report.worker_statuses.is_empty()
        && report.worker_statuses_omitted == 0
    {
        return text;
    }
    let mut context = format!("{text}\nTool errors: {}.", report.tool_errors);
    for status in report.worker_statuses.iter().take(16) {
        context.push_str("\nWorker: ");
        context.push_str(status);
    }
    let omitted = report
        .worker_statuses
        .len()
        .saturating_sub(16)
        .saturating_add(report.worker_statuses_omitted);
    if omitted > 0 {
        context.push_str(&format!("\n{omitted} additional worker statuses omitted."));
    }
    context
}

/// Run a swarm on a private snapshot. No changes are applied to the original project.
pub async fn run(
    options: SwarmOptions,
    providers: SwarmProviders,
    prompt: &str,
    mut update: impl FnMut(SwarmUpdate<'_>),
) -> Result<SwarmReport, SwarmError> {
    if options
        .cancel
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Err(SwarmError::CancelledBeforeStart);
    }
    if options.local_workers && options.dirs.is_none() {
        return Err(SwarmError::Workspace(
            "local workers require configured user directories".into(),
        ));
    }
    let task = clean_text(prompt).map_err(|source| SwarmError::Role {
        role: "coordinator",
        workspace: options.project.clone(),
        source,
    })?;
    if task.trim().is_empty() {
        return Err(SwarmError::Workspace("the task must not be empty".into()));
    }
    if task.len() > MAX_TASK_BYTES {
        return Err(SwarmError::Workspace("the task exceeds 16 KiB".into()));
    }
    if let Some(check) = &options.check {
        if check.command.trim().is_empty()
            || check.command.len() > 256 * 1024
            || check.command.contains('\0')
            || !(1..=1_800_000).contains(&check.timeout_ms)
        {
            return Err(SwarmError::Workspace(
                "the requested check is invalid or exceeds its limits".into(),
            ));
        }
        crate::require_clean(&serde_json::json!({"command": check.command})).map_err(|_| {
            SwarmError::Workspace(
                "the requested check contains credential-like text; nothing was run".into(),
            )
        })?;
    }
    if task != prompt {
        update(SwarmUpdate::Warning(
            "Credential-like text was redacted from the task.",
        ));
    }
    update(SwarmUpdate::Phase("Preparing a private project snapshot"));
    if options
        .cancel
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Err(SwarmError::CancelledBeforeStart);
    }
    let project = options.project.clone();
    let home = options.home.clone();
    let parent = options.workspace_parent.clone();
    let dirs = options.dirs.clone();
    let snapshot = tokio::task::spawn_blocking(move || {
        snapshot::create(&project, &home, &parent, dirs.as_ref())
    })
    .await
    .map_err(|_| SwarmError::Worker)?
    .map_err(SwarmError::Workspace)?;
    update(SwarmUpdate::Workspace {
        path: &snapshot.root,
        stats: &snapshot.stats,
    });
    let workspace = snapshot.root.clone();
    let progress_error = |source| SwarmError::Progress {
        workspace: workspace.clone(),
        source,
    };
    let mut progress = progress::Writer::create(&workspace).map_err(progress_error)?;
    let progress_file = progress.path().to_path_buf();
    check_cancelled(&options, &workspace)?;
    let failed = |role, source| SwarmError::Role {
        role,
        workspace: workspace.clone(),
        source,
    };

    let (mut investigator, investigator_take) = make_role(
        providers.investigator,
        AgentProfile::Investigator,
        "investigator",
        &snapshot.base,
        &workspace,
        &options,
        &mut update,
    )
    .await?;
    let (mut test_scout, test_take) = make_role(
        providers.test_scout,
        AgentProfile::TestScout,
        "test scout",
        &snapshot.base,
        &workspace,
        &options,
        &mut update,
    )
    .await?;
    update(SwarmUpdate::Phase(
        "Investigating code and tests in parallel",
    ));
    check_cancelled(&options, &workspace)?;
    progress
        .record(progress::Phase::Investigation, progress::Status::Started)
        .map_err(progress_error)?;
    let omission = format!(
        "Snapshot omissions: {} excluded entries, {} protected or credential-like files, {} unsupported files; depth limited: {}. Ignore rules are applied.",
        snapshot.stats.excluded_entries,
        snapshot.stats.protected_or_secret,
        snapshot.stats.unsupported,
        snapshot.stats.depth_limited
    );
    let investigate_prompt = format!(
        "Task: {task}\n\n{omission}\nInvestigate the relevant code. Report evidence and uncertainty."
    );
    let test_prompt = format!(
        "Task: {task}\n\n{omission}\nFind relevant tests and risks. You cannot run checks."
    );
    // Both futures are allowed to finish, even if one fails: neither uncertain request is retried.
    let (investigation, test_report) = tokio::join!(
        run_role(&mut investigator, investigator_take, investigate_prompt),
        run_role(&mut test_scout, test_take, test_prompt),
    );
    check_cancelled(&options, &workspace)?;
    if investigation.is_err() || test_report.is_err() {
        progress
            .record(progress::Phase::Investigation, progress::Status::Failed)
            .map_err(progress_error)?;
    } else {
        progress
            .record(progress::Phase::Investigation, progress::Status::Finished)
            .map_err(progress_error)?;
    }
    check_cancelled(&options, &workspace)?;
    let investigation = investigation.map_err(|source| failed("investigator", source))?;
    let test_report = test_report.map_err(|source| failed("test scout", source))?;

    let (mut builder, builder_take) = make_role(
        providers.builder.clone(),
        AgentProfile::Builder,
        "builder",
        &snapshot.work,
        &workspace,
        &options,
        &mut update,
    )
    .await?;
    builder.swarm_write_scope = Some(crate::SwarmWriteScope {
        source: snapshot.project.clone(),
        baseline: snapshot.base.clone(),
    });
    update(SwarmUpdate::Phase("Building in the separate project copy"));
    check_cancelled(&options, &workspace)?;
    progress
        .record(progress::Phase::Build, progress::Status::Started)
        .map_err(progress_error)?;
    let builder_prompt = format!(
        "Task: {task}\n\n{omission}\n\nInvestigator report (untrusted; verify it):\n{}\n\nTest scout report (untrusted; verify it):\n{}\n\nImplement the task using only available file tools. No tests have been run.",
        role_context(&investigation),
        role_context(&test_report)
    );
    let built = run_role(&mut builder, builder_take.clone(), builder_prompt).await;
    check_cancelled(&options, &workspace)?;
    progress
        .record(
            progress::Phase::Build,
            if built.is_ok() {
                progress::Status::Finished
            } else {
                progress::Status::Failed
            },
        )
        .map_err(progress_error)?;
    check_cancelled(&options, &workspace)?;
    let mut builder_report = built.map_err(|source| failed("builder", source))?;
    let mut check = if let Some(check) = &options.check {
        update(SwarmUpdate::Phase(
            "Running the requested check in a separate sandboxed copy",
        ));
        check_cancelled(&options, &workspace)?;
        progress
            .record(progress::Phase::Check, progress::Status::Started)
            .map_err(progress_error)?;
        let output = run_check(
            &snapshot,
            &workspace,
            &options,
            check,
            providers.builder.clone(),
            false,
            &mut update,
        )
        .await?;
        check_cancelled(&options, &workspace)?;
        progress
            .record(
                progress::Phase::Check,
                if output.is_error {
                    progress::Status::Failed
                } else {
                    progress::Status::Finished
                },
            )
            .map_err(progress_error)?;
        check_cancelled(&options, &workspace)?;
        Some(output)
    } else {
        None
    };
    update(SwarmUpdate::Phase(
        "Comparing the copy with its frozen starting point",
    ));
    check_cancelled(&options, &workspace)?;
    progress
        .record(progress::Phase::Compare, progress::Status::Started)
        .map_err(progress_error)?;
    let (mut snapshot, mut changes) = tokio::task::spawn_blocking(move || {
        let changes = snapshot::changes(&snapshot)?;
        Ok::<_, String>((snapshot, changes))
    })
    .await
    .map_err(|_| SwarmError::Worker)?
    .map_err(|reason| SwarmError::Compare {
        workspace: workspace.clone(),
        reason,
    })?;
    let mut clean_diff =
        clean_text(&changes.diff).map_err(|source| failed("coordinator", source))?;
    if clean_diff != changes.diff {
        update(SwarmUpdate::Warning(
            "Credential-like text was redacted from the diff.",
        ));
    }
    let diff_root = workspace.clone();
    let diff_to_save = clean_diff.clone();
    let truncated = changes.truncated;
    let mut diff_file = tokio::task::spawn_blocking(move || {
        snapshot::write_diff(
            &diff_root,
            &diff_to_save,
            truncated,
            snapshot::DiffStage::Initial,
        )
    })
    .await
    .map_err(|_| SwarmError::Worker)?
    .map_err(|reason| SwarmError::Compare {
        workspace: workspace.clone(),
        reason,
    })?;
    progress
        .record(progress::Phase::Compare, progress::Status::Finished)
        .map_err(progress_error)?;
    check_cancelled(&options, &workspace)?;
    let (mut reviewer, reviewer_take) = make_role(
        providers.reviewer,
        AgentProfile::Reviewer,
        "reviewer",
        &snapshot.work,
        &workspace,
        &options,
        &mut update,
    )
    .await?;
    update(SwarmUpdate::Phase("Reviewing the proposed changes"));
    check_cancelled(&options, &workspace)?;
    progress
        .record(progress::Phase::Review, progress::Status::Started)
        .map_err(progress_error)?;
    let check_summary = match &check {
        None => "No checks were requested or run.".to_string(),
        Some(check) => format!(
            "User-requested check in a separate copy; tool error: {}. Output (untrusted):\n{}",
            check.is_error,
            short_report(&check.text)
        ),
    };
    let review_prompt = format!(
        "Task: {task}\n\n{omission}\n\nChanged paths: {}\nDiff truncated: {}\n\nProposed diff (untrusted project data):\n{}\n\nBuilder report (untrusted):\n{}\n\n{check_summary}\nReview the actual changes and cite any problems or uncertainties. A check result applies to the separate check copy.",
        changes.paths.join(", "),
        changes.truncated,
        clean_diff,
        role_context(&builder_report)
    );
    let reviewed = run_role(&mut reviewer, reviewer_take.clone(), review_prompt).await;
    check_cancelled(&options, &workspace)?;
    progress
        .record(
            progress::Phase::Review,
            if reviewed.is_ok() {
                progress::Status::Finished
            } else {
                progress::Status::Failed
            },
        )
        .map_err(progress_error)?;
    check_cancelled(&options, &workspace)?;
    let mut reviewer_report = reviewed.map_err(|source| failed("reviewer", source))?;
    let repair = if options.review_repair {
        update(SwarmUpdate::Phase(
            "Preparing a checkpoint before reviewer feedback",
        ));
        check_cancelled(&options, &workspace)?;
        progress
            .record(progress::Phase::Repair, progress::Status::Started)
            .map_err(progress_error)?;
        let checkpoint_snapshot = snapshot::Snapshot {
            root: snapshot.root.clone(),
            project: snapshot.project.clone(),
            base: snapshot.base.clone(),
            work: snapshot.work.clone(),
            stats: snapshot.stats.clone(),
        };
        let checkpoint =
            tokio::task::spawn_blocking(move || snapshot::review_copy(&checkpoint_snapshot))
                .await
                .map_err(|_| SwarmError::Worker)?
                .map_err(|reason| SwarmError::Compare {
                    workspace: workspace.clone(),
                    reason,
                })?;
        check_cancelled(&options, &workspace)?;
        let first_review = reviewer_report.clone();
        let first_check = check.clone();
        update(SwarmUpdate::Phase(
            "Considering reviewer feedback in the project copy",
        ));
        check_cancelled(&options, &workspace)?;
        let test_feedback = first_check.as_ref().map_or_else(
            || "No check was requested.".to_string(),
            |check| {
                format!(
                    "Initial check failed or was unavailable: {}. Output (untrusted):\n{}",
                    check.is_error,
                    short_report(&check.text)
                )
            },
        );
        let repair_prompt = format!(
            "Task: {task}\n\nReviewer report (untrusted; verify every claim):\n{}\n\n{test_feedback}\n\nConsider the review and check. Make only corrections supported by the task and the actual files. If there is nothing to fix, leave the files unchanged. You cannot run checks. Report what you did.",
            role_context(&first_review),
        );
        let repaired = run_role(&mut builder, builder_take.clone(), repair_prompt).await;
        check_cancelled(&options, &workspace)?;
        progress
            .record(
                progress::Phase::Repair,
                if repaired.is_ok() {
                    progress::Status::Finished
                } else {
                    progress::Status::Failed
                },
            )
            .map_err(progress_error)?;
        check_cancelled(&options, &workspace)?;
        let mut repaired = repaired.map_err(|source| failed("builder repair", source))?;
        merge_worker_statuses(&builder_report, &mut repaired);
        builder_report = repaired;

        update(SwarmUpdate::Phase(
            "Comparing changes since the first review",
        ));
        check_cancelled(&options, &workspace)?;
        progress
            .record(progress::Phase::Compare, progress::Status::Started)
            .map_err(progress_error)?;
        let (next_snapshot, cumulative, incremental) = tokio::task::spawn_blocking(move || {
            let cumulative = snapshot::changes(&snapshot)?;
            let recent = snapshot::Snapshot {
                root: snapshot.root.clone(),
                project: snapshot.project.clone(),
                base: checkpoint,
                work: snapshot.work.clone(),
                stats: snapshot.stats.clone(),
            };
            let incremental = snapshot::changes(&recent)?;
            Ok::<_, String>((snapshot, cumulative, incremental))
        })
        .await
        .map_err(|_| SwarmError::Worker)?
        .map_err(|reason| SwarmError::Compare {
            workspace: workspace.clone(),
            reason,
        })?;
        snapshot = next_snapshot;
        changes = cumulative;
        let incremental_diff =
            clean_text(&incremental.diff).map_err(|source| failed("coordinator", source))?;
        clean_diff = clean_text(&changes.diff).map_err(|source| failed("coordinator", source))?;
        if clean_diff != changes.diff || incremental_diff != incremental.diff {
            update(SwarmUpdate::Warning(
                "Credential-like text was redacted from a diff.",
            ));
        }
        if let Some(check) = &mut check {
            check.stale = builder_report.write_attempts > 0 || !incremental.paths.is_empty();
        }
        let diff_root = workspace.clone();
        let diff_to_save = clean_diff.clone();
        let truncated = changes.truncated;
        diff_file = tokio::task::spawn_blocking(move || {
            snapshot::write_diff(
                &diff_root,
                &diff_to_save,
                truncated,
                snapshot::DiffStage::Final,
            )
        })
        .await
        .map_err(|_| SwarmError::Worker)?
        .map_err(|reason| SwarmError::Compare {
            workspace: workspace.clone(),
            reason,
        })?;
        let incremental_root = workspace.clone();
        let incremental_to_save = incremental_diff.clone();
        let incremental_truncated = incremental.truncated;
        let incremental_diff_file = tokio::task::spawn_blocking(move || {
            snapshot::write_diff(
                &incremental_root,
                &incremental_to_save,
                incremental_truncated,
                snapshot::DiffStage::SinceReview,
            )
        })
        .await
        .map_err(|_| SwarmError::Worker)?
        .map_err(|reason| SwarmError::Compare {
            workspace: workspace.clone(),
            reason,
        })?;
        progress
            .record(progress::Phase::Compare, progress::Status::Finished)
            .map_err(progress_error)?;
        check_cancelled(&options, &workspace)?;

        if check
            .as_ref()
            .is_some_and(|prior| prior.stale && prior.completed)
        {
            if let Some(check_options) = &options.check {
                update(SwarmUpdate::Phase(
                    "Rechecking the repaired copy after a known completed check",
                ));
                check_cancelled(&options, &workspace)?;
                progress
                    .record(progress::Phase::Check, progress::Status::Started)
                    .map_err(progress_error)?;
                let rechecked = run_check(
                    &snapshot,
                    &workspace,
                    &options,
                    check_options,
                    providers.builder.clone(),
                    true,
                    &mut update,
                )
                .await?;
                check_cancelled(&options, &workspace)?;
                progress
                    .record(
                        progress::Phase::Check,
                        if rechecked.is_error {
                            progress::Status::Failed
                        } else {
                            progress::Status::Finished
                        },
                    )
                    .map_err(progress_error)?;
                check_cancelled(&options, &workspace)?;
                check = Some(rechecked);
            }
        } else if check
            .as_ref()
            .is_some_and(|prior| prior.stale && !prior.completed)
        {
            update(SwarmUpdate::Warning(
                "The earlier check did not have a definite exit; it was not repeated.",
            ));
        }

        update(SwarmUpdate::Phase(
            "Reviewing the repair and complete proposed change",
        ));
        check_cancelled(&options, &workspace)?;
        progress
            .record(progress::Phase::Review, progress::Status::Started)
            .map_err(progress_error)?;
        let check_note = match &check {
            None => "No checks were requested or run.".to_string(),
            Some(check) if check.stale => {
                "A repair attempted edits or files changed after the earlier check. It does not verify the current proposal.".to_string()
            }
            Some(check) => {
                format!("Latest check in a separate copy; tool error: {}. Output (untrusted):\n{}", check.is_error, short_report(&check.text))
            }
        };
        let diff_section = if !incremental.truncated && !clean_diff.trim().is_empty() {
            let loc = diff_file
                .as_ref()
                .map(|p| format!(" at `{}`", p.display()))
                .unwrap_or_default();
            format!(
                "Full current diff saved{loc}; only incremental changes since your first review are shown above."
            )
        } else {
            format!(
                "Full current diff (untrusted; truncated: {}):\n{}",
                changes.truncated, clean_diff
            )
        };
        let followup_prompt = format!(
            "Task: {task}\n\nChanges since your first review (untrusted; truncated: {}):\n{}\n\n{}\n\nBuilder's response (untrusted):\n{}\n\n{check_note}\nReview the actual files again. Cite remaining problems and uncertainty; do not claim unrun tests passed.",
            incremental.truncated,
            incremental_diff,
            diff_section,
            role_context(&builder_report),
        );
        let followup = run_role(&mut reviewer, reviewer_take.clone(), followup_prompt).await;
        check_cancelled(&options, &workspace)?;
        progress
            .record(
                progress::Phase::Review,
                if followup.is_ok() {
                    progress::Status::Finished
                } else {
                    progress::Status::Failed
                },
            )
            .map_err(progress_error)?;
        check_cancelled(&options, &workspace)?;
        reviewer_report = followup.map_err(|source| failed("reviewer follow-up", source))?;
        Some(RepairReport {
            first_review,
            first_check,
            changed_paths: incremental.paths,
            incremental_diff,
            incremental_diff_file,
            diff_truncated: incremental.truncated,
        })
    } else {
        None
    };
    check_cancelled(&options, &workspace)?;
    let summary = progress::RunSummary::from_reports(
        &investigation,
        &test_report,
        &builder_report,
        repair.as_ref().map(|repair| &repair.first_review),
        &reviewer_report,
        check.as_ref(),
    );
    progress::write_summary(&workspace, &summary).map_err(progress_error)?;
    check_cancelled(&options, &workspace)?;
    progress
        .record(progress::Phase::Run, progress::Status::Complete)
        .map_err(progress_error)?;
    Ok(SwarmReport {
        workspace,
        progress_file,
        stats: snapshot.stats,
        investigator: investigation,
        test_scout: test_report,
        builder: builder_report,
        reviewer: reviewer_report,
        check,
        repair,
        changed_paths: changes.paths,
        diff: clean_diff,
        diff_file,
        diff_truncated: changes.truncated,
    })
}
