//! Cloud worker execution interface: submit, observe, cancel, and collect artifacts.
//!
//! Keeps local process execution intact while allowing a bot to delegate bounded workers to a
//! colocated `orbd` Linux Docker + nftables host with hard USD spend caps and Portal previews.

use crate::error::Result;
use crate::model::{Bot, Run, Task};
use std::path::PathBuf;

/// Deterministic submission key for a single task attempt, persisted BEFORE invoking the backend
/// so a crash between remote accept and local DB update reattaches instead of double-billing.
pub fn submission_key(bot_id: &str, task_id: &str, attempt: u32) -> String {
    format!("rbot:{bot_id}:{task_id}:a{attempt}")
}

/// Everything a cloud worker backend needs to start or reattach a bounded task attempt.
#[derive(Clone, Debug)]
pub struct WorkerRequest {
    pub submission_key: String,
    pub bot: Bot,
    pub task: Task,
    pub prompt: String,
    pub base_commit: String,
    pub branch: String,
    pub worktree: PathBuf,
    pub run_dir: PathBuf,
}

/// Returned once the backend has accepted (or idempotently reattached to) a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    pub external_id: String,
    pub reattached: bool,
    pub preview_url: Option<String>,
}

/// Live status observed by polling the backend without blocking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendStatus {
    Running {
        cost_micro_usd: Option<i64>,
        preview_url: Option<String>,
        note: Option<String>,
    },
    Finished {
        ok: bool,
        state: String,
        reason: Option<String>,
        turns: Option<i64>,
        prompt_tokens: Option<i64>,
        completion_tokens: Option<i64>,
        cost_micro_usd: Option<i64>,
        receipt_path: Option<String>,
    },
}

/// Artifacts and evidence retrieved after a backend worker finishes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendOutcome {
    pub ok: bool,
    pub summary: String,
    pub diff: Option<String>,
    pub checks_passed: Option<bool>,
    pub cost_micro_usd: Option<i64>,
    pub used_requests: Option<i64>,
    pub usage: serde_json::Value,
    pub preview_url: Option<String>,
    pub receipt_json: Option<String>,
    pub error: Option<String>,
}

/// Durable execution backend for cloud bot workers (such as `orbd`).
pub trait WorkerBackend: Send + Sync {
    /// Submit a bounded task attempt idempotently on `req.submission_key`.
    fn submit(&self, req: &WorkerRequest) -> Result<Submission>;

    /// Poll a live run for progress, spend, preview URL, or completion.
    fn poll(&self, run: &Run, bot: &Bot) -> Result<BackendStatus>;

    /// Request cancellation of a live run.
    fn cancel(&self, run: &Run, bot: &Bot) -> Result<()>;

    /// Retrieve final verified diff, summary, receipt, spend, and preview URL.
    fn collect(&self, run: &Run, bot: &Bot, task: &Task) -> Result<BackendOutcome>;
}
