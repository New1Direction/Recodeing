//! Bots end to end: the real `recode` binary plays the lead and the worker from mock scripts,
//! the controller runs the loop, and a person approves the pull request. No model, no network,
//! no real home: `RECODE_HOME` points into a temporary directory and GitHub is faked.

use recode_bots::agent::Isolation;
use recode_bots::cloud_model::{CloudConfig, OrbdConfig};
use recode_bots::commands::{self, Answer, Decision};
use recode_bots::controller::{Config, Controller};
use recode_bots::github::FakeGitHub;
use recode_bots::model::{Bot, BotModel, InboxItem, NewBot, TaskState};
use recode_bots::store::{events, inbox, memory, tasks};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const README: &str = "# Demo\n";
const NEW_README: &str = "# Demo\n\nA scratch project for trying Recodeing bots.\n";
const WAIT_SECS: u64 = 90;

/// The lead plans one task, accepts it once the worker is done, and records a hunch.
/// Every lead run replays this script, so the accept succeeds on the run after the work lands.
fn lead_mock() -> serde_json::Value {
    let actions = serde_json::json!({
        "format": "recode-bot-actions@v1",
        "reply": "On it. I'll make the README say what this project is.",
        "tasks": [{"key": "readme", "title": "Explain the project in the README",
                   "objective": "Add one line under the title saying what this project is for.",
                   "write_scope": ["README.md"]}],
        "accept": [{"task": "readme"}],
        "remember": [{"kind": "preference", "status": "hypothesis",
                      "text": "The owner likes short READMEs.", "sources": []}]
    });
    let text = format!("On it.\n\n```json\n{actions}\n```\n");
    serde_json::json!({"format": "recode-mock@v1", "steps": [{"text": text}]})
}

/// The worker reads the README (the dev gate wants a read before a write), rewrites it, and
/// reports back.
fn worker_mock() -> serde_json::Value {
    serde_json::json!({"format": "recode-mock@v1", "steps": [
        {"tool_calls": [{"name": "read_file", "input": {"path": "README.md"}}]},
        {"tool_calls": [{"name": "write_file",
                         "input": {"path": "README.md", "content": NEW_README}}]},
        {"text": "Updated the README with one line about the project."}
    ]})
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

struct Run {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    github: Arc<FakeGitHub>,
    ctl: Controller,
    bot: Bot,
}

impl Run {
    fn start(isolation: Isolation) -> Self {
        Self::start_with(isolation, &worker_mock(), None)
    }

    fn start_with(
        isolation: Isolation,
        worker_script: &serde_json::Value,
        cloud: Option<CloudConfig>,
    ) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("README.md"), README).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-q", "--no-gpg-sign", "-m", "init"]);

        let mocks = tmp.path().join("mocks");
        std::fs::create_dir_all(&mocks).unwrap();
        let lead = mocks.join("lead.json");
        let worker = mocks.join("worker.json");
        std::fs::write(&lead, lead_mock().to_string()).unwrap();
        std::fs::write(&worker, worker_script.to_string()).unwrap();

        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let data = tmp.path().join("bots");
        let bin = PathBuf::from(env!("CARGO_BIN_EXE_recode"));
        let mut cfg = Config::new(data.clone(), bin, isolation);
        cfg.extra_env = vec![
            ("RECODE_HOME".into(), home.clone().into()),
            ("HOME".into(), home.into()),
        ];
        cfg.kill_grace_ms = 200;
        let github = Arc::new(FakeGitHub::default());
        let conn = recode_bots::db::open(&data.join("bots.db")).unwrap();
        let ctl = Controller::new(conn, cfg, github.clone());

        let bot = commands::create_bot(
            ctl.conn(),
            &NewBot {
                name: "README keeper".into(),
                responsibility: "Keep the README short, true and useful.".into(),
                project_path: project.display().to_string(),
                repos: vec!["acme/demo".into()],
                verify_command: "grep -q scratch README.md".into(),
                model: BotModel {
                    lead_mock: Some(lead.display().to_string()),
                    worker_mock: Some(worker.display().to_string()),
                    ..BotModel::default()
                },
                cloud,
                ..NewBot::default()
            },
        )
        .unwrap();
        Self {
            _tmp: tmp,
            project,
            github,
            ctl,
            bot,
        }
    }

    fn until<T>(&mut self, what: &str, mut found: impl FnMut(&Self) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            self.ctl.tick().unwrap();
            if let Some(value) = found(self) {
                return value;
            }
            if start.elapsed() > Duration::from_secs(WAIT_SECS) {
                let log: Vec<String> = events::tail(self.ctl.conn(), &self.bot.id, 200)
                    .unwrap()
                    .iter()
                    .map(|e| format!("{} {} {}", e.seq, e.kind, e.text))
                    .collect();
                panic!("timed out waiting for {what}\n{}", log.join("\n"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn review_item(&self) -> Option<InboxItem> {
        inbox::list(self.ctl.conn(), Some(&self.bot.id), true)
            .unwrap()
            .into_iter()
            .find(|item| item.kind == "review_patch")
    }

    /// Message → plan → sandboxed worker → checks → review → approve → one pull request.
    fn full_loop(mut self) {
        commands::send_message(
            self.ctl.conn(),
            &self.bot.id,
            "The README is too bare. Say what this project is.",
        )
        .unwrap();

        let item = self.until("the review item", Self::review_item);
        let task = tasks::find_by_key(self.ctl.conn(), &self.bot.id, "readme")
            .unwrap()
            .unwrap();
        assert_eq!(task.state, TaskState::AwaitingApproval);
        assert_eq!(task.changed_files, vec!["README.md".to_owned()]);
        assert_eq!(
            task.outcomes.checks_passed,
            Some(true),
            "{:?}",
            task.outcomes
        );
        assert!(task.outcomes.patch_prepared && task.outcomes.reviewed);
        let branch = task.branch.clone().unwrap();
        assert!(branch.starts_with("recode-bot/"), "{branch}");

        // The worker changed its own branch, never the person's checkout.
        let on_disk = std::fs::read_to_string(self.project.join("README.md")).unwrap();
        assert_eq!(on_disk, README);
        assert_eq!(
            git(&self.project, &["show", &format!("{branch}:README.md")]),
            NEW_README
        );
        assert_eq!(
            self.github.pr_count().unwrap(),
            0,
            "nothing leaves before approval"
        );

        let mut conn = recode_bots::db::open(&self.ctl.config().data_dir.join("bots.db")).unwrap();
        commands::answer(
            &mut conn,
            &item.id,
            &Answer {
                decision: Decision::Approve,
                text: String::new(),
                snooze_until_ms: None,
            },
        )
        .unwrap();
        self.until("the pull request", |run| {
            (run.github.pr_count().unwrap() == 1).then_some(())
        });
        let state = self.github.state.lock().unwrap();
        assert_eq!(state.pushes, vec![branch.clone()]);
        assert_eq!(state.prs[0].0, "acme/demo");
        assert_eq!(state.prs[0].1.head, branch);
        drop(state);

        // The lead repeats its hunch on every run; memory keeps it once.
        let hunches: Vec<_> = memory::list(self.ctl.conn(), &self.bot.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.text == "The owner likes short READMEs.")
            .collect();
        assert_eq!(hunches.len(), 1);
        self.ctl.shutdown().unwrap();
    }
}

#[test]
fn a_bot_takes_a_message_to_an_approved_pull_request() {
    Run::start(Isolation::WorktreeOnly).full_loop();
}

#[test]
fn the_same_loop_runs_inside_the_sandbox_jail() {
    match recode_ffi::probe_jail() {
        Ok(caps) if caps.fs_confine => Run::start(Isolation::Jail).full_loop(),
        Ok(caps) => eprintln!("skipped: no sandbox jail on this host ({})", caps.detail),
        Err(e) => eprintln!("skipped: the sandbox jail probe failed ({e})"),
    }
}

/// The cap of a task holds for a worker on this machine: the real `recode` refuses the request
/// that could pass it.
#[test]
fn a_local_worker_stops_at_the_cap_of_its_task() {
    // One reply of the default model could cost more than a cent.
    let cloud = CloudConfig {
        orbd: OrbdConfig {
            max_micro_usd_per_task: Some(10_000),
            ..OrbdConfig::default()
        },
        ..CloudConfig::default()
    };
    let mut run = Run::start_with(Isolation::WorktreeOnly, &worker_mock(), Some(cloud));
    commands::send_message(run.ctl.conn(), &run.bot.id, "Say what this project is.").unwrap();
    let task = run.until("the worker to end", |run| {
        tasks::find_by_key(run.ctl.conn(), &run.bot.id, "readme")
            .unwrap()
            .filter(|task| {
                !matches!(
                    task.state,
                    TaskState::Queued | TaskState::Provisioning | TaskState::Running
                )
            })
    });
    assert_eq!(task.state, TaskState::Failed, "{:?}", task.outcomes);
    let failure = task.failure.unwrap();
    assert!(failure.contains("spend ceiling of 10000"), "{failure}");
    run.ctl.shutdown().unwrap();
}

/// A worker that fails after it spent something counts at what it spent, not at its whole cap.
#[test]
fn a_failed_worker_counts_at_its_cost_when_that_is_known() {
    // Room for the longest reply of the default model.
    let cap = 50_000_000;
    let cloud = CloudConfig {
        orbd: OrbdConfig {
            max_micro_usd_per_task: Some(cap),
            ..OrbdConfig::default()
        },
        ..CloudConfig::default()
    };
    let spend_after = |last_step: serde_json::Value| {
        let script = serde_json::json!({"format": "recode-mock@v1", "steps": [
            {"tool_calls": [{"name": "read_file", "input": {"path": "README.md"}}],
             "usage": {"input": 1_000, "output": 100}},
            last_step
        ]});
        let mut run = Run::start_with(Isolation::WorktreeOnly, &script, Some(cloud.clone()));
        commands::send_message(run.ctl.conn(), &run.bot.id, "Say what this project is.").unwrap();
        run.until("the worker to fail", |run| {
            tasks::find_by_key(run.ctl.conn(), &run.bot.id, "readme")
                .unwrap()
                .filter(|task| task.state == TaskState::Failed)
        });
        let spend =
            recode_bots::store::runs::worker_spend_since(run.ctl.conn(), &run.bot.id, 0).unwrap();
        run.ctl.shutdown().unwrap();
        spend
    };
    // Refused at sign-in, so the second request cost nothing.
    let known = spend_after(serde_json::json!({"error": {"code": "auth_failed"}}));
    assert_eq!(known.held_micro_usd, 0, "{known:?}");
    assert!(
        known.measured_micro_usd > 0 && known.measured_micro_usd < cap,
        "{known:?}"
    );
    // The second request may have been billed.
    let unknown = spend_after(serde_json::json!({"error": {"code": "outcome_unknown"}}));
    assert_eq!(unknown.measured_micro_usd, 0, "{unknown:?}");
    assert_eq!(unknown.held_micro_usd, cap, "{unknown:?}");
}
