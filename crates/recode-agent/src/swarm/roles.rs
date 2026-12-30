//! The agents of a swarm: how each is made, and what is kept of its turn.

use super::{RoleReport, SwarmError, SwarmOptions, SwarmUpdate, check_cancelled};
use crate::{Agent, AgentError, AgentProfile, TurnObservation, Update};
use recode_core::{Answer, Provider, TakeId};
use serde_json::Value;
use std::sync::Arc;

pub(super) async fn make_role(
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
    agent.set_tools(&options.tools);
    agent.set_recording(options.is_recording);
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
            .attach_store_for_turn(store.clone(), None)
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
    let role_caps = agent.provider.caps(&agent.model);
    let role_model = role_caps.price_lookup_model(&agent.model).to_owned();
    let role_price = role_caps.price;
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

pub(super) fn merge_worker_statuses(previous: &RoleReport, current: &mut RoleReport) {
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

pub(super) fn short_report(text: &str) -> String {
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

pub(super) fn role_context(report: &RoleReport) -> String {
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
