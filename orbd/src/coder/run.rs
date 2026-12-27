//! What a run is asked for, its record, and reading it back.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct RunSpec {
    pub orb: String,
    pub goal: String,
    pub model: String,
    pub verify_command: String,
    pub protect: Vec<String>,
    pub require: Vec<String>,
    pub permissions: String,
    pub push_remote: Option<String>,
    pub push_prefix: String,
    pub max_turns: i64,
    pub max_tool_calls: i64,
    pub max_tokens: i64,
    pub max_usd: f64,
    pub max_verifications: i64,
    pub deadline_secs: i64,
    pub tool_timeout_secs: i64,
    pub root_goal_id: Option<String>,
    /// "restricted" (no outbound network for the orb during the run) or "full".
    pub network: String,
    /// Host suffixes the orb may reach through the auditing egress proxy.
    pub allow_egress: Vec<String>,
    pub max_runner_jobs: i64,
    /// Runner check required before completion, e.g. {"operation":"swift_test","runner":"m4"}.
    pub verify_runner: Option<Value>,
    /// "orbd" (first-party loop) or "claude-code" (see `engine`).
    pub engine: String,
    /// A previous run/thread whose engine-neutral context starts this run.
    pub handoff_from: Option<String>,
    /// change | check | investigate | fix (see `KINDS`).
    pub kind: String,
    /// Registered project whose rules (tests, network, restrictions) apply.
    pub project: Option<String>,
    /// For a fix run: the completed investigation it must resolve.
    pub parent_run: Option<String>,
    /// Explicit proof contract (src/proof.rs), as JSON.
    pub proof_contract: Option<Value>,
}

/// change: make a change and prove it. investigate: read, run and report;
/// never edits. fix: a change that must prove an investigated failure is gone.
/// check: inspect without edits or shell tools; the host executes declared checks.
pub const KINDS: &[&str] = &["change", "check", "investigate", "fix"];

pub const ENGINES: &[&str] = &["orbd", "claude-code"];

#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub root_goal_id: String,
    pub orb: String,
    pub goal: String,
    pub model: String,
    pub state: String,
    pub state_reason: Option<String>,
    pub permissions: String,
    pub base_commit: String,
    pub verify_command: String,
    pub protect: Vec<String>,
    pub require: Vec<String>,
    pub push_remote: Option<String>,
    pub push_prefix: String,
    pub max_turns: i64,
    pub max_tool_calls: i64,
    pub max_tokens: i64,
    pub max_usd: f64,
    pub max_verifications: i64,
    pub deadline_at: i64,
    pub tool_timeout_secs: i64,
    pub turns: i64,
    pub tool_calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cost_usd: f64,
    pub lost_model_calls: i64,
    pub lost_cost_upper_usd: f64,
    pub network: String,
    pub network_restored: bool,
    pub max_runner_jobs: i64,
    pub runner_jobs: i64,
    pub verify_runner: Option<Value>,
    pub verifications: i64,
    pub pause_requested: bool,
    pub cancel_requested: bool,
    pub receipt_path: Option<String>,
    pub engine: String,
    pub engine_session: Option<String>,
    pub handoff_from: Option<String>,
    pub kind: String,
    pub project: Option<String>,
    pub parent_run: Option<String>,
    /// Snapshot of the project restrictions the run was created under.
    pub restrictions: Option<Value>,
}

pub const PERMISSIONS: &[&str] = &["read-only", "standard", "autonomous"];

pub fn load(conn: &Connection, id: &str) -> Result<Run> {
    conn.query_row("SELECT * FROM agent_runs WHERE id = ?1", [id], |r| {
        let arr = |s: String| serde_json::from_str::<Vec<String>>(&s).unwrap_or_default();
        Ok(Run {
            id: r.get("id")?,
            root_goal_id: r.get("root_goal_id")?,
            orb: r.get("orb")?,
            goal: r.get("goal")?,
            model: r.get("model")?,
            state: r.get("state")?,
            state_reason: r.get("state_reason")?,
            permissions: r.get("permissions")?,
            base_commit: r.get("base_commit")?,
            verify_command: r.get("verify_command")?,
            protect: arr(r.get("protect_paths")?),
            require: arr(r.get("require_paths")?),
            push_remote: r.get("push_remote")?,
            push_prefix: r.get("push_prefix")?,
            max_turns: r.get("max_turns")?,
            max_tool_calls: r.get("max_tool_calls")?,
            max_tokens: r.get("max_tokens")?,
            max_usd: r.get("max_usd")?,
            max_verifications: r.get("max_verifications")?,
            deadline_at: r.get("deadline_at")?,
            tool_timeout_secs: r.get("tool_timeout_secs")?,
            turns: r.get("turns")?,
            tool_calls: r.get("tool_calls")?,
            prompt_tokens: r.get("prompt_tokens")?,
            completion_tokens: r.get("completion_tokens")?,
            cost_usd: r.get("cost_usd")?,
            lost_model_calls: r.get("lost_model_calls")?,
            lost_cost_upper_usd: r.get("lost_cost_upper_usd")?,
            network: r.get("network")?,
            network_restored: r.get::<_, i64>("network_restored")? != 0,
            max_runner_jobs: r.get("max_runner_jobs")?,
            runner_jobs: r.get("runner_jobs")?,
            verify_runner: r
                .get::<_, Option<String>>("verify_runner")?
                .and_then(|s| serde_json::from_str(&s).ok()),
            verifications: r.get("verifications")?,
            pause_requested: r.get::<_, i64>("pause_requested")? != 0,
            cancel_requested: r.get::<_, i64>("cancel_requested")? != 0,
            receipt_path: r.get("receipt_path")?,
            engine: r.get("engine")?,
            engine_session: r.get("engine_session")?,
            handoff_from: r.get("handoff_from")?,
            kind: r.get("kind")?,
            project: r.get("project")?,
            parent_run: r.get("parent_run")?,
            restrictions: r
                .get::<_, Option<String>>("restrictions")?
                .and_then(|s| serde_json::from_str(&s).ok()),
        })
    })
    .optional()?
    .with_context(|| format!("no agent run {id}"))
}
