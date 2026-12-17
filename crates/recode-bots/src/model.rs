//! Bot domain types. Stored as columns or JSON in `bots.db`.

use crate::cloud_model::CloudConfig;
use crate::error::{BotsError, Result};
use serde::{Deserialize, Serialize};

/// A new random id with a readable prefix, for example `bot_3f9a…`.
pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 10];
    if getrandom::fill(&mut bytes).is_err() {
        // A clock-derived id is still unique enough for a local single-user database.
        let nanos = crate::db::now_ms().to_be_bytes();
        bytes[..8].copy_from_slice(&nanos);
    }
    format!("{prefix}_{}", hex::encode(bytes))
}

/// Which model a bot's lead agent and workers use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BotModel {
    /// A `recode --provider` value, such as `anthropic` or `claude-agent`.
    pub provider: Option<String>,
    /// A model id the provider accepts (used for lead planning and as worker fallback).
    pub model: Option<String>,
    /// Optional separate provider for workers; defaults to `provider`.
    pub worker_provider: Option<String>,
    /// Optional cheaper/faster model for workers; defaults to `model`.
    pub worker_model: Option<String>,
    /// Development fixture: a `recode-mock@v1` script for the lead agent. Shown as a fixture.
    pub lead_mock: Option<String>,
    /// Development fixture: a `recode-mock@v1` script for workers. Shown as a fixture.
    pub worker_mock: Option<String>,
}

impl BotModel {
    /// True when a scripted fixture replaces a real model.
    pub fn is_fixture(&self) -> bool {
        self.lead_mock.is_some() || self.worker_mock.is_some()
    }
}

/// What a policy says about one kind of action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// Do it without asking.
    Allow,
    /// Do it only after an approval bound to the exact action.
    Ask,
    /// Never do it.
    Deny,
}

/// Standing permissions for one bot. Enforced by the controller, never by the lead agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BotPolicy {
    /// Read the project, edit inside worker sandboxes, run checks. The preparation workflow.
    pub prepare: Rule,
    /// Push the task branch and open a pull request.
    pub publish_pr: Rule,
    /// Merge a pull request. Not implemented: always refused.
    pub merge: Rule,
    /// Start work from a repository event without a message from you.
    pub act_on_events: Rule,
}

impl Default for BotPolicy {
    fn default() -> Self {
        Self {
            prepare: Rule::Allow,
            publish_pr: Rule::Ask,
            merge: Rule::Deny,
            act_on_events: Rule::Allow,
        }
    }
}

/// Limits for one bot and its workers. Conservative defaults for a laptop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BotLimits {
    /// Workers running at the same time for this bot.
    pub max_concurrent_workers: u32,
    /// Model requests one worker attempt may make.
    pub max_requests_per_task: u32,
    /// Model requests one lead-agent wake may make.
    pub max_requests_per_lead_run: u32,
    /// Model requests per UTC day across the lead agent and every worker.
    pub max_requests_per_day: u32,
    /// Wall-clock time for one worker attempt.
    pub max_task_runtime_ms: i64,
    /// Wall-clock time for one verification command.
    pub max_verify_runtime_ms: i64,
    /// Attempts for one task before it fails (environment failures only; a worker that ran is
    /// never restarted silently).
    pub max_attempts: u32,
    /// Tasks the lead agent may queue that are not finished yet.
    pub max_open_tasks: u32,
    /// Optional user-declared estimate of the cost of one model request, in micro-USD. This is an
    /// estimate, not a provider charge.
    pub estimated_micro_usd_per_request: Option<u64>,
}

impl Default for BotLimits {
    fn default() -> Self {
        Self {
            max_concurrent_workers: 2,
            max_requests_per_task: 30,
            max_requests_per_lead_run: 12,
            max_requests_per_day: 300,
            max_task_runtime_ms: 20 * 60 * 1000,
            max_verify_runtime_ms: 10 * 60 * 1000,
            max_attempts: 2,
            max_open_tasks: 8,
            estimated_micro_usd_per_request: None,
        }
    }
}

impl BotLimits {
    /// Reject limits that would disable safety checks.
    pub fn validate(&self) -> Result<()> {
        if !(1..=8).contains(&self.max_concurrent_workers) {
            return Err(BotsError::invalid("max_concurrent_workers must be 1 to 8"));
        }
        if self.max_requests_per_task == 0 || self.max_requests_per_lead_run == 0 {
            return Err(BotsError::invalid("request limits must be above zero"));
        }
        if self.max_requests_per_day < self.max_requests_per_task {
            return Err(BotsError::invalid(
                "max_requests_per_day must cover at least one task",
            ));
        }
        if self.max_task_runtime_ms < 10_000 || self.max_verify_runtime_ms < 1_000 {
            return Err(BotsError::invalid("runtime limits are too small"));
        }
        if !(1..=5).contains(&self.max_attempts) {
            return Err(BotsError::invalid("max_attempts must be 1 to 5"));
        }
        if !(1..=50).contains(&self.max_open_tasks) {
            return Err(BotsError::invalid("max_open_tasks must be 1 to 50"));
        }
        Ok(())
    }
}

/// Lifecycle of a bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotState {
    /// Wakes, plans and dispatches.
    Active,
    /// Keeps its conversation and running workers, but dispatches nothing new and does not wake.
    Paused,
    /// Read-only history. Nothing runs.
    Archived,
}

impl BotState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Archived => "archived",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "archived" => Ok(Self::Archived),
            other => Err(BotsError::invalid(format!("unknown bot state `{other}`"))),
        }
    }
}

/// A bot as stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bot {
    pub id: String,
    pub name: String,
    pub description: String,
    pub owner: String,
    pub responsibility: String,
    pub project_path: String,
    pub repos: Vec<String>,
    pub instructions: String,
    pub success_criteria: String,
    pub verify_command: String,
    pub base_branch: String,
    pub model: BotModel,
    pub policy: BotPolicy,
    pub limits: BotLimits,
    #[serde(default)]
    pub cloud: CloudConfig,
    pub state: BotState,
    pub lead_cursor: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// What you supply to create a bot.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct NewBot {
    pub name: String,
    pub description: String,
    pub owner: String,
    pub responsibility: String,
    pub project_path: String,
    pub repos: Vec<String>,
    pub instructions: String,
    pub success_criteria: String,
    pub verify_command: String,
    pub base_branch: Option<String>,
    pub model: BotModel,
    pub policy: Option<BotPolicy>,
    pub limits: Option<BotLimits>,
    pub cloud: Option<CloudConfig>,
}

/// State of one task. Names follow the controller's steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Provisioning,
    Running,
    Verifying,
    /// The lead agent is reading the worker's evidence.
    Reviewing,
    /// Waiting on an answer in Needs you.
    AwaitingApproval,
    /// Approved; the controller is publishing.
    Publishing,
    Succeeded,
    Failed,
    Cancelled,
    /// Cannot continue without a decision (conflict, limit, missing access).
    Blocked,
}

impl TaskState {
    pub const ALL: [Self; 11] = [
        Self::Queued,
        Self::Provisioning,
        Self::Running,
        Self::Verifying,
        Self::Reviewing,
        Self::AwaitingApproval,
        Self::Publishing,
        Self::Succeeded,
        Self::Failed,
        Self::Cancelled,
        Self::Blocked,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Provisioning => "provisioning",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Reviewing => "reviewing",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Publishing => "publishing",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Blocked => "blocked",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| BotsError::invalid(format!("unknown task state `{s}`")))
    }

    /// No further transitions happen from a terminal state.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    /// The controller is spending resources on the task.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Provisioning | Self::Running | Self::Verifying | Self::Publishing
        )
    }

    /// Transitions the controller allows. Everything else is a bug and is refused.
    pub fn can_move_to(self, next: Self) -> bool {
        use TaskState::*;
        if self == next {
            return false;
        }
        match self {
            Queued => matches!(next, Provisioning | Cancelled | Blocked | Failed),
            // Integration tasks go from provisioning straight to verification, or to review when
            // the bot has no verification command.
            Provisioning => {
                matches!(
                    next,
                    Running | Verifying | Reviewing | Queued | Failed | Cancelled | Blocked
                )
            }
            // A worker that changed nothing goes straight to review.
            Running => matches!(next, Verifying | Reviewing | Failed | Cancelled),
            Verifying => matches!(next, Reviewing | Failed | Cancelled),
            // Publishing straight from review is for a bot allowed to publish, and only when
            // its checks passed.
            Reviewing => matches!(
                next,
                AwaitingApproval | Publishing | Succeeded | Failed | Cancelled | Queued
            ),
            AwaitingApproval => {
                matches!(next, Publishing | Succeeded | Failed | Cancelled | Queued)
            }
            Publishing => matches!(next, Succeeded | Failed | Blocked | AwaitingApproval),
            Blocked => matches!(
                next,
                Queued | Failed | Cancelled | AwaitingApproval | Publishing
            ),
            Succeeded | Failed | Cancelled => false,
        }
    }
}

/// Separate facts about a task's result. Each is recorded only when observed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Outcomes {
    /// The worker produced a non-empty patch on the task branch.
    pub patch_prepared: bool,
    /// `Some(true)` when the bot's verification command passed, `Some(false)` when it failed,
    /// `None` when there is no command or it did not run.
    pub checks_passed: Option<bool>,
    /// The lead agent accepted the evidence.
    pub reviewed: bool,
    /// You approved the exact patch in Needs you.
    pub approved: bool,
    /// The pull request URL, when one was opened and confirmed.
    pub pr_url: Option<String>,
    /// GitHub reported the pull request as merged.
    pub merged: bool,
    /// Authenticated preview URL (from an `orbd` Portal or staged production build).
    pub preview_url: Option<String>,
    /// Release record id in `bot_releases` when delivered through the release controller.
    pub release_id: Option<String>,
    /// Immutable staged deployment URL built before production promotion.
    pub staged_url: Option<String>,
    /// Verified live production URL after promotion and health checks.
    pub production_url: Option<String>,
    /// Integrated Git commit SHA promoted to production.
    pub deployed_commit: Option<String>,
    /// Real provider-metered spend recorded by an `orbd` worker, in micro-USD.
    pub cost_micro_usd: Option<u64>,
    /// Verified findings for read-only `investigate` tasks.
    pub investigation_report: Option<String>,
}

/// One task as stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub bot_id: String,
    pub key: Option<String>,
    pub kind: String,
    /// `change` (default: worker edits code) or `investigate` (read-only analysis + verified report).
    #[serde(default = "default_task_mode")]
    pub mode: String,
    pub origin: String,
    pub title: String,
    pub objective: String,
    pub acceptance: Vec<String>,
    pub context: String,
    pub evidence: Vec<serde_json::Value>,
    pub write_scope: Vec<String>,
    pub depends_on: Vec<String>,
    /// Integration tasks: the task ids whose branches are combined.
    pub inputs: Vec<String>,
    pub state: TaskState,
    pub outcomes: Outcomes,
    pub base_commit: Option<String>,
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub patch_sha256: Option<String>,
    pub changed_files: Vec<String>,
    pub attempt: u32,
    pub max_attempts: u32,
    pub max_requests: u32,
    pub max_runtime_ms: i64,
    pub next_attempt_at_ms: Option<i64>,
    pub failure: Option<String>,
    pub correlation: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

fn default_task_mode() -> String {
    "change".to_owned()
}

/// How a follow-up task names the task whose pull request it updates, in `correlation`.
pub const FOLLOWS_PREFIX: &str = "follows:";

impl Task {
    /// The task whose open pull request this one updates, if it is a follow-up.
    pub fn follows(&self) -> Option<&str> {
        self.correlation
            .as_deref()
            .and_then(|c| c.strip_prefix(FOLLOWS_PREFIX))
    }
}

/// A task as the lead agent or a trigger asks for it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TaskSpec {
    pub key: Option<String>,
    /// Optional task mode: `change` (default) or `investigate` (read-only).
    pub mode: Option<String>,
    pub title: String,
    pub objective: String,
    pub acceptance: Vec<String>,
    pub context: String,
    pub evidence: Vec<serde_json::Value>,
    pub write_scope: Vec<String>,
    pub depends_on: Vec<String>,
    pub max_requests: Option<u32>,
    /// The id or key of a task whose pull request is still open. The new task continues on that
    /// branch, and publishing pushes to the same pull request instead of opening another.
    pub follows: Option<String>,
}

/// One process or cloud worker the controller started: lead wake, worker attempt, or verification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub bot_id: String,
    pub task_id: Option<String>,
    pub kind: String,
    pub attempt: u32,
    pub dir: String,
    pub pid: Option<i64>,
    pub state: String,
    pub exit_code: Option<i64>,
    pub epoch: i64,
    pub cursor: i64,
    pub reserved_requests: i64,
    pub used_requests: Option<i64>,
    pub usage: serde_json::Value,
    pub deadline_at_ms: i64,
    pub started_at_ms: i64,
    pub heartbeat_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub note: Option<String>,
    /// Execution backend (`local` or `orbd`).
    #[serde(default = "default_backend")]
    pub backend: String,
    /// Remote run id on the backend (for example `orbd` run id).
    pub external_id: Option<String>,
    /// Deterministic idempotency key used to reattach after a crash without double-starting.
    pub submission_key: Option<String>,
    /// Real metered spend for this run, in micro-USD (when reported by `orbd`).
    pub cost_micro_usd: Option<i64>,
    /// Authenticated preview URL attached to this run (for example an `orbd` Portal URL).
    pub preview_url: Option<String>,
}

fn default_backend() -> String {
    "local".to_owned()
}

/// One conversation or activity event. `seq` is the durable cursor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: i64,
    pub bot_id: String,
    pub task_id: Option<String>,
    pub kind: String,
    pub actor: String,
    pub text: String,
    pub data: serde_json::Value,
    pub created_at_ms: i64,
}

/// Event kinds that wake the lead agent.
pub const WAKE_KINDS: &[&str] = &[
    "user_message",
    "worker_result",
    "inbox_answer",
    "schedule_fired",
    "repo_event",
    "task_failed",
    "conflict",
    "publish_result",
    "release_failed",
    "release_rolled_back",
];

/// A Needs-you item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: String,
    pub bot_id: String,
    pub task_id: Option<String>,
    /// `review_patch`, `decision`, `approval`, `access`, `budget` or `blocker`.
    pub kind: String,
    /// `open`, `snoozed`, `approved`, `rejected`, `changes_requested`, `answered`, `stale`,
    /// `withdrawn`.
    pub state: String,
    pub title: String,
    pub why: String,
    pub recommendation: String,
    pub alternatives: Vec<String>,
    pub target: serde_json::Value,
    pub action: serde_json::Value,
    pub action_hash: Option<String>,
    pub evidence: serde_json::Value,
    pub after_text: String,
    pub response_text: Option<String>,
    pub snooze_until_ms: Option<i64>,
    pub created_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
}

/// A structured memory entry with its evidence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    pub bot_id: String,
    pub scope: String,
    /// `fact`, `preference`, `constraint`, `decision`, `procedure` or `question`.
    pub kind: String,
    /// `user_instruction`, `verified_observation` or `hypothesis`.
    pub status: String,
    pub text: String,
    /// Each source is `{"event": seq}`, `{"task": id}` or `{"artifact": id}`.
    pub sources: Vec<serde_json::Value>,
    pub superseded_by: Option<String>,
    pub disputed: bool,
    pub deleted_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub const MEMORY_KINDS: &[&str] = &[
    "fact",
    "preference",
    "constraint",
    "decision",
    "procedure",
    "question",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_states_do_not_move() {
        for state in [
            TaskState::Succeeded,
            TaskState::Failed,
            TaskState::Cancelled,
        ] {
            for next in TaskState::ALL {
                assert!(!state.can_move_to(next), "{state:?} -> {next:?}");
            }
        }
    }

    #[test]
    fn a_reviewed_task_can_publish_without_waiting() {
        assert!(TaskState::Reviewing.can_move_to(TaskState::Publishing));
    }

    #[test]
    fn running_cannot_skip_verification() {
        assert!(!TaskState::Running.can_move_to(TaskState::Succeeded));
        assert!(!TaskState::Running.can_move_to(TaskState::Publishing));
        assert!(TaskState::Running.can_move_to(TaskState::Verifying));
    }

    #[test]
    fn states_round_trip_through_strings() {
        for state in TaskState::ALL {
            assert_eq!(TaskState::parse(state.as_str()).unwrap(), state);
        }
    }

    #[test]
    fn default_limits_validate_and_default_policy_asks_before_publishing() {
        BotLimits::default().validate().unwrap();
        let policy = BotPolicy::default();
        assert_eq!(policy.publish_pr, Rule::Ask);
        assert_eq!(policy.merge, Rule::Deny);
    }

    #[test]
    fn ids_have_prefix_and_differ() {
        let a = new_id("bot");
        let b = new_id("bot");
        assert!(a.starts_with("bot_"));
        assert_ne!(a, b);
    }
}
