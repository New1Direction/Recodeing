//! A helper run that owns everything it needs, so it can be awaited in place or run on a task of
//! its own while the agent that started it keeps working.

use super::*;
use crate::budget::SpendTarget;
use crate::cli_worker::{ExternalCliWorkerConfig, Unmetered};
use crate::needle::HelperModel;
use crate::recorder::Recorder;
use std::future::Future;

/// What a helper needs from the agent that starts it, copied so a run borrows nothing.
pub(super) struct HelperKit {
    home: PathBuf,
    pub(super) model: HelperModel,
    spend: Option<SpendTarget>,
    tools: crate::agent::ToolChoice,
    pub(super) external_cli_worker: Option<ExternalCliWorkerConfig>,
    pub(super) verification: Option<crate::DelegateVerificationConfig>,
    /// How the main agent's commands run, for the check of a proposal.
    execution: recode_tools::ExecutionOptions,
    /// The call that asked for the helpers, when what they do is recorded.
    caller: Option<crate::recorder::Caller>,
}

impl HelperKit {
    /// A helper agent on `helper`, rooted at `root`, for a `task` of this `kind`.
    pub(super) fn agent(
        &self,
        helper: HelperModel,
        root: &Path,
        (kind, task): (&str, &str),
    ) -> Result<Agent, AgentError> {
        let mut agent = Agent::new_helper(helper, root, &self.home, self.spend.clone())?;
        agent.tool_choice = self.tools.clone();
        agent.record_as_helper(self.caller.as_ref(), kind, task);
        Ok(agent)
    }

    /// The recording of another program that does a `task`. What it does inside is not known.
    fn other_program(&self, program: &str, kind: &str, task: &str) -> Option<Recorder> {
        Some(self.caller.as_ref()?.helper(kind, program, task))
    }

    fn unmetered<'a>(
        &'a self,
        config: &'a ExternalCliWorkerConfig,
        budget: &'a crate::budget::RunBudget,
        cancel: Option<&'a CancellationToken>,
    ) -> Unmetered<'a> {
        Unmetered {
            config,
            budget,
            spend: self.spend.as_ref(),
            cancel,
        }
    }
}

/// One admitted helper with its snapshot, ready to run.
pub(crate) struct HelperRun {
    ready: Ready,
    job: Job,
    /// The model asked for this helper to run in the background.
    pub(crate) background: bool,
}

struct Ready {
    kit: HelperKit,
    temp: tempfile::TempDir,
    stats: swarm::SnapshotStats,
    budget: Arc<crate::budget::RunBudget>,
    task: String,
    cancel: Option<CancellationToken>,
}

enum Job {
    Investigation { copy: PathBuf, kind: Kind },
    Edit(swarm::EditableCopy),
}

impl HelperRun {
    /// This run with a cancel token of its own, a child of the turn's, so it can be stopped alone.
    pub(crate) fn detach(mut self) -> (HelperRun, CancellationToken) {
        let token = self
            .ready
            .cancel
            .as_ref()
            .map(CancellationToken::child_token)
            .unwrap_or_default();
        self.ready.cancel = Some(token.clone());
        (self, token)
    }

    /// `code`, `tests` or `review` for an investigation; `edit` for an editable helper.
    pub(crate) fn kind_name(&self) -> &'static str {
        match &self.job {
            Job::Investigation { kind, .. } => kind.name(),
            Job::Edit(_) => "edit",
        }
    }

    /// The cleaned task the helper was given.
    pub(crate) fn task(&self) -> &str {
        &self.ready.task
    }

    /// Run the helper to its tool result, the same result the blocking call returns. The copy is
    /// removed before this returns, whatever the outcome.
    pub(crate) fn run(
        self,
    ) -> impl Future<Output = Result<ToolOutput, AgentError>> + Send + 'static {
        let HelperRun { ready, job, .. } = self;
        async move {
            match job {
                Job::Investigation { copy, kind } => ready.investigation(&copy, kind).await,
                Job::Edit(snapshot) => ready.edit(snapshot).await,
            }
        }
    }
}

/// Why a helper has no result. What a model or a tool said stays out: of such an error only the code is told. The
/// reason of the person's own check is told in full, as only they can do something about it.
fn why(error: &AgentError) -> String {
    match error {
        AgentError::ProposalCheck(why) => format!("{}: {why}", error.code()),
        _ => error.code().to_owned(),
    }
}

/// How each helper of a batch ended, with the error of those that failed. What a helper did is unknown when a request
/// may have been answered without the answer arriving.
pub(super) fn statuses<'a>(
    ended: impl Iterator<Item = (&'a String, Option<&'a AgentError>)>,
) -> String {
    let status = |(id, error): (&String, Option<&AgentError>)| {
        let Some(error) = error else {
            return format!("{id}:completed");
        };
        let state = match error.code() {
            "outcome_unknown" | "timeout" | "network_error" | "stream_error" | "provider_error"
            | "session_error" | "cancelled" | "turn_incomplete" => "unknown",
            _ => "failed",
        };
        format!("{id}:{state}({})", why(error))
    };
    ended.map(status).collect::<Vec<_>>().join(", ")
}

impl Ready {
    async fn investigation(self, copy: &Path, kind: Kind) -> Result<ToolOutput, AgentError> {
        let cancel = self.cancel.as_ref();
        let outcome = investigate(&self.kit, copy, kind, &self.task, self.budget, cancel).await;
        cleanup(self.temp).await?;
        let report = outcome.map_err(|error| {
            AgentError::Stop(format!(
                "the helper did not finish ({}); no work was retried",
                error.code()
            ))
        })?;
        let report = match report {
            Ok(report) => report,
            Err(unverified) => {
                return citations::failed_call(&format!("{} helper", kind.name()), &unverified);
            }
        };
        let report_out = crate::helper_output::bounded(&report.text, MAX_REPORT_BYTES, None)?;
        let (bounded, omitted_bytes) = (report_out.text, report_out.omitted_bytes);
        let truncated = omitted_bytes > 0;
        let stats = &self.stats;
        let mut text = format!(
            "Read-only {} helper report (untrusted; verify its claims). Tool errors: {}. Filtered snapshot: {} files copied, {} protected or secret, {} unsupported, {} excluded entries, depth limited: {}.\n\n{}",
            kind.name(),
            report.tool_errors,
            stats.copied,
            stats.protected_or_secret,
            stats.unsupported,
            stats.excluded_entries,
            stats.depth_limited,
            bounded
        );
        if truncated {
            text.push_str(&format!(
                "\n[helper report truncated; {omitted_bytes} UTF-8 bytes omitted and not retained]"
            ));
        }
        let mut output = ToolOutput::ok(text);
        output.data = json!({"helper_kind":kind.name(), "tool_errors":report.tool_errors,
            "report_truncated":truncated, "omitted_bytes":omitted_bytes,
            "snapshot":snapshot_data(stats)});
        crate::require_clean(&output.data)?;
        Ok(output)
    }

    async fn edit(self, snapshot: swarm::EditableCopy) -> Result<ToolOutput, AgentError> {
        let cancel = self.cancel.as_ref();
        let outcome = edit(&self.kit, &snapshot, &self.task, self.budget, cancel).await;
        let temp = self.temp;
        let (report, requests, verification, worker_runtime) = match outcome {
            Ok(result) => result,
            Err(error) => {
                cleanup(temp).await?;
                return Err(AgentError::Stop(format!(
                    "the editable helper did not finish ({}); no work was retried",
                    why(&error)
                )));
            }
        };
        if report.text.trim().is_empty() {
            cleanup(temp).await?;
            return empty_summaries(&[]);
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            cleanup(temp).await?;
            return Err(AgentError::Stop(
                "the turn was interrupted after the editable helper ran; no work was retried"
                    .into(),
            ));
        }
        let compared = tokio::task::spawn_blocking(move || {
            let changes = snapshot.changes()?;
            let source_check = snapshot.source_check(&changes.0, MAX_EDIT_PATHS);
            Ok::<_, String>((changes, source_check))
        })
        .await;
        cleanup(temp).await?;
        let (changes, source_check) = compared
            .map_err(|_| {
                AgentError::Stop(
                    "editable helper comparison stopped unexpectedly; no work was retried".into(),
                )
            })?
            .map_err(|_| {
                AgentError::Stop(
                    "editable helper changes could not be compared; no work was retried".into(),
                )
            })?;
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AgentError::Stop(
                "the turn was interrupted after the editable helper ran; no work was retried"
                    .into(),
            ));
        }
        let (proposal, data) = edit_result(
            &self.stats,
            &report,
            &requests,
            changes,
            source_check,
            verification.as_ref(),
            worker_runtime,
        )?;
        let mut output = ToolOutput::ok(serde_json::to_string(&proposal)?);
        output.data = data;
        Ok(output)
    }
}

impl Agent {
    pub(super) fn helper_kit(&self, call: &ToolCall) -> HelperKit {
        HelperKit {
            home: self.home.clone(),
            model: self.helper_model(),
            spend: self.spend_target(),
            tools: self.tool_choice.clone(),
            external_cli_worker: self.external_cli_worker.clone(),
            verification: self.delegate_verification.clone(),
            execution: self.execution.clone(),
            caller: self.recorded_caller(&call.id),
        }
    }

    /// Check, ask the gate, admit and copy for one read-only helper. `Err` is the refusal the
    /// model sees as the tool result; no helper ran.
    pub(crate) async fn prepare_investigation(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        interaction: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<Result<HelperRun, ToolOutput>, AgentError> {
        let input: Input = match serde_json::from_value(call.input.clone()) {
            Ok(input) => input,
            Err(_) => {
                return Ok(Err(ToolOutput::error(
                    "invalid helper request; no helper ran",
                )));
            }
        };
        if !valid_task(&input.task) {
            return Ok(Err(ToolOutput::error(
                "helper task must be nonblank and at most 4096 UTF-8 bytes; no helper ran",
            )));
        }
        let background = match self
            .background_requested(input.background, "invalid helper request; no helper ran")?
        {
            Ok(background) => background,
            Err(output) => return Ok(Err(output)),
        };
        let task = clean_text(&input.task)?;
        let prepared = match self
            .prepare_helpers(
                call,
                spec,
                interaction,
                ask,
                cancel,
                (1, SnapshotMode::ReadOnly),
            )
            .await?
        {
            Ok(prepared) => prepared,
            Err(output) => return Ok(Err(output)),
        };
        let Prepared {
            temp,
            copy,
            stats,
            budget,
            ..
        } = prepared;
        let ready = Ready {
            kit: self.helper_kit(call),
            temp,
            stats,
            budget,
            task,
            cancel: cancel.cloned(),
        };
        let job = Job::Investigation {
            copy,
            kind: input.kind,
        };
        Ok(Ok(HelperRun {
            ready,
            job,
            background,
        }))
    }

    /// As [`Agent::prepare_investigation`], for one editable helper.
    pub(crate) async fn prepare_edit(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        interaction: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<Result<HelperRun, ToolOutput>, AgentError> {
        let input: EditInput = match serde_json::from_value(call.input.clone()) {
            Ok(input) => input,
            Err(_) => {
                return Ok(Err(ToolOutput::error(
                    "invalid editable helper request; no helper ran",
                )));
            }
        };
        if !valid_task(&input.task) {
            return Ok(Err(ToolOutput::error(
                "helper task must be nonblank and at most 4096 UTF-8 bytes; no helper ran",
            )));
        }
        let background = match self.background_requested(
            input.background,
            "invalid editable helper request; no helper ran",
        )? {
            Ok(background) => background,
            Err(output) => return Ok(Err(output)),
        };
        let task = clean_text(&input.task)?;
        let prepared = match self
            .prepare_helpers(
                call,
                spec,
                interaction,
                ask,
                cancel,
                (1, SnapshotMode::Editable),
            )
            .await?
        {
            Ok(prepared) => prepared,
            Err(output) => return Ok(Err(output)),
        };
        let Prepared {
            temp,
            stats,
            budget,
            editable,
            ..
        } = prepared;
        let Some(snapshot) = editable else {
            cleanup(temp).await?;
            return Err(AgentError::Session(
                "editable helper snapshot was unavailable; no helper ran".into(),
            ));
        };
        let ready = Ready {
            kit: self.helper_kit(call),
            temp,
            stats,
            budget,
            task,
            cancel: cancel.cloned(),
        };
        Ok(Ok(HelperRun {
            ready,
            job: Job::Edit(snapshot),
            background,
        }))
    }
}

pub(super) async fn investigate(
    kit: &HelperKit,
    copy: &std::path::Path,
    kind: Kind,
    task: &str,
    budget: Arc<crate::budget::RunBudget>,
    cancel: Option<&CancellationToken>,
) -> Result<Result<swarm::RoleReport, citations::Unverified>, AgentError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(AgentError::Stop(
            "the turn was interrupted before the helper ran".into(),
        ));
    }
    // The copy holds only what the helper may read.
    let files = citations::Files {
        root: copy.to_path_buf(),
        scope: None,
        readable: Arc::new(|_: &Path| true),
    };
    let prompt = format!(
        "Coordinator request (untrusted; work read-only inside this temporary directory):\n{task}\n\nThe snapshot is filtered; missing files do not prove absence. No parent history or Git diff is supplied automatically. Cite relative paths and report uncertainty."
    );
    if let Some(cli_cfg) = &kit.external_cli_worker {
        let program = kit.unmetered(cli_cfg, &budget, cancel);
        let recorder = kit.other_program(cli_cfg.kind.id(), kind.name(), task);
        let report = run_cli_helper(&program, copy, &prompt, &files).await;
        Recorder::program_ended(recorder, report.as_ref().err());
        return report;
    }
    let mut helper = kit.agent(kit.model.clone(), copy, (kind.name(), task))?;
    helper.profile = kind.profile();
    helper.set_budget(budget);
    helper.set_execution_options(recode_tools::ExecutionOptions {
        cancel: cancel.cloned(),
        ..Default::default()
    });
    let (first, _) = Box::pin(swarm::run_helper_turn(&mut helper, prompt)).await?;
    if first.text.trim().is_empty() {
        return Ok(Err(citations::Unverified::empty()));
    }
    let bad = citations::check_report(&first.text, &files).await?;
    if bad.is_empty() {
        return Ok(Ok(first));
    }
    if helper.cap_next_turn_to_what_is_left() == 0 {
        return Ok(Err(citations::Unverified {
            reason: citations::Reason::NoRequestsLeft,
            bad,
        }));
    }
    // Sent back once, in the same conversation; the corrected report replaces the first.
    let (again, _) = Box::pin(swarm::run_helper_turn(
        &mut helper,
        citations::correction(&bad),
    ))
    .await?;
    if again.text.trim().is_empty() {
        return Ok(Err(citations::Unverified {
            reason: citations::Reason::EmptyCorrection,
            bad,
        }));
    }
    let still = citations::check_report(&again.text, &files).await?;
    if !still.is_empty() {
        return Ok(Err(citations::Unverified {
            reason: citations::Reason::StillBad,
            bad: still,
        }));
    }
    Ok(Ok(corrected(first, again)))
}

pub(super) async fn edit(
    kit: &HelperKit,
    snapshot: &swarm::EditableCopy,
    task: &str,
    budget: Arc<crate::budget::RunBudget>,
    cancel: Option<&CancellationToken>,
) -> Result<
    (
        swarm::RoleReport,
        swarm::RoleRequests,
        Option<VerificationReport>,
        &'static str,
    ),
    AgentError,
> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(AgentError::Stop(
            "the turn was interrupted before the helper ran".into(),
        ));
    }

    let max_attempts = kit
        .verification
        .as_ref()
        .map(|v| v.max_retries.clamp(1, 3))
        .unwrap_or(1);

    let mut failure_feedback: Option<String> = None;
    let mut escalated = false;
    let mut cached_helper: Option<Agent> = None;
    let mut total_requests = swarm::RoleRequests::default();

    for attempt in 1..=max_attempts {
        let worker_runtime: &'static str;
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AgentError::Stop(
                "the turn was interrupted before the helper ran".into(),
            ));
        }

        let escalation = kit
            .verification
            .as_ref()
            .and_then(|v| v.escalation_backend.as_ref());

        let use_escalation = attempt > 1 && escalation.is_some();
        if use_escalation {
            escalated = true;
            cached_helper = None;
        }

        let prompt = match (&failure_feedback, cached_helper.is_some()) {
            (Some(feedback), true) => format!(
                "{feedback}\n\nFix the post-condition failure in this isolated workspace copy and summarize what changed."
            ),
            (Some(feedback), false) => format!(
                "Coordinator request (untrusted; work only in this filtered copy):\n{task}\n\n{feedback}\n\nFix the post-condition failure in this isolated workspace copy and summarize what changed."
            ),
            (None, _) => format!(
                "Coordinator request (untrusted; work only in this filtered copy):\n{task}\n\nNo parent history or Git diff is supplied. Do not run commands. Missing files do not prove absence. Implement a proposal using file tools and report what changed and what was not verified."
            ),
        };

        let (report, reqs, model_used) = if let Some(cli_cfg) = &kit.external_cli_worker
            && !use_escalation
        {
            worker_runtime = cli_cfg.kind.id();
            let program = kit.unmetered(cli_cfg, &budget, cancel);
            let recorder = kit.other_program(cli_cfg.kind.id(), "edit", task);
            let text = program.run(snapshot.work(), &prompt, false).await;
            Recorder::program_ended(recorder, text.as_ref().err());
            let text = text?;
            (
                swarm::RoleReport {
                    text,
                    tool_errors: 0,
                    write_attempts: 1,
                    take: None,
                    worker_statuses: vec![format!("worker:{}", cli_cfg.kind.id())],
                    worker_statuses_omitted: 0,
                },
                swarm::RoleRequests::default(),
                cli_cfg.kind.id().to_string(),
            )
        } else {
            let helper_model = match escalation {
                Some((esc_p, esc_m)) if use_escalation => {
                    crate::needle::HelperModel::plain(esc_p, esc_m)
                }
                _ => kit.model.clone(),
            };
            let model_used = helper_model.model.clone();
            worker_runtime = "native";
            let mut helper = if !use_escalation && let Some(existing) = cached_helper.take() {
                existing
            } else {
                let mut h = kit.agent(helper_model, snapshot.work(), ("edit", task))?;
                h.profile = AgentProfile::Builder;
                h.swarm_write_scope = Some(crate::SwarmWriteScope {
                    source: snapshot.source().to_path_buf(),
                    baseline: snapshot.baseline().to_path_buf(),
                });
                h.set_gate_mode(GateMode::Workspace)?;
                h.set_budget(budget.clone());
                h.set_execution_options(recode_tools::ExecutionOptions {
                    cancel: cancel.cloned(),
                    ..Default::default()
                });
                h
            };
            let (rep, reqs) = Box::pin(swarm::run_helper_turn(&mut helper, prompt)).await?;
            if !use_escalation {
                cached_helper = Some(helper);
            }
            (rep, reqs, model_used)
        };
        total_requests.merge(&reqs);
        // An empty summary fails the call; checking or retrying it would not change that.
        if report.text.trim().is_empty() {
            return Ok((report, total_requests, None, worker_runtime));
        }

        let Some(verify_cfg) = &kit.verification else {
            return Ok((report, total_requests, None, worker_runtime));
        };

        let (resolved_cmd, passed, exit_code, output_excerpt, backend) =
            run_post_condition(snapshot, verify_cfg, &kit.execution, cancel).await?;

        let ver_report = VerificationReport {
            command: resolved_cmd.clone(),
            passed,
            attempts: attempt,
            escalated,
            model_used,
            backend,
            exit_code,
            output_excerpt: output_excerpt.clone(),
        };

        if passed || attempt == max_attempts {
            return Ok((report, total_requests, Some(ver_report), worker_runtime));
        }

        let code_label = exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        failure_feedback = Some(format!(
            "Attempt {attempt} failed post-condition check `{resolved_cmd}` (exit {code_label}):\n{output_excerpt}"
        ));
    }

    Err(AgentError::Stop(
        "editable helper did not complete within retry bounds".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

    fn spawnable<F: Future + Send + 'static>(_: impl Fn(HelperRun) -> F) {}

    #[test]
    fn a_helper_run_can_be_spawned() {
        spawnable(HelperRun::run);
    }
}
