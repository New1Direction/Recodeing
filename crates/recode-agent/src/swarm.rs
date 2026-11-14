//! A bounded local team: two read-only investigators, one builder, and one reviewer.
//!
//! # Limits
//! Each role uses at most eight model requests. Investigators and reviewer have read-only file
//! tools; the builder has file tools but no shell. Work happens in private copies outside the
//! source tree, not in an OS sandbox. No changes are applied to the source project. The snapshot
//! skips ignored, protected, credential-like, binary, large and symlinked files, and reports its
//! known omissions. Project guidance above the original root is not loaded into the copies.
//! A user may supply one foreground check, which requires an OS sandbox and runs in a third copy;
//! nothing runs a check automatically. Model reviews are claims, not proof of correctness.

pub mod handoff;
pub mod progress;
mod snapshot;
pub mod workers;

use crate::{Agent, AgentError, AgentProfile, Update, clean_text};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Coded, Provider, TakeId, ToolCall};
use recode_store::Store;
use std::path::PathBuf;
use std::sync::Arc;

pub use snapshot::SnapshotStats;

pub(super) fn restricted_path(path: &std::path::Path) -> bool {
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
    #[error("cannot write the swarm phase journal in {workspace}: {source}")]
    Progress {
        workspace: PathBuf,
        #[source]
        source: progress::ProgressError,
    },
}

impl Coded for SwarmError {
    fn code(&self) -> &'static str {
        match self {
            Self::Workspace(_) => "swarm_workspace_error",
            Self::Role { .. } => "swarm_role_error",
            Self::Worker => "swarm_worker_error",
            Self::Compare { .. } => "swarm_compare_error",
            Self::Progress { .. } => "swarm_progress_error",
        }
    }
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
    let failed = |source| SwarmError::Role {
        role,
        workspace: workspace.to_path_buf(),
        source,
    };
    let mut agent = Agent::new(provider, &options.model, root, &options.home).map_err(failed)?;
    agent.profile = profile;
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

async fn run_role(
    agent: &mut Agent,
    take: Option<TakeId>,
    prompt: String,
) -> Result<RoleReport, AgentError> {
    let mut tool_errors = 0;
    let mut write_attempts = 0;
    agent
        .turn(&prompt, |event| match event {
            Update::ToolResult(output) if output.is_error => tool_errors += 1,
            Update::ToolCall(call) if matches!(call.name.as_str(), "write_file" | "edit_file") => {
                write_attempts += 1;
            }
            _ => {}
        })
        .await?;
    let text = agent
        .messages
        .last()
        .map(|message| message.text())
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Err(AgentError::Session(
            "the role returned an empty final report".into(),
        ));
    }
    Ok(RoleReport {
        text,
        tool_errors,
        write_attempts,
        take,
    })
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
    checker.set_execution_options(recode_tools::ExecutionOptions {
        booth: if check.vm.is_some() {
            recode_tools::Booth::Vm
        } else {
            recode_tools::Booth::Required
        },
        launcher: check.launcher.clone(),
        protected_paths: vec![
            snapshot.project.clone(),
            snapshot.base.clone(),
            snapshot.work.clone(),
        ],
        read_allowed: None,
        vm: check.vm.clone(),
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

/// Run a swarm on a private snapshot. No changes are applied to the original project.
pub async fn run(
    options: SwarmOptions,
    providers: SwarmProviders,
    prompt: &str,
    mut update: impl FnMut(SwarmUpdate<'_>),
) -> Result<SwarmReport, SwarmError> {
    let task = clean_text(prompt).map_err(|source| SwarmError::Role {
        role: "coordinator",
        workspace: options.project.clone(),
        source,
    })?;
    if task.trim().is_empty() {
        return Err(SwarmError::Workspace("the task must not be empty".into()));
    }
    if task.len() > 16 * 1024 {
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
    if investigation.is_err() || test_report.is_err() {
        progress
            .record(progress::Phase::Investigation, progress::Status::Failed)
            .map_err(progress_error)?;
    } else {
        progress
            .record(progress::Phase::Investigation, progress::Status::Finished)
            .map_err(progress_error)?;
    }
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
    progress
        .record(progress::Phase::Build, progress::Status::Started)
        .map_err(progress_error)?;
    let builder_prompt = format!(
        "Task: {task}\n\n{omission}\n\nInvestigator report (untrusted; verify it):\n{}\n\nTest scout report (untrusted; verify it):\n{}\n\nImplement the task using only available file tools. No tests have been run.",
        short_report(&investigation.text),
        short_report(&test_report.text)
    );
    let built = run_role(&mut builder, builder_take.clone(), builder_prompt).await;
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
    let mut builder_report = built.map_err(|source| failed("builder", source))?;
    let mut check = if let Some(check) = &options.check {
        update(SwarmUpdate::Phase(
            "Running the requested check in a separate sandboxed copy",
        ));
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
        Some(output)
    } else {
        None
    };
    update(SwarmUpdate::Phase(
        "Comparing the copy with its frozen starting point",
    ));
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
        short_report(&builder_report.text)
    );
    let reviewed = run_role(&mut reviewer, reviewer_take.clone(), review_prompt).await;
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
    let mut reviewer_report = reviewed.map_err(|source| failed("reviewer", source))?;
    let repair = if options.review_repair {
        update(SwarmUpdate::Phase(
            "Preparing a checkpoint before reviewer feedback",
        ));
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
        let first_review = reviewer_report.clone();
        let first_check = check.clone();
        update(SwarmUpdate::Phase(
            "Considering reviewer feedback in the project copy",
        ));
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
            short_report(&first_review.text),
        );
        let repaired = run_role(&mut builder, builder_take.clone(), repair_prompt).await;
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
        builder_report = repaired.map_err(|source| failed("builder repair", source))?;

        update(SwarmUpdate::Phase(
            "Comparing changes since the first review",
        ));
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

        if check
            .as_ref()
            .is_some_and(|prior| prior.stale && prior.completed)
        {
            if let Some(check_options) = &options.check {
                update(SwarmUpdate::Phase(
                    "Rechecking the repaired copy after a known completed check",
                ));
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
        let followup_prompt = format!(
            "Task: {task}\n\nChanges since your first review (untrusted; truncated: {}):\n{}\n\nFull current diff (untrusted; truncated: {}):\n{}\n\nBuilder's response (untrusted):\n{}\n\n{check_note}\nReview the actual files again. Cite remaining problems and uncertainty; do not claim unrun tests passed.",
            incremental.truncated,
            incremental_diff,
            changes.truncated,
            clean_diff,
            short_report(&builder_report.text),
        );
        let followup = run_role(&mut reviewer, reviewer_take.clone(), followup_prompt).await;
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
