//! One run of a swarm: its phases, one after the other.

use super::check::run_check;
use super::roles::{make_role, merge_worker_statuses, role_context, run_role, short_report};
use super::snapshot::{self, DiffStage, Snapshot};
use super::{
    CheckReport, MAX_TASK_BYTES, RepairReport, RoleReport, SwarmCheck, SwarmError, SwarmOptions,
    SwarmProviders, SwarmReport, SwarmUpdate, check_cancelled, in_background, progress,
};
use crate::{Agent, AgentError, AgentProfile, clean_text};
use progress::{Phase, Status};
use recode_core::{CancellationToken, Provider, TakeId};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_CHECK_BYTES: usize = 256 * 1024;
const MAX_CHECK_MS: u64 = 1_800_000;

/// Run a swarm on a private snapshot. No changes are applied to the original project.
pub async fn run(
    options: SwarmOptions,
    providers: SwarmProviders,
    prompt: &str,
    mut update: impl FnMut(SwarmUpdate<'_>),
) -> Result<SwarmReport, SwarmError> {
    let task = task_of(&options, prompt)?;
    if task != prompt {
        update(SwarmUpdate::Warning(
            "Credential-like text was redacted from the task.",
        ));
    }
    update(SwarmUpdate::Phase("Preparing a private project snapshot"));
    not_cancelled_before_start(&options)?;
    let snapshot = copy_project(&options).await?;
    update(SwarmUpdate::Workspace {
        path: &snapshot.root,
        stats: &snapshot.stats,
    });
    let mut run = Run::start(&options, task, &snapshot, update)?;
    let found = run
        .investigate(&snapshot.base, providers.investigator, providers.test_scout)
        .await?;
    let mut builder = run
        .build(&snapshot, providers.builder.clone(), &found)
        .await?;
    let said = "Running the requested check in a separate sandboxed copy";
    let mut check = run
        .check(&snapshot, providers.builder.clone(), false, said)
        .await?;
    let mut proposal = run.compare(snapshot).await?;
    let mut reviewer = run
        .review(
            providers.reviewer,
            &proposal,
            &builder.report,
            check.as_ref(),
        )
        .await?;
    let mut repair = None;
    if options.review_repair {
        let team = (&mut builder, &mut reviewer);
        let done = run
            .repair(proposal, team, providers.builder, &mut check)
            .await?;
        proposal = done.0;
        repair = Some(done.1);
    }
    run.finish(&found, &builder.report, &reviewer.report, &repair, &check)?;
    Ok(SwarmReport {
        progress_file: run.progress.path().to_path_buf(),
        workspace: run.workspace,
        stats: proposal.snapshot.stats,
        investigator: found.code,
        test_scout: found.tests,
        builder: builder.report,
        reviewer: reviewer.report,
        check,
        repair,
        changed_paths: proposal.changes.paths,
        diff: proposal.changes.diff,
        diff_file: proposal.changes.file,
        diff_truncated: proposal.changes.truncated,
    })
}

/// The task, redacted, if a run can begin with it and with `options`.
fn task_of(options: &SwarmOptions, prompt: &str) -> Result<String, SwarmError> {
    not_cancelled_before_start(options)?;
    let refused = |reason: &str| Err(SwarmError::Workspace(reason.into()));
    if options.local_workers && options.dirs.is_none() {
        return refused("local workers require configured user directories");
    }
    let task = clean_text(prompt).map_err(|source| SwarmError::Role {
        role: "coordinator",
        workspace: options.project.clone(),
        source,
    })?;
    if task.trim().is_empty() {
        return refused("the task must not be empty");
    }
    if task.len() > MAX_TASK_BYTES {
        return refused("the task exceeds 16 KiB");
    }
    if let Some(check) = &options.check {
        if !is_within_limits(check) {
            return refused("the requested check is invalid or exceeds its limits");
        }
        if crate::require_clean(&serde_json::json!({"command": check.command})).is_err() {
            return refused("the requested check contains credential-like text; nothing was run");
        }
    }
    Ok(task)
}

fn is_within_limits(check: &SwarmCheck) -> bool {
    !check.command.trim().is_empty()
        && check.command.len() <= MAX_CHECK_BYTES
        && !check.command.contains('\0')
        && (1..=MAX_CHECK_MS).contains(&check.timeout_ms)
}

fn not_cancelled_before_start(options: &SwarmOptions) -> Result<(), SwarmError> {
    let cancel = options.cancel.as_ref();
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(SwarmError::CancelledBeforeStart);
    }
    Ok(())
}

async fn copy_project(options: &SwarmOptions) -> Result<Snapshot, SwarmError> {
    let project = options.project.clone();
    let home = options.home.clone();
    let parent = options.workspace_parent.clone();
    let dirs = options.dirs.clone();
    tokio::task::spawn_blocking(move || snapshot::create(&project, &home, &parent, dirs.as_ref()))
        .await
        .map_err(|_| SwarmError::Worker)?
        .map_err(SwarmError::Workspace)
}

/// A run that has its copies.
struct Run<'a, U> {
    options: &'a SwarmOptions,
    update: U,
    /// The task, redacted.
    task: String,
    /// What the copies do not have, as it is told to each role.
    omission: String,
    workspace: PathBuf,
    progress: progress::Writer,
}

/// A role that is asked more than once, and its last report.
struct Member {
    agent: Agent,
    take: Option<TakeId>,
    report: RoleReport,
}

struct Found {
    code: RoleReport,
    tests: RoleReport,
}

/// The copies, and what the builder has changed in them.
struct Proposal {
    snapshot: Snapshot,
    changes: Compared,
}

/// What changed between two folders. `diff` is redacted.
struct Compared {
    paths: Vec<String>,
    diff: String,
    truncated: bool,
    file: Option<PathBuf>,
}

impl<'a, U: FnMut(SwarmUpdate<'_>)> Run<'a, U> {
    fn start(
        options: &'a SwarmOptions,
        task: String,
        snapshot: &Snapshot,
        update: U,
    ) -> Result<Run<'a, U>, SwarmError> {
        let workspace = snapshot.root.clone();
        let progress =
            progress::Writer::create(&workspace).map_err(|source| SwarmError::Progress {
                workspace: workspace.clone(),
                source,
            })?;
        check_cancelled(options, &workspace)?;
        let omission = format!(
            "Snapshot omissions: {} excluded entries, {} protected or credential-like files, {} unsupported files; depth limited: {}. Ignore rules are applied.",
            snapshot.stats.excluded_entries,
            snapshot.stats.protected_or_secret,
            snapshot.stats.unsupported,
            snapshot.stats.depth_limited
        );
        Ok(Run {
            options,
            update,
            task,
            omission,
            workspace,
            progress,
        })
    }

    fn check_cancelled(&self) -> Result<(), SwarmError> {
        check_cancelled(self.options, &self.workspace)
    }

    fn record(&mut self, phase: Phase, status: Status) -> Result<(), SwarmError> {
        let written = self.progress.record(phase, status);
        written.map_err(|source| self.unwritten(source))
    }

    fn unwritten(&self, source: progress::ProgressError) -> SwarmError {
        SwarmError::Progress {
            workspace: self.workspace.clone(),
            source,
        }
    }

    fn failed(&self, role: &'static str, source: AgentError) -> SwarmError {
        SwarmError::Role {
            role,
            workspace: self.workspace.clone(),
            source,
        }
    }

    /// Says what comes next and writes down that it has begun.
    fn begin(&mut self, phase: Phase, said: &'static str) -> Result<(), SwarmError> {
        (self.update)(SwarmUpdate::Phase(said));
        self.check_cancelled()?;
        self.record(phase, Status::Started)
    }

    /// Writes down how it ended. A run that was stopped meanwhile says nothing of it: it may not be known.
    fn end(&mut self, phase: Phase, is_good: bool) -> Result<(), SwarmError> {
        self.check_cancelled()?;
        let status = if is_good {
            Status::Finished
        } else {
            Status::Failed
        };
        self.record(phase, status)?;
        self.check_cancelled()
    }

    async fn role(
        &mut self,
        provider: Arc<dyn Provider>,
        profile: AgentProfile,
        role: &'static str,
        root: &Path,
    ) -> Result<(Agent, Option<TakeId>), SwarmError> {
        let (workspace, options) = (&self.workspace, self.options);
        let update = &mut self.update;
        make_role(provider, profile, role, root, workspace, options, update).await
    }

    async fn investigate(
        &mut self,
        base: &Path,
        investigator: Arc<dyn Provider>,
        test_scout: Arc<dyn Provider>,
    ) -> Result<Found, SwarmError> {
        let (mut investigator, investigator_take) = self
            .role(
                investigator,
                AgentProfile::Investigator,
                "investigator",
                base,
            )
            .await?;
        let (mut test_scout, test_take) = self
            .role(test_scout, AgentProfile::TestScout, "test scout", base)
            .await?;
        self.begin(
            Phase::Investigation,
            "Investigating code and tests in parallel",
        )?;
        let (task, omission) = (&self.task, &self.omission);
        let investigate_prompt = format!(
            "Task: {task}\n\n{omission}\nInvestigate the relevant code. Report evidence and uncertainty."
        );
        let test_prompt = format!(
            "Task: {task}\n\n{omission}\nFind relevant tests and risks. You cannot run checks."
        );
        // Both futures are allowed to finish, even if one fails: neither uncertain request is retried.
        let (code, tests) = tokio::join!(
            run_role(&mut investigator, investigator_take, investigate_prompt),
            run_role(&mut test_scout, test_take, test_prompt),
        );
        self.end(Phase::Investigation, code.is_ok() && tests.is_ok())?;
        Ok(Found {
            code: code.map_err(|source| self.failed("investigator", source))?,
            tests: tests.map_err(|source| self.failed("test scout", source))?,
        })
    }

    async fn build(
        &mut self,
        snapshot: &Snapshot,
        provider: Arc<dyn Provider>,
        found: &Found,
    ) -> Result<Member, SwarmError> {
        let (mut agent, take) = self
            .role(provider, AgentProfile::Builder, "builder", &snapshot.work)
            .await?;
        agent.swarm_write_scope = Some(crate::SwarmWriteScope {
            source: snapshot.project.clone(),
            baseline: snapshot.base.clone(),
        });
        self.begin(Phase::Build, "Building in the separate project copy")?;
        let prompt = format!(
            "Task: {}\n\n{}\n\nInvestigator report (untrusted; verify it):\n{}\n\nTest scout report (untrusted; verify it):\n{}\n\nImplement the task using only available file tools. No tests have been run.",
            self.task,
            self.omission,
            role_context(&found.code),
            role_context(&found.tests)
        );
        let built = run_role(&mut agent, take.clone(), prompt).await;
        self.end(Phase::Build, built.is_ok())?;
        let report = built.map_err(|source| self.failed("builder", source))?;
        Ok(Member {
            agent,
            take,
            report,
        })
    }

    /// Runs the check that the person asked for, if there is one.
    async fn check(
        &mut self,
        snapshot: &Snapshot,
        provider: Arc<dyn Provider>,
        after_repair: bool,
        said: &'static str,
    ) -> Result<Option<CheckReport>, SwarmError> {
        let options = self.options;
        let Some(check) = &options.check else {
            return Ok(None);
        };
        self.begin(Phase::Check, said)?;
        let output = run_check(
            snapshot,
            &self.workspace,
            options,
            check,
            provider,
            after_repair,
            &mut self.update,
        )
        .await?;
        self.end(Phase::Check, !output.is_error)?;
        Ok(Some(output))
    }

    async fn compare(&mut self, snapshot: Snapshot) -> Result<Proposal, SwarmError> {
        self.begin(
            Phase::Compare,
            "Comparing the copy with its frozen starting point",
        )?;
        let (snapshot, changes) = in_background(&self.workspace, move || {
            let changes = snapshot::changes(&snapshot)?;
            Ok((snapshot, changes))
        })
        .await?;
        let diff = self.redacted(&changes)?;
        if diff != changes.diff {
            (self.update)(SwarmUpdate::Warning(
                "Credential-like text was redacted from the diff.",
            ));
        }
        let changes = self.saved(changes, diff, DiffStage::Initial).await?;
        self.record(Phase::Compare, Status::Finished)?;
        self.check_cancelled()?;
        Ok(Proposal { snapshot, changes })
    }

    fn redacted(&self, changes: &snapshot::Changes) -> Result<String, SwarmError> {
        clean_text(&changes.diff).map_err(|source| self.failed("coordinator", source))
    }

    /// `changes` with its redacted `diff`, which is saved in the workspace.
    async fn saved(
        &mut self,
        changes: snapshot::Changes,
        diff: String,
        stage: DiffStage,
    ) -> Result<Compared, SwarmError> {
        let (root, to_save) = (self.workspace.clone(), diff.clone());
        let truncated = changes.truncated;
        let file = in_background(&self.workspace, move || {
            snapshot::write_diff(&root, &to_save, truncated, stage)
        })
        .await?;
        Ok(Compared {
            paths: changes.paths,
            diff,
            truncated,
            file,
        })
    }

    async fn review(
        &mut self,
        provider: Arc<dyn Provider>,
        proposal: &Proposal,
        built: &RoleReport,
        check: Option<&CheckReport>,
    ) -> Result<Member, SwarmError> {
        let (mut agent, take) = self
            .role(
                provider,
                AgentProfile::Reviewer,
                "reviewer",
                &proposal.snapshot.work,
            )
            .await?;
        self.begin(Phase::Review, "Reviewing the proposed changes")?;
        let check_summary = match check {
            None => "No checks were requested or run.".to_string(),
            Some(check) => format!(
                "User-requested check in a separate copy; tool error: {}. Output (untrusted):\n{}",
                check.is_error,
                short_report(&check.text)
            ),
        };
        let prompt = format!(
            "Task: {}\n\n{}\n\nChanged paths: {}\nDiff truncated: {}\n\nProposed diff (untrusted project data):\n{}\n\nBuilder report (untrusted):\n{}\n\n{check_summary}\nReview the actual changes and cite any problems or uncertainties. A check result applies to the separate check copy.",
            self.task,
            self.omission,
            proposal.changes.paths.join(", "),
            proposal.changes.truncated,
            proposal.changes.diff,
            role_context(built)
        );
        let reviewed = run_role(&mut agent, take.clone(), prompt).await;
        self.end(Phase::Review, reviewed.is_ok())?;
        let report = reviewed.map_err(|source| self.failed("reviewer", source))?;
        Ok(Member {
            agent,
            take,
            report,
        })
    }

    /// Lets the builder consider the review once, and has the result checked and reviewed again.
    async fn repair(
        &mut self,
        proposal: Proposal,
        (builder, reviewer): (&mut Member, &mut Member),
        provider: Arc<dyn Provider>,
        check: &mut Option<CheckReport>,
    ) -> Result<(Proposal, RepairReport), SwarmError> {
        let first_review = reviewer.report.clone();
        let first_check = check.clone();
        let checkpoint = self
            .correct(&proposal.snapshot, builder, &first_review, check.as_ref())
            .await?;
        let (proposal, since) = self.compare_since(proposal.snapshot, checkpoint).await?;
        if let Some(check) = check {
            check.stale = builder.report.write_attempts > 0 || !since.paths.is_empty();
        }
        self.check_again(&proposal.snapshot, provider, check)
            .await?;
        self.review_again(&proposal, &since, &builder.report, reviewer, check.as_ref())
            .await?;
        let report = RepairReport {
            first_review,
            first_check,
            changed_paths: since.paths,
            incremental_diff: since.diff,
            incremental_diff_file: since.file,
            diff_truncated: since.truncated,
        };
        Ok((proposal, report))
    }

    /// The builder's second turn. Gives the copy that was made before it.
    async fn correct(
        &mut self,
        snapshot: &Snapshot,
        builder: &mut Member,
        review: &RoleReport,
        check: Option<&CheckReport>,
    ) -> Result<PathBuf, SwarmError> {
        self.begin(
            Phase::Repair,
            "Preparing a checkpoint before reviewer feedback",
        )?;
        let copied = snapshot.clone();
        let checkpoint =
            in_background(&self.workspace, move || snapshot::review_copy(&copied)).await?;
        self.check_cancelled()?;
        (self.update)(SwarmUpdate::Phase(
            "Considering reviewer feedback in the project copy",
        ));
        self.check_cancelled()?;
        let test_feedback = check.map_or_else(
            || "No check was requested.".to_string(),
            |check| {
                format!(
                    "Initial check failed or was unavailable: {}. Output (untrusted):\n{}",
                    check.is_error,
                    short_report(&check.text)
                )
            },
        );
        let prompt = format!(
            "Task: {}\n\nReviewer report (untrusted; verify every claim):\n{}\n\n{test_feedback}\n\nConsider the review and check. Make only corrections supported by the task and the actual files. If there is nothing to fix, leave the files unchanged. You cannot run checks. Report what you did.",
            self.task,
            role_context(review),
        );
        let repaired = run_role(&mut builder.agent, builder.take.clone(), prompt).await;
        self.end(Phase::Repair, repaired.is_ok())?;
        let mut repaired = repaired.map_err(|source| self.failed("builder repair", source))?;
        merge_worker_statuses(&builder.report, &mut repaired);
        builder.report = repaired;
        Ok(checkpoint)
    }

    /// Everything that was changed, and what of it since `checkpoint`.
    async fn compare_since(
        &mut self,
        snapshot: Snapshot,
        checkpoint: PathBuf,
    ) -> Result<(Proposal, Compared), SwarmError> {
        self.begin(Phase::Compare, "Comparing changes since the first review")?;
        let (snapshot, all, since) = in_background(&self.workspace, move || {
            let all = snapshot::changes(&snapshot)?;
            let since = snapshot::changes(&Snapshot {
                base: checkpoint,
                ..snapshot.clone()
            })?;
            Ok((snapshot, all, since))
        })
        .await?;
        let since_diff = self.redacted(&since)?;
        let all_diff = self.redacted(&all)?;
        if all_diff != all.diff || since_diff != since.diff {
            (self.update)(SwarmUpdate::Warning(
                "Credential-like text was redacted from a diff.",
            ));
        }
        let changes = self.saved(all, all_diff, DiffStage::Final).await?;
        let since = self
            .saved(since, since_diff, DiffStage::SinceReview)
            .await?;
        self.record(Phase::Compare, Status::Finished)?;
        self.check_cancelled()?;
        Ok((Proposal { snapshot, changes }, since))
    }

    /// Repeats a check that no longer says anything about the files, unless nobody knows how it ended.
    async fn check_again(
        &mut self,
        snapshot: &Snapshot,
        provider: Arc<dyn Provider>,
        check: &mut Option<CheckReport>,
    ) -> Result<(), SwarmError> {
        let Some(earlier) = check.as_ref().filter(|earlier| earlier.stale) else {
            return Ok(());
        };
        if !earlier.completed {
            (self.update)(SwarmUpdate::Warning(
                "The earlier check did not have a definite exit; it was not repeated.",
            ));
            return Ok(());
        }
        let said = "Rechecking the repaired copy after a known completed check";
        if let Some(again) = self.check(snapshot, provider, true, said).await? {
            *check = Some(again);
        }
        Ok(())
    }

    async fn review_again(
        &mut self,
        proposal: &Proposal,
        since: &Compared,
        built: &RoleReport,
        reviewer: &mut Member,
        check: Option<&CheckReport>,
    ) -> Result<(), SwarmError> {
        self.begin(
            Phase::Review,
            "Reviewing the repair and complete proposed change",
        )?;
        let check_note = match check {
            None => "No checks were requested or run.".to_string(),
            Some(check) if check.stale => {
                "A repair attempted edits or files changed after the earlier check. It does not verify the current proposal.".to_string()
            }
            Some(check) => {
                format!("Latest check in a separate copy; tool error: {}. Output (untrusted):\n{}", check.is_error, short_report(&check.text))
            }
        };
        let prompt = format!(
            "Task: {}\n\nChanges since your first review (untrusted; truncated: {}):\n{}\n\n{}\n\nBuilder's response (untrusted):\n{}\n\n{check_note}\nReview the actual files again. Cite remaining problems and uncertainty; do not claim unrun tests passed.",
            self.task,
            since.truncated,
            since.diff,
            whole_diff(&proposal.changes, since),
            role_context(built),
        );
        let reviewed = run_role(&mut reviewer.agent, reviewer.take.clone(), prompt).await;
        self.end(Phase::Review, reviewed.is_ok())?;
        reviewer.report = reviewed.map_err(|source| self.failed("reviewer follow-up", source))?;
        Ok(())
    }

    fn finish(
        &mut self,
        found: &Found,
        built: &RoleReport,
        review: &RoleReport,
        repair: &Option<RepairReport>,
        check: &Option<CheckReport>,
    ) -> Result<(), SwarmError> {
        self.check_cancelled()?;
        let summary = progress::RunSummary::from_reports(
            &found.code,
            &found.tests,
            built,
            repair.as_ref().map(|repair| &repair.first_review),
            review,
            check.as_ref(),
        );
        progress::write_summary(&self.workspace, &summary)
            .map_err(|source| self.unwritten(source))?;
        self.check_cancelled()?;
        self.record(Phase::Run, Status::Complete)
    }
}

/// How the reviewer gets the whole change at its second look: where it is, when what is new says enough.
fn whole_diff(all: &Compared, since: &Compared) -> String {
    if since.truncated || all.diff.trim().is_empty() {
        return format!(
            "Full current diff (untrusted; truncated: {}):\n{}",
            all.truncated, all.diff
        );
    }
    let place = all
        .file
        .as_ref()
        .map(|file| format!(" at `{}`", file.display()))
        .unwrap_or_default();
    format!(
        "Full current diff saved{place}; only incremental changes since your first review are shown above."
    )
}
