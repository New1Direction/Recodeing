//! The execution controller: deterministic code that owns everything a model must not decide.
//!
//! The controller is a reconcile loop. Each [`Controller::tick_at`] reads the database and the
//! run folders and moves things one step: it collects finished runs, stops runs that were
//! cancelled or ran out of time, wakes lead agents, dispatches queued tasks within limits,
//! publishes approved work, and fires schedules and triggers (GitHub, Linear, Slack). Because every step
//! starts from durable state, a restarted controller simply continues.

mod apply;
mod collect;
mod dispatch;
mod publish;
pub(crate) mod release;
mod watch;

use crate::agent::Isolation;
use crate::backend::WorkerBackend;
use crate::deploy::{CurlHealthChecker, DeployAdapter, HealthChecker, StandardDeployAdapter};
use crate::error::{BotsError, Result};
use crate::github::GitHub;
use crate::linear::{Linear, LinearHttp};
use crate::model::{Bot, BotState, TaskState};
use crate::notify::{CurlNotifyTransport, NotifyTransport};
use crate::orbd_backend::OrbdBackend;
use crate::slack::{Slack, SlackHttp};
use crate::store::{bots, events, ops};
use recode_tape::checkout;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;

pub(crate) use apply::publish_action;
pub use publish::{PUBLISH_OP, marker};
pub(crate) use release::promote_action;

/// The start of a bot's marker, for recognising its own pull requests and issues.
pub fn marker_prefix(bot_id: &str) -> String {
    format!("<!-- recode-bot:{bot_id} ")
}

/// The id of the publish operation of a task.
pub fn publish_op_id(task_id: &str) -> String {
    ops::operation_id(task_id, PUBLISH_OP)
}

/// Lead runs that may fail on the same events before the bot gives up and asks you.
pub const LEAD_MAX_ATTEMPTS: u32 = 3;
/// First retry delay; doubles each time.
pub const BACKOFF_MS: i64 = 5_000;
/// Attempts to open one pull request.
pub const MAX_PUBLISH_ATTEMPTS: u32 = 4;
/// A run recorded as starting gets this long to show its process before it counts as lost.
const START_GRACE_MS: i64 = 10_000;
/// The same for a run on `orbd`. Another controller may still be starting it, with several `orbd`
/// commands of up to two minutes each.
const ORBD_START_GRACE_MS: i64 = 6 * 60 * 1000;
/// How often a published pull request is checked for a merge.
const MERGE_REFRESH_MS: i64 = 5 * 60 * 1000;

/// How the controller runs.
#[derive(Clone, Debug)]
pub struct Config {
    /// `<data>/bots`: the database's folder, and every bot's task folders.
    pub data_dir: PathBuf,
    /// The `recode` binary used for lead and worker runs and for the jail.
    pub agent_bin: PathBuf,
    pub isolation: Isolation,
    /// Lease owner name, unique per process.
    pub owner: String,
    /// Extra environment for every run.
    pub extra_env: Vec<(String, OsString)>,
    /// Workers across all bots.
    pub max_global_workers: u32,
    /// Time between asking a run to stop and forcing it.
    pub kill_grace_ms: i64,
    /// Wall-clock limit for one lead run.
    pub lead_runtime_ms: i64,
}

impl Config {
    pub fn new(data_dir: PathBuf, agent_bin: PathBuf, isolation: Isolation) -> Self {
        Self {
            data_dir,
            agent_bin,
            isolation,
            owner: format!(
                "controller-{}-{}",
                std::process::id(),
                crate::model::new_id("c")
            ),
            extra_env: Vec::new(),
            max_global_workers: 4,
            kill_grace_ms: 5_000,
            lead_runtime_ms: 10 * 60 * 1000,
        }
    }
}

/// What one tick did, for logs and tests.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct TickReport {
    /// False when another process holds the controller lease.
    pub leader: bool,
    pub epoch: i64,
    pub collected: u32,
    pub started: u32,
    pub stopped: u32,
    pub errors: Vec<String>,
}

/// The controller. Owns its own database connection.
pub struct Controller {
    pub(crate) conn: Connection,
    pub(crate) cfg: Config,
    pub(crate) github: Arc<dyn GitHub>,
    pub(crate) orbd: Arc<dyn WorkerBackend>,
    pub(crate) deployer: Arc<dyn DeployAdapter>,
    pub(crate) health: Arc<dyn HealthChecker>,
    pub(crate) notifier: Arc<dyn NotifyTransport>,
    pub(crate) linear: Arc<dyn Linear>,
    pub(crate) slack: Arc<dyn Slack>,
    pub(crate) children: HashMap<String, Child>,
    /// Process groups asked to stop: (pid, run token, when).
    pub(crate) stopping: Vec<(i64, String, i64)>,
    pub(crate) epoch: i64,
    last_error: HashMap<String, String>,
    last_merge_check: HashMap<String, i64>,
    /// Failed tasks whose worktree has work that is nowhere else. Looked at once, not at every tick.
    kept_worktrees: HashSet<String>,
    pub(crate) report: TickReport,
}

impl Controller {
    pub fn new(conn: Connection, cfg: Config, github: Arc<dyn GitHub>) -> Self {
        let orbd: Arc<dyn WorkerBackend> = Arc::new(OrbdBackend::from_agent_bin(&cfg.agent_bin));
        Self::with_cloud(
            conn,
            cfg,
            github,
            orbd,
            Arc::new(StandardDeployAdapter),
            Arc::new(CurlHealthChecker),
            Arc::new(CurlNotifyTransport),
        )
    }

    /// Construct a controller with explicit cloud execution, deploy, health, and notify adapters.
    pub fn with_cloud(
        conn: Connection,
        cfg: Config,
        github: Arc<dyn GitHub>,
        orbd: Arc<dyn WorkerBackend>,
        deployer: Arc<dyn DeployAdapter>,
        health: Arc<dyn HealthChecker>,
        notifier: Arc<dyn NotifyTransport>,
    ) -> Self {
        Self {
            conn,
            cfg,
            github,
            orbd,
            deployer,
            health,
            notifier,
            linear: Arc::new(LinearHttp),
            slack: Arc::new(SlackHttp),
            children: HashMap::new(),
            stopping: Vec::new(),
            epoch: 0,
            last_error: HashMap::new(),
            last_merge_check: HashMap::new(),
            kept_worktrees: HashSet::new(),
            report: TickReport::default(),
        }
    }

    /// Use these Linear and Slack clients instead of the HTTPS ones (tests pass fakes).
    pub fn with_connectors(mut self, linear: Arc<dyn Linear>, slack: Arc<dyn Slack>) -> Self {
        self.linear = linear;
        self.slack = slack;
        self
    }

    /// The controller's connection (tests and the server read through it).
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// One pass at the current time.
    pub fn tick(&mut self) -> Result<TickReport> {
        self.tick_at(crate::db::now_ms())
    }

    /// One pass. `now` is passed in so schedules and backoff can be tested.
    pub fn tick_at(&mut self, now: i64) -> Result<TickReport> {
        self.report = TickReport::default();
        match ops::acquire_lease(&mut self.conn, &self.cfg.owner, now) {
            Ok(epoch) => self.epoch = epoch,
            Err(BotsError::LeaseHeld { epoch }) => {
                return Ok(TickReport {
                    epoch,
                    ..TickReport::default()
                });
            }
            Err(e) => return Err(e),
        }
        self.report.leader = true;
        self.report.epoch = self.epoch;
        self.reap_children();
        self.escalate_stops(now);
        if let Err(e) = self.watch_runs(now) {
            self.report.errors.push(format!("watch: {e}"));
        }
        for bot in bots::list_live(&self.conn)? {
            let result = self.tick_bot(&bot, now);
            let replaced = matches!(result, Err(BotsError::LeaseHeld { .. }));
            self.note_bot_result(&bot.id, result);
            if replaced {
                // Another controller goes on from here.
                return Ok(std::mem::take(&mut self.report));
            }
        }
        if let Err(e) = crate::notify::flush_pending(&self.conn, self.notifier.as_ref(), now) {
            self.report.errors.push(format!("notify: {e}"));
        }
        Ok(std::mem::take(&mut self.report))
    }

    fn tick_bot(&mut self, bot: &Bot, now: i64) -> Result<()> {
        if bot.state == BotState::Active {
            crate::schedule::fire_due(&mut self.conn, bot, now)?;
            let connectors = crate::triggers::Connectors {
                github: self.github.as_ref(),
                linear: self.linear.as_ref(),
                slack: self.slack.as_ref(),
            };
            crate::triggers::poll_due(&mut self.conn, &connectors, bot, now)?;
            self.wake_lead(bot, now)?;
            self.dispatch(bot, now)?;
            self.advance_releases(bot, now)?;
            self.publish(bot, now)?;
        }
        self.refresh_merged(bot, now)?;
        self.sweep_worktrees(bot)?;
        Ok(())
    }

    /// Record a bot's failure once per distinct message, so the conversation is not flooded
    /// by the same problem on every pass.
    fn note_bot_result(&mut self, bot_id: &str, result: Result<()>) {
        match result {
            Ok(()) => {
                self.last_error.remove(bot_id);
            }
            Err(error) => {
                let text = error.to_string();
                self.report.errors.push(format!("{bot_id}: {text}"));
                if self.last_error.get(bot_id) == Some(&text) {
                    return;
                }
                tracing::warn!(bot = bot_id, error = %text, "bot controller pass failed");
                let note = events::NewEvent {
                    bot_id,
                    kind: "controller_error",
                    actor: events::actor::CONTROLLER,
                    text: &format!("The controller hit a problem: {text}"),
                    data: Some(serde_json::json!({ "code": recode_core::Coded::code(&error) })),
                    ..events::NewEvent::default()
                };
                if let Err(e) = events::append(&self.conn, &note) {
                    tracing::warn!(error = %e, "could not record controller error");
                }
                self.last_error.insert(bot_id.to_owned(), text);
            }
        }
    }

    /// Collect exited children so they do not linger as zombies.
    fn reap_children(&mut self) {
        self.children
            .retain(|_, child| matches!(child.try_wait(), Ok(None)));
    }

    /// Stop the controller: give up the lease. Running workers keep running and are collected
    /// by the next controller.
    pub fn shutdown(&mut self) -> Result<()> {
        ops::release_lease(&self.conn, &self.cfg.owner)
    }

    pub(crate) fn bot_dir(&self, bot_id: &str) -> PathBuf {
        self.cfg.data_dir.join(bot_id)
    }

    pub(crate) fn task_dir(&self, bot_id: &str, task_id: &str) -> PathBuf {
        self.bot_dir(bot_id).join("tasks").join(task_id)
    }

    pub(crate) fn worktree_dir(&self, bot_id: &str, task_id: &str) -> PathBuf {
        self.task_dir(bot_id, task_id).join("worktree")
    }

    /// Is there when the work of a task could not be committed, and says why.
    pub(crate) fn kept_note(&self, bot_id: &str, task_id: &str) -> PathBuf {
        self.task_dir(bot_id, task_id).join("not-committed.txt")
    }

    fn refresh_merged(&mut self, bot: &Bot, now: i64) -> Result<()> {
        let last = self.last_merge_check.get(&bot.id).copied().unwrap_or(0);
        if now - last < MERGE_REFRESH_MS {
            return Ok(());
        }
        self.last_merge_check.insert(bot.id.clone(), now);
        publish::refresh_merged(&self.conn, self.github.as_ref(), bot)
    }

    /// Remove worktrees of finished tasks (branches and artifacts stay). One whose work could not be committed stays
    /// until nothing in it would be lost, and so does one of a failed task with a repository of its own inside.
    fn sweep_worktrees(&mut self, bot: &Bot) -> Result<()> {
        let project = Path::new(&bot.project_path);
        for task in crate::store::tasks::list(&self.conn, &bot.id)? {
            let path = self.worktree_dir(&bot.id, &task.id);
            if !task.state.is_terminal() || self.kept_worktrees.contains(&task.id) || !path.exists()
            {
                continue;
            }
            let note = self.kept_note(&bot.id, &task.id);
            let is_kept = match note.exists() {
                true => checkout::lost_with(&path).map_or(true, |lost| !lost.is_empty()),
                false => {
                    task.state == TaskState::Failed && checkout::refuse_inner_work(&path).is_err()
                }
            };
            if is_kept {
                self.kept_worktrees.insert(task.id);
                continue;
            }
            crate::git::remove_worktree(project, &path)?;
        }
        Ok(())
    }
}

/// Start of the UTC day containing `now` (daily limits reset then).
pub fn day_start(now: i64) -> i64 {
    now - now.rem_euclid(86_400_000)
}

/// "1 file changed", "3 files changed".
pub(crate) fn files_changed(n: usize) -> String {
    if n == 1 {
        "1 file changed".to_owned()
    } else {
        format!("{n} files changed")
    }
}

/// Exponential backoff for attempt `n` (1-based), capped at ten minutes.
pub fn backoff(n: u32) -> i64 {
    let shift = n.saturating_sub(1).min(7);
    (BACKOFF_MS << shift).min(10 * 60 * 1000)
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_counts_read_naturally() {
        assert_eq!(super::files_changed(1), "1 file changed");
        assert_eq!(super::files_changed(0), "0 files changed");
        assert_eq!(super::files_changed(4), "4 files changed");
    }

    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(backoff(1), BACKOFF_MS);
        assert_eq!(backoff(2), BACKOFF_MS * 2);
        assert_eq!(backoff(30), 10 * 60 * 1000);
        assert_eq!(day_start(86_400_000 + 5), 86_400_000);
    }
}
