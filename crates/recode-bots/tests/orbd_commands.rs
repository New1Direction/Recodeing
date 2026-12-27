//! What the controller asks of `orbd`, through a stand-in for its command line that answers in the
//! form the real one does.

mod common;

use common::Harness;
use recode_bots::cloud_model::{CloudConfig, OrbdConfig, WorkerBackendKind};
use recode_bots::controller::Controller;
use recode_bots::db::now_ms;
use recode_bots::deploy::{CurlHealthChecker, StandardDeployAdapter};
use recode_bots::error::{BotsError, Result};
use recode_bots::model::{Bot, NewBot, Task, TaskSpec, TaskState};
use recode_bots::notify::CurlNotifyTransport;
use recode_bots::orbd_backend::{OrbdBackend, OrbdExec};
use recode_bots::store::tasks::{self, TaskOrigin};
use recode_bots::store::{bots, runs};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The variable that holds a ceiling from outside.
const MAX_COST: &str = "RECODE_MAX_COST_MICRO_USD";
/// Past the lease of a controller that was killed.
const TAKE_OVER_MS: i64 = 16_000;
/// Longer than a start on `orbd` can take. After it a run without an id counts as lost.
const PAST_GRACE_MS: i64 = 361_000;

/// When the controller is killed while it starts a run.
#[derive(Clone, Copy, PartialEq)]
enum Killed {
    Never,
    /// Before `orbd` took the run.
    Before,
    /// After `orbd` took it, and before the controller could write down its id.
    After,
}

struct Taken {
    id: String,
    orb: String,
    root_goal: String,
    max_usd: String,
}

/// An `orbd` host that keeps the runs it was given.
struct Host {
    runs: Mutex<Vec<Taken>>,
    killed: Mutex<Killed>,
}

fn option(args: &[String], name: &str) -> String {
    let at = args.iter().position(|arg| arg == name).unwrap();
    args[at + 1].clone()
}

impl OrbdExec for Host {
    fn run(&self, _home: &Path, args: &[String]) -> Result<String> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        match words[..] {
            // Text for people, without the root goal: `AgentOp::List` in orbd/src/main.rs.
            ["agent", "list"] => Ok(self
                .runs
                .lock()
                .unwrap()
                .iter()
                .map(|run| {
                    format!(
                        "{}  {:<16} {:<16} turns={:<3} tools={:<4} ${:.4}  You are a worker for the bot\n",
                        run.id, run.orb, "Running", 0, 0, 0.0
                    )
                })
                .collect()),
            ["agent", "status", id] => {
                let runs = self.runs.lock().unwrap();
                let run = runs.iter().find(|run| run.id == id).unwrap();
                Ok(serde_json::json!({
                    "run": run.id, "root_goal_id": run.root_goal, "orb": run.orb,
                    "state": "Running", "usage": {"turns": 0, "cost_usd": 0.0, "lost_cost_upper_usd": 0.0}
                })
                .to_string())
            }
            ["create", ..] => Ok("created".into()),
            ["agent", "start", orb, ..] => {
                let killed = std::mem::replace(&mut *self.killed.lock().unwrap(), Killed::Never);
                assert!(killed != Killed::Before, "killed before orbd took the run");
                let id = {
                    let mut runs = self.runs.lock().unwrap();
                    let id = format!("run-{:010}", runs.len() + 1);
                    runs.push(Taken {
                        id: id.clone(),
                        orb: orb.to_owned(),
                        root_goal: option(args, "--root-goal"),
                        max_usd: option(args, "--max-usd"),
                    });
                    id
                };
                assert!(killed != Killed::After, "killed after orbd took the run");
                Ok(format!("{id}\n"))
            }
            _ => Err(BotsError::Process(format!("not faked: {words:?}"))),
        }
    }
}

struct Cloud {
    harness: Harness,
    host: Arc<Host>,
    ctl: Controller,
    bot: Bot,
}

impl Cloud {
    /// One bot whose tasks may cost a dollar, under this ceiling in the controller's environment.
    fn new(outer_ceiling: Option<&str>) -> Self {
        let harness = Harness::new();
        let host = Arc::new(Host {
            runs: Mutex::default(),
            killed: Mutex::new(Killed::Never),
        });
        let ctl = controller(&harness, &host, "first", outer_ceiling);
        let new = NewBot {
            name: "Cloudy".into(),
            responsibility: "Work in the cloud".into(),
            project_path: harness.project.display().to_string(),
            repos: vec!["acme/app".into()],
            model: recode_bots::model::BotModel {
                model: Some("vendor/model".into()),
                ..Default::default()
            },
            cloud: Some(CloudConfig {
                backend: WorkerBackendKind::Orbd,
                orbd: OrbdConfig {
                    home: Some(harness.data.display().to_string()),
                    max_micro_usd_per_task: Some(1_000_000),
                    ..OrbdConfig::default()
                },
                ..CloudConfig::default()
            }),
            ..NewBot::default()
        };
        let bot = bots::create(ctl.conn(), &new).unwrap();
        Self {
            harness,
            host,
            ctl,
            bot,
        }
    }

    fn queue(&self) -> Task {
        let spec = TaskSpec {
            title: "Task".into(),
            objective: "Change one file".into(),
            ..TaskSpec::default()
        };
        let origin = TaskOrigin {
            origin: "user",
            kind: "change",
            correlation: None,
        };
        let conn = self.ctl.conn();
        tasks::create(conn, &self.bot.id, &spec, &[], origin, &self.bot.limits).unwrap()
    }

    fn state(&self, task: &Task) -> TaskState {
        tasks::get(self.ctl.conn(), &task.id).unwrap().state
    }

    fn run_state(&self, task: &Task) -> String {
        let runs = runs::list_for_task(self.ctl.conn(), &task.id).unwrap();
        runs[0].state.clone()
    }

    /// The controller dies while it starts the task, and another one takes over.
    fn killed_and_restarted(&mut self, killed: Killed) {
        *self.host.killed.lock().unwrap() = killed;
        let died = catch_unwind(AssertUnwindSafe(|| self.ctl.tick()));
        assert!(died.is_err(), "it was to be killed");
        self.ctl = controller(&self.harness, &self.host, "second", None);
        let report = self.ctl.tick_at(now_ms() + TAKE_OVER_MS).unwrap();
        assert!(report.leader && report.errors.is_empty(), "{report:?}");
    }

    fn caps_given(&self) -> Vec<String> {
        let runs = self.host.runs.lock().unwrap();
        runs.iter().map(|run| run.max_usd.clone()).collect()
    }
}

fn controller(
    harness: &Harness,
    host: &Arc<Host>,
    owner: &str,
    outer_ceiling: Option<&str>,
) -> Controller {
    let mut cfg = harness.ctl.config().clone();
    cfg.owner = owner.into();
    if let Some(ceiling) = outer_ceiling {
        cfg.extra_env.push((MAX_COST.into(), ceiling.into()));
    }
    Controller::with_cloud(
        recode_bots::db::open(&harness.data.join("bots.db")).unwrap(),
        cfg,
        harness.github.clone(),
        Arc::new(OrbdBackend::new(host.clone())),
        Arc::new(StandardDeployAdapter),
        Arc::new(CurlHealthChecker),
        Arc::new(CurlNotifyTransport),
    )
}

#[test]
fn a_ceiling_over_the_controller_holds_for_its_cloud_workers() {
    for (outer, given, held) in [
        (None, "1.000000", 1_000_000),
        (Some("250000"), "0.250000", 250_000),
        (Some("70"), "0.000070", 70),
        (Some("9000000"), "1.000000", 1_000_000),
    ] {
        let mut cloud = Cloud::new(outer);
        cloud.queue();
        cloud.ctl.tick().unwrap();
        assert_eq!(cloud.caps_given(), [given], "under {outer:?}");
        let spend = runs::worker_spend_since(cloud.ctl.conn(), &cloud.bot.id, 0).unwrap();
        assert_eq!(spend.held_micro_usd, held, "under {outer:?}");
    }
}

#[test]
fn a_ceiling_that_cannot_be_read_starts_no_cloud_worker() {
    let mut cloud = Cloud::new(Some("soon"));
    let task = cloud.queue();
    let report = cloud.ctl.tick().unwrap();
    assert!(cloud.caps_given().is_empty());
    assert!(
        report.errors.iter().any(|error| error.contains(MAX_COST)),
        "{:?}",
        report.errors
    );
    assert_eq!(cloud.state(&task), TaskState::Queued);
}

#[test]
fn a_run_taken_before_a_restart_is_attached_again() {
    let mut cloud = Cloud::new(None);
    let task = cloud.queue();
    cloud.killed_and_restarted(Killed::After);
    let run = runs::list_for_task(cloud.ctl.conn(), &task.id).unwrap();
    assert_eq!(run.len(), 1);
    assert_eq!(run[0].external_id.as_deref(), Some("run-0000000001"));
    assert_eq!(run[0].state, "running");
    assert_eq!(cloud.state(&task), TaskState::Running);
    cloud.ctl.tick().unwrap();
    assert_eq!(cloud.caps_given().len(), 1, "it was not started twice");
}

#[test]
fn a_start_that_a_restart_cut_short_fails_its_task() {
    let mut cloud = Cloud::new(None);
    let task = cloud.queue();
    cloud.killed_and_restarted(Killed::Before);
    // The first controller may only be slow.
    assert_eq!(cloud.run_state(&task), "starting");
    cloud.ctl.tick_at(now_ms() + PAST_GRACE_MS).unwrap();
    assert_eq!(cloud.run_state(&task), "lost");
    // Left as it was, it would wait for a start that never comes.
    assert_eq!(cloud.state(&task), TaskState::Failed);
}
