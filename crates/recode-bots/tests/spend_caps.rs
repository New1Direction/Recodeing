//! A bot's dollar caps: what one worker may spend, and what a day's workers may spend together.

mod common;

use common::Harness;
use recode_bots::backend::{
    BackendOutcome, BackendStatus, Submission, WorkerBackend, WorkerRequest,
};
use recode_bots::cloud_model::{CloudConfig, OrbdConfig, WorkerBackendKind};
use recode_bots::commands;
use recode_bots::controller::Controller;
use recode_bots::deploy::{CurlHealthChecker, StandardDeployAdapter};
use recode_bots::error::{BotsError, Result};
use recode_bots::model::{Bot, InboxItem, NewBot, Run, Task, TaskSpec, TaskState};
use recode_bots::notify::CurlNotifyTransport;
use recode_bots::store::bots::{self, BotUpdate};
use recode_bots::store::tasks::{self, TaskOrigin};
use recode_bots::store::{ops, runs};
use std::sync::{Arc, Mutex};

const DOLLAR: u64 = 1_000_000;
/// The variable `recode` reads its ceiling from.
const MAX_COST: &str = "RECODE_MAX_COST_MICRO_USD";

/// How the fake backend answers about every run it has.
#[derive(Clone, Copy)]
enum Now {
    Running(Option<i64>),
    Finished(Option<i64>),
}

/// How the fake backend takes a new run.
#[derive(Clone, Copy)]
enum Submit {
    Accepts,
    /// Refused before anything could start.
    Refuses,
    /// The start command failed, so whether a run started is not known.
    Fails,
}

struct Orbd {
    now: Mutex<Now>,
    submit: Mutex<Submit>,
    started: Mutex<u32>,
    /// Done once, while the next run is being started.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl WorkerBackend for Orbd {
    fn submit(&self, _req: &WorkerRequest) -> Result<Submission> {
        if let Some(meanwhile) = self.meanwhile.lock().unwrap().take() {
            meanwhile();
        }
        match *self.submit.lock().unwrap() {
            Submit::Accepts => {}
            Submit::Refuses => return Err(BotsError::Invalid("no orbd home".into())),
            Submit::Fails => return Err(BotsError::Process("orbd command timed out".into())),
        }
        let mut started = self.started.lock().unwrap();
        *started += 1;
        Ok(Submission {
            external_id: format!("orbd_{started}"),
            reattached: false,
            preview_url: None,
        })
    }

    fn poll(&self, _run: &Run, _bot: &Bot) -> Result<BackendStatus> {
        Ok(match *self.now.lock().unwrap() {
            Now::Running(cost_micro_usd) => BackendStatus::Running {
                cost_micro_usd,
                preview_url: None,
                note: None,
            },
            Now::Finished(cost_micro_usd) => BackendStatus::Finished {
                ok: true,
                state: "Completed".into(),
                reason: None,
                turns: Some(1),
                prompt_tokens: None,
                completion_tokens: None,
                cost_micro_usd,
                receipt_path: None,
            },
        })
    }

    fn cancel(&self, _run: &Run, _bot: &Bot) -> Result<()> {
        Ok(())
    }

    fn collect(&self, _run: &Run, _bot: &Bot, _task: &Task) -> Result<BackendOutcome> {
        let Now::Finished(cost_micro_usd) = *self.now.lock().unwrap() else {
            return Err(BotsError::Conflict("still running".into()));
        };
        Ok(BackendOutcome {
            ok: true,
            summary: "Done".into(),
            checks_passed: Some(true),
            cost_micro_usd,
            ..BackendOutcome::default()
        })
    }
}

/// A controller whose cloud workers run on the fake backend, with one bot.
struct Cloud {
    harness: Harness,
    ctl: Controller,
    orbd: Arc<Orbd>,
    bot: Bot,
    clock: i64,
    tasks: u32,
}

impl Cloud {
    fn new(task_cap: u64, day_cap: u64) -> Self {
        Self::with(Some(task_cap), Some(day_cap))
    }

    fn with(task_cap: Option<u64>, day_cap: Option<u64>) -> Self {
        let harness = Harness::new();
        let orbd = Arc::new(Orbd {
            now: Mutex::new(Now::Running(None)),
            submit: Mutex::new(Submit::Accepts),
            started: Mutex::new(0),
            meanwhile: Mutex::new(None),
        });
        let conn = recode_bots::db::open(&harness.data.join("bots.db")).unwrap();
        let ctl = Controller::with_cloud(
            conn,
            harness.ctl.config().clone(),
            harness.github.clone(),
            orbd.clone(),
            Arc::new(StandardDeployAdapter),
            Arc::new(CurlHealthChecker),
            Arc::new(CurlNotifyTransport),
        );
        let caps = caps(WorkerBackendKind::Orbd, task_cap, day_cap);
        let bot = bots::create(ctl.conn(), &new_bot(&harness, caps)).unwrap();
        Self {
            harness,
            ctl,
            orbd,
            bot,
            clock: 10_000,
            tasks: 0,
        }
    }

    /// Queue a task that shares no file with the others.
    fn queue(&mut self) -> Task {
        self.tasks += 1;
        queue(&self.ctl, &self.bot, self.tasks)
    }

    fn tick(&mut self) {
        self.clock += 1_000;
        let report = self.ctl.tick_at(self.clock).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }

    fn says(&self, now: Now) {
        *self.orbd.now.lock().unwrap() = now;
    }

    fn started(&self) -> u32 {
        *self.orbd.started.lock().unwrap()
    }

    /// What today's workers are held at, in micro-dollars.
    fn held(&self) -> u64 {
        runs::worker_spend_since(self.ctl.conn(), &self.bot.id, 0)
            .unwrap()
            .held_micro_usd
    }

    fn live(&self) -> u32 {
        runs::count_live(self.ctl.conn(), &self.bot.id, "worker").unwrap()
    }

    fn asked_about_money(&self) -> bool {
        asked_about_money(&self.ctl, &self.bot)
    }

    fn state(&self, task: &Task) -> TaskState {
        tasks::get(self.ctl.conn(), &task.id).unwrap().state
    }

    /// Change the database behind the controller's back.
    fn sql(&self, statements: &str) {
        self.ctl.conn().execute_batch(statements).unwrap();
    }
}

fn caps(backend: WorkerBackendKind, task: Option<u64>, day: Option<u64>) -> CloudConfig {
    CloudConfig {
        backend,
        orbd: OrbdConfig {
            max_micro_usd_per_task: task,
            max_micro_usd_per_day: day,
            ..OrbdConfig::default()
        },
        ..CloudConfig::default()
    }
}

fn new_bot(harness: &Harness, cloud: CloudConfig) -> NewBot {
    NewBot {
        name: "Capped".into(),
        responsibility: "Stay under the caps".into(),
        project_path: harness.project.display().to_string(),
        repos: vec!["acme/app".into()],
        cloud: Some(cloud),
        ..NewBot::default()
    }
}

fn queue(ctl: &Controller, bot: &Bot, number: u32) -> Task {
    let spec = TaskSpec {
        title: format!("Task {number}"),
        objective: "Change one file".into(),
        write_scope: vec![format!("part{number}/**")],
        ..TaskSpec::default()
    };
    let origin = TaskOrigin {
        origin: "user",
        kind: "change",
        correlation: None,
    };
    tasks::create(ctl.conn(), &bot.id, &spec, &[], origin, &bot.limits).unwrap()
}

/// The open questions about the daily cap.
fn money_questions(ctl: &Controller, bot: &Bot) -> Vec<InboxItem> {
    recode_bots::store::inbox::list(ctl.conn(), Some(&bot.id), true)
        .unwrap()
        .into_iter()
        .filter(|item| item.kind == "budget" && item.title.contains("USD"))
        .collect()
}

fn asked_about_money(ctl: &Controller, bot: &Bot) -> bool {
    !money_questions(ctl, bot).is_empty()
}

#[test]
fn two_tasks_do_not_start_together_on_money_for_one() {
    let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
    cloud.queue();
    cloud.queue();
    cloud.tick();
    assert_eq!(cloud.started(), 1, "the live task may still spend its $2");
    assert!(cloud.asked_about_money());
    // What it has spent so far is not what it will have spent.
    cloud.says(Now::Running(Some(10_000)));
    cloud.tick();
    assert_eq!(cloud.started(), 1);
    // It cost four cents in all, so there is room for the second one's $2.
    cloud.says(Now::Finished(Some(40_000)));
    cloud.tick();
    cloud.tick();
    assert_eq!(cloud.started(), 2);
}

#[test]
fn a_finished_task_whose_cost_is_unknown_counts_at_its_whole_cap() {
    let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
    cloud.queue();
    cloud.tick();
    cloud.says(Now::Running(Some(10_000)));
    cloud.tick();
    cloud.says(Now::Finished(None));
    cloud.tick();
    assert_eq!(cloud.live(), 0, "the first task is over");
    cloud.queue();
    cloud.tick();
    assert_eq!(cloud.started(), 1, "an unknown cost is not a cost of zero");
    assert!(cloud.asked_about_money());
}

#[test]
fn a_cancelled_task_counts_at_its_whole_cap() {
    let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
    let first = cloud.queue();
    cloud.tick();
    cloud.says(Now::Running(Some(10_000)));
    cloud.tick();
    let bot = cloud.bot.id.clone();
    commands::cancel_task(cloud.ctl.conn_mut(), &bot, &first.id).unwrap();
    cloud.tick();
    assert_eq!(cloud.live(), 0, "the first task is over");
    cloud.queue();
    cloud.tick();
    assert_eq!(cloud.started(), 1, "what it spent at the end is not known");
}

#[test]
fn a_live_task_counts_at_the_cap_it_started_with() {
    let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
    cloud.queue();
    cloud.tick();
    let bot = cloud.bot.id.clone();
    let change = BotUpdate {
        cloud: Some(caps(
            WorkerBackendKind::Orbd,
            Some(DOLLAR / 2),
            Some(2 * DOLLAR),
        )),
        ..BotUpdate::default()
    };
    commands::update_bot(cloud.ctl.conn_mut(), &bot, &change).unwrap();
    cloud.queue();
    cloud.tick();
    assert_eq!(cloud.started(), 1, "the live task may still spend its $2");
}

#[test]
fn a_start_that_failed_counts_unless_it_is_certain_nothing_ran() {
    for (submit, started) in [(Submit::Refuses, 1), (Submit::Fails, 0)] {
        let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
        *cloud.orbd.submit.lock().unwrap() = submit;
        cloud.queue();
        cloud.tick();
        assert_eq!(cloud.started(), 0);
        *cloud.orbd.submit.lock().unwrap() = Submit::Accepts;
        cloud.queue();
        cloud.tick();
        assert_eq!(cloud.started(), started);
        assert_eq!(cloud.asked_about_money(), started == 0);
    }
}

#[test]
fn a_daily_cap_under_the_default_of_a_task_lets_a_worker_start() {
    let mut cloud = Cloud::with(None, Some(DOLLAR));
    cloud.queue();
    cloud.tick();
    assert_eq!(cloud.started(), 1);
    assert_eq!(cloud.held(), DOLLAR);
    assert_eq!(
        Local::new(None, Some(DOLLAR)).worker_ceiling(),
        DOLLAR.to_string()
    );
}

#[test]
fn an_unknown_cost_without_a_cap_is_asked_about_with_what_helps() {
    let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
    cloud.queue();
    cloud.queue();
    cloud.tick();
    let first = money_questions(&cloud.ctl, &cloud.bot);
    assert_eq!(first.len(), 1);
    assert!(
        first[0].recommendation.contains("raise"),
        "{}",
        first[0].recommendation
    );
    // As a run that an earlier version recorded: it says neither what it may cost nor what it did.
    // No cap is high enough then, and the open question does not say so.
    cloud.sql("UPDATE bot_runs SET spend_cap_micro_usd = NULL");
    cloud.tick();
    cloud.tick();
    let asked = money_questions(&cloud.ctl, &cloud.bot);
    assert_eq!(asked.len(), 2, "the reason is another one");
    let later = asked.iter().find(|item| item.id != first[0].id).unwrap();
    let advice = &later.recommendation;
    assert!(
        advice.contains("midnight") && advice.contains("remove") && !advice.contains("raise"),
        "{advice}"
    );
}

/// Another controller records a run after this one looked at the day and before it records its own.
#[test]
fn a_run_recorded_between_the_check_and_the_start_counts() {
    let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
    let task = cloud.queue();
    cloud.sql(
        "CREATE TRIGGER meanwhile AFTER UPDATE OF state ON bot_tasks
         WHEN NEW.state = 'provisioning' AND NOT EXISTS (SELECT 1 FROM bot_runs)
         BEGIN
           INSERT INTO bot_runs (id, bot_id, kind, dir, state, epoch, deadline_at_ms, started_at_ms,
                                 heartbeat_at_ms, backend, external_id, spend_cap_micro_usd)
           VALUES ('run_other', NEW.bot_id, 'worker', '/nowhere', 'running', 1, 9000000000000000, 1,
                   1, 'orbd', 'orbd_other', 2000000);
         END",
    );
    cloud.tick();
    assert_eq!(cloud.started(), 0, "the other run may still spend its $2");
    assert_eq!(cloud.state(&task), TaskState::Queued);
    assert!(cloud.asked_about_money());
    // Waiting is not a failed attempt.
    assert_eq!(tasks::get(cloud.ctl.conn(), &task.id).unwrap().attempt, 0);
}

#[test]
fn a_controller_that_lost_its_lease_starts_nothing_more() {
    let mut cloud = Cloud::new(2 * DOLLAR, 10 * DOLLAR);
    cloud.queue();
    let second = cloud.queue();
    // Starting the first run takes longer than the lease, and another controller takes over.
    let mut other = recode_bots::db::open(&cloud.harness.data.join("bots.db")).unwrap();
    let later = cloud.clock + 1_000 + ops::LEASE_MS + 1;
    *cloud.orbd.meanwhile.lock().unwrap() = Some(Box::new(move || {
        assert_eq!(ops::acquire_lease(&mut other, "other", later).unwrap(), 2);
    }));
    cloud.clock += 1_000;
    let report = cloud.ctl.tick_at(cloud.clock).unwrap();
    assert_eq!(cloud.started(), 1);
    assert!(
        report.errors.iter().any(|error| error.contains("lease")),
        "{:?}",
        report.errors
    );
    // The other controller can start it.
    assert_eq!(cloud.state(&second), TaskState::Queued);
}

#[test]
fn a_task_that_runs_past_midnight_counts_on_both_days() {
    const DAY: i64 = 86_400_000;
    let mut cloud = Cloud::new(2 * DOLLAR, 3 * DOLLAR);
    cloud.queue();
    cloud.tick();
    // It started yesterday and has time left.
    cloud.sql("UPDATE bot_runs SET started_at_ms = 1, deadline_at_ms = 9000000000000000");
    cloud.clock = DAY;
    cloud.queue();
    cloud.tick();
    assert_eq!(cloud.started(), 1, "it may still spend its $2 today");
    // What it spent before midnight and what after is not known apart.
    cloud.says(Now::Finished(Some(2_000_000)));
    cloud.tick();
    assert_eq!(cloud.live(), 0);
    cloud.tick();
    assert_eq!(cloud.started(), 1);
}

/// A bot on the local backend: its workers are `recode` processes on this machine.
struct Local {
    harness: Harness,
    bot: Bot,
}

impl Local {
    fn new(task_cap: Option<u64>, day_cap: Option<u64>) -> Self {
        let harness = Harness::new();
        // Each worker writes the ceiling it was given into its own file, or `none`.
        harness.worker_does(
            None,
            &format!(
                "printf '%s' \"${{{MAX_COST}-none}}\" > \"$FAKE_DIR/ceiling.tmp\"\n\
                 mv \"$FAKE_DIR/ceiling.tmp\" \"$FAKE_DIR/ceiling\"\n\
                 while [ -f \"$FAKE_DIR/hold\" ]; do sleep 0.05; done\n"
            ),
        );
        let cloud = caps(WorkerBackendKind::Local, task_cap, day_cap);
        let bot = bots::create(harness.ctl.conn(), &new_bot(&harness, cloud)).unwrap();
        Self { harness, bot }
    }

    /// Start the controller again with this ceiling in its own environment.
    fn under(mut self, ceiling: &str) -> Self {
        let mut cfg = self.harness.ctl.config().clone();
        cfg.owner = "under-a-ceiling".into();
        cfg.extra_env.push((MAX_COST.into(), ceiling.into()));
        let conn = recode_bots::db::open(&self.harness.data.join("bots.db")).unwrap();
        self.harness.ctl = Controller::new(conn, cfg, self.harness.github.clone());
        self
    }

    fn worker_ceiling(&mut self) -> String {
        let file = self.harness.fake.join("ceiling");
        let task = queue(&self.harness.ctl, &self.bot, 1);
        self.harness.until(20, "the worker", |h| {
            tasks::get(h.ctl.conn(), &task.id).unwrap().state == TaskState::Reviewing
        });
        std::fs::read_to_string(file).unwrap()
    }
}

#[test]
fn a_local_worker_is_given_the_cap_of_its_task() {
    assert_eq!(
        Local::new(Some(1_500_000), None).worker_ceiling(),
        "1500000"
    );
    assert_eq!(Local::new(None, None).worker_ceiling(), "none");
}

#[test]
fn a_ceiling_over_the_controller_holds_for_its_local_workers() {
    let ceiling = |own: &str| Local::new(Some(DOLLAR), None).under(own).worker_ceiling();
    assert_eq!(ceiling("250000"), "250000");
    assert_eq!(ceiling("9000000"), "1000000");
    // One that cannot be read is passed on, so that `recode` refuses it instead of losing it.
    assert_eq!(ceiling("soon"), "soon");
}

#[test]
fn local_workers_share_the_days_cap() {
    let mut local = Local::new(Some(2 * DOLLAR), Some(3 * DOLLAR));
    let hold = local.harness.fake.join("hold");
    std::fs::write(&hold, "").unwrap();
    // `recode` says what a run cost when it knows.
    std::fs::write(local.harness.fake.join("spent"), "40000").unwrap();
    let first = queue(&local.harness.ctl, &local.bot, 1);
    let second = queue(&local.harness.ctl, &local.bot, 2);
    let state = |h: &Harness, task: &Task| tasks::get(h.ctl.conn(), &task.id).unwrap().state;
    local.harness.until(20, "the first worker", |h| {
        state(h, &first) == TaskState::Running
    });
    for _ in 0..3 {
        local.harness.ctl.tick().unwrap();
    }
    assert_eq!(state(&local.harness, &second), TaskState::Queued);
    assert!(asked_about_money(&local.harness.ctl, &local.bot));
    std::fs::remove_file(&hold).unwrap();
    local.harness.until(20, "both workers", |h| {
        state(h, &second) == TaskState::Reviewing
    });

    // These two cost eight cents. The next does not say what it cost, so its $2 stay held.
    std::fs::remove_file(local.harness.fake.join("spent")).unwrap();
    let third = queue(&local.harness.ctl, &local.bot, 3);
    local.harness.until(20, "the third worker", |h| {
        state(h, &third) == TaskState::Reviewing
    });
    let fourth = queue(&local.harness.ctl, &local.bot, 4);
    for _ in 0..3 {
        local.harness.ctl.tick().unwrap();
    }
    assert_eq!(state(&local.harness, &fourth), TaskState::Queued);
}
