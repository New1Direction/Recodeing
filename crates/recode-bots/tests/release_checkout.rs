//! A release whose base branch somebody has checked out, from the queue to production.

use recode_bots::agent::Isolation;
use recode_bots::backend::{
    BackendOutcome, BackendStatus, Submission, WorkerBackend, WorkerRequest,
};
use recode_bots::cloud_model::{
    CloudConfig, DeliveryConfig, DeliveryMode, DeployAdapterKind, Notification, NotifyConfig,
    Release, ReleaseState,
};
use recode_bots::commands::{self, Answer, Decision};
use recode_bots::controller::{Config, Controller};
use recode_bots::db::open_in_memory;
use recode_bots::deploy::{
    DeployAdapter, HealthChecker, HealthResult, PromoteResult, StageRequest, StageResult,
};
use recode_bots::error::{BotsError, Result};
use recode_bots::github::{GitHub, Issue, PrRequest, PullRequest};
use recode_bots::model::{Bot, NewBot, Run, Task, TaskSpec, TaskState};
use recode_bots::notify::NotifyTransport;
use recode_bots::store::tasks::TaskOrigin;
use recode_bots::store::{bots, inbox, releases, tasks};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

/// Everything outside this computer. It only counts what went to production and what was told.
#[derive(Default)]
struct Outside {
    staged: Mutex<u32>,
    promoted: Mutex<Vec<String>>,
    told: Mutex<Vec<String>>,
}

fn unused<T>() -> Result<T> {
    Err(BotsError::Process("this test does not use it".into()))
}

impl GitHub for Outside {
    fn push(&self, _project: &Path, _worktree: &Path, _branch: &str) -> Result<()> {
        unused()
    }
    fn create_pr(&self, _repo: &str, _pr: &PrRequest) -> Result<PullRequest> {
        unused()
    }
    fn find_pr(&self, _repo: &str, _branch: &str) -> Result<Option<PullRequest>> {
        unused()
    }
    fn list_issues(&self, _repo: &str, _label: &str) -> Result<Vec<Issue>> {
        unused()
    }
}

impl WorkerBackend for Outside {
    fn submit(&self, _req: &WorkerRequest) -> Result<Submission> {
        unused()
    }
    fn poll(&self, _run: &Run, _bot: &Bot) -> Result<BackendStatus> {
        unused()
    }
    fn cancel(&self, _run: &Run, _bot: &Bot) -> Result<()> {
        unused()
    }
    fn collect(&self, _run: &Run, _bot: &Bot, _task: &Task) -> Result<BackendOutcome> {
        unused()
    }
}

impl DeployAdapter for Outside {
    fn stage(&self, _req: &StageRequest) -> Result<StageResult> {
        *self.staged.lock().unwrap() += 1;
        Ok(StageResult {
            deployment_id: "dpl_1".into(),
            staged_url: "https://staged.example.com".into(),
            previous_deployment_id: None,
        })
    }
    fn promote(&self, deployment_id: &str, _config: &DeliveryConfig) -> Result<PromoteResult> {
        self.promoted.lock().unwrap().push(deployment_id.to_owned());
        Ok(PromoteResult {
            production_url: "https://prod.example.com".into(),
        })
    }
    fn current_live(&self, _config: &DeliveryConfig) -> Result<Option<String>> {
        unused()
    }
    fn rollback(&self, _previous: &str, _config: &DeliveryConfig) -> Result<()> {
        unused()
    }
}

impl HealthChecker for Outside {
    fn check(&self, base_url: &str, path: &str, _expect: Option<&str>) -> HealthResult {
        HealthResult {
            url: format!("{base_url}{path}"),
            ok: true,
            status_code: Some(200),
            detail: "HTTP 200 healthy".into(),
        }
    }
}

impl NotifyTransport for Outside {
    fn send(&self, _cfg: &NotifyConfig, sent: &Notification) -> Result<()> {
        self.told.lock().unwrap().push(sent.event_kind.clone());
        Ok(())
    }
}

/// A project on `main` with a bot, and a release of a commit that changes `app.js`.
struct Bench {
    project: tempfile::TempDir,
    _data: tempfile::TempDir,
    outside: Arc<Outside>,
    controller: Controller,
    source: String,
    release: String,
    task: String,
}

fn git(folder: &Path, args: &[&str]) -> String {
    let who = [
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "-c",
        "commit.gpgsign=false",
    ];
    let mut git = Command::new("git");
    let out = git.args(who).args(args).current_dir(folder).output();
    let out = out.unwrap();
    assert!(out.status.success(), "git {args:?} failed");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

impl Bench {
    fn new(mode: DeliveryMode) -> Self {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path();
        git(folder, &["init", "-q", "-b", "main"]);
        std::fs::write(folder.join("app.js"), "one\n").unwrap();
        git(folder, &["add", "-A"]);
        git(folder, &["commit", "-q", "-m", "one"]);
        let base = git(folder, &["rev-parse", "HEAD"]);
        git(folder, &["switch", "-q", "-c", "work"]);
        std::fs::write(folder.join("app.js"), "fixed\n").unwrap();
        git(folder, &["commit", "-q", "-a", "-m", "fix"]);
        let source = git(folder, &["rev-parse", "HEAD"]);
        git(folder, &["switch", "-q", "main"]);

        let conn = open_in_memory().unwrap();
        let bot = NewBot {
            name: "Shipper".into(),
            responsibility: "Ship".into(),
            project_path: folder.display().to_string(),
            cloud: Some(CloudConfig {
                delivery: DeliveryConfig {
                    mode,
                    adapter: DeployAdapterKind::Vercel,
                    production_url: Some("https://prod.example.com".into()),
                    ..DeliveryConfig::default()
                },
                notify: NotifyConfig {
                    url_env: Some("RECODE_TEST_NOTIFY_URL".into()),
                    ..NotifyConfig::default()
                },
                ..CloudConfig::default()
            }),
            ..NewBot::default()
        };
        let bot = bots::create(&conn, &bot).unwrap();
        let data = tempfile::tempdir().unwrap();
        let config = Config::new(
            data.path().to_path_buf(),
            data.path().join("unused-bin"),
            Isolation::WorktreeOnly,
        );
        let outside = Arc::new(Outside::default());
        let controller = Controller::with_cloud(
            conn,
            config,
            outside.clone(),
            outside.clone(),
            outside.clone(),
            outside.clone(),
            outside.clone(),
        );

        let lead = TaskOrigin {
            origin: "lead",
            kind: "change",
            correlation: None,
        };
        let spec = TaskSpec {
            title: "Fix the app".into(),
            objective: "Fix it".into(),
            ..TaskSpec::default()
        };
        let conn = controller.conn();
        let task = tasks::create(conn, &bot.id, &spec, &[], lead, &bot.limits).unwrap();
        for (from, to) in [
            (TaskState::Queued, TaskState::Provisioning),
            (TaskState::Provisioning, TaskState::Reviewing),
            (TaskState::Reviewing, TaskState::Publishing),
        ] {
            tasks::transition(conn, &task.id, from, to).unwrap();
        }
        let release = releases::NewRelease {
            bot_id: &bot.id,
            task_id: &task.id,
            delivery_mode: mode,
            target: "https://prod.example.com",
            base_commit: &base,
            source_commit: &source,
            evidence: serde_json::json!({}),
        };
        let release = releases::create_or_get(conn, &release).unwrap().id;
        Self {
            project,
            _data: data,
            outside,
            source,
            release,
            task: task.id,
            controller,
        }
    }

    fn release(&self) -> Release {
        releases::get(self.controller.conn(), &self.release).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        git(self.project.path(), args)
    }

    fn approve(&mut self) {
        let open = inbox::list(self.controller.conn(), None, true).unwrap();
        assert_eq!(open.len(), 1, "{open:?}");
        let yes = Answer {
            decision: Decision::Approve,
            text: String::new(),
            snooze_until_ms: None,
        };
        commands::answer(self.controller.conn_mut(), &open[0].id, &yes).unwrap();
    }
}

#[test]
fn a_release_waits_for_a_change_in_the_checkout_and_goes_on_after_an_approval() {
    let mut bench = Bench::new(DeliveryMode::AutoDeploy);
    let app = bench.project.path().join("app.js");
    std::fs::write(&app, "mine\n").unwrap();
    bench.controller.tick_at(10_000).unwrap();
    assert_eq!(bench.release().state, ReleaseState::Promoting);

    // It can be in the way more than once.
    for now in [12_000, 14_000] {
        bench.controller.tick_at(now).unwrap();
        let release = bench.release();
        assert_eq!(release.state, ReleaseState::AwaitingPromote);
        let open = inbox::list(bench.controller.conn(), None, true).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].kind, "promote_release");
        assert!(open[0].title.starts_with("Release waits"), "{open:?}");
        assert!(open[0].why.contains("not committed"), "{}", open[0].why);
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "mine\n");
        assert!(bench.outside.promoted.lock().unwrap().is_empty());
        bench.approve();
    }

    bench.git(&["stash", "-q"]);
    bench.controller.tick_at(16_000).unwrap();
    assert_eq!(bench.release().state, ReleaseState::Live);
    let task = tasks::get(bench.controller.conn(), &bench.task).unwrap();
    assert_eq!(task.state, TaskState::Succeeded);
    assert_eq!(*bench.outside.staged.lock().unwrap(), 1, "the same build");
    assert_eq!(*bench.outside.promoted.lock().unwrap(), ["dpl_1"]);
    assert_eq!(bench.git(&["rev-parse", "main"]), bench.source);
    assert_eq!(bench.git(&["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(&app).unwrap(), "fixed\n");
    let told = bench.outside.told.lock().unwrap();
    let waits = told.iter().filter(|kind| *kind == "release_waiting");
    assert_eq!(waits.count(), 2, "{told:?}");
}

#[test]
fn a_commit_on_the_base_branch_ends_a_release_that_waited() {
    let mut bench = Bench::new(DeliveryMode::AutoDeploy);
    std::fs::write(bench.project.path().join("app.js"), "mine\n").unwrap();
    bench.controller.tick_at(10_000).unwrap();
    bench.controller.tick_at(12_000).unwrap();
    assert_eq!(bench.release().state, ReleaseState::AwaitingPromote);

    bench.git(&["commit", "-q", "-a", "-m", "mine"]);
    let mine = bench.git(&["rev-parse", "main"]);
    bench.approve();
    bench.controller.tick_at(14_000).unwrap();

    let release = bench.release();
    assert_eq!(release.state, ReleaseState::Failed);
    let failure = release.failure.unwrap();
    assert!(failure.contains("nothing was pushed"), "{failure}");
    assert_eq!(bench.git(&["rev-parse", "main"]), mine);
    assert!(bench.outside.promoted.lock().unwrap().is_empty());
}

#[test]
fn a_release_whose_folder_is_gone_still_moves_the_base_branch() {
    let mut bench = Bench::new(DeliveryMode::AutoDeploy);
    bench.controller.tick_at(10_000).unwrap();
    assert_eq!(bench.release().state, ReleaseState::Promoting);
    let project = bench.project.path().canonicalize().unwrap();
    let listed = bench.git(&["worktree", "list", "--porcelain"]);
    let folders = listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "));
    let folders: Vec<_> = folders.map(Path::new).filter(|it| *it != project).collect();
    assert_eq!(folders.len(), 1, "{listed}");
    std::fs::remove_dir_all(folders[0]).unwrap();

    bench.controller.tick_at(12_000).unwrap();

    assert_eq!(bench.release().state, ReleaseState::Live);
    assert_eq!(bench.git(&["rev-parse", "main"]), bench.source);
    assert_eq!(*bench.outside.promoted.lock().unwrap(), ["dpl_1"]);
}
