//! End-to-end integration tests for the Recodeing cloud workflow:
//! - `orbd` worker backend with real USD metering, Portal preview URL, and verified diff ingestion
//! - 3-tier no-PR Release Controller (`AutoDeploy`, 1-tap `StagedPromote`, `protected_globs` -> `PrOnly`)
//! - Base-branch move re-verification invariant (never ships unverified combined code)
//! - Ownership-checked automatic rollback on live health failure
//! - Deduplicated push notifications

use recode_bots::backend::{
    BackendOutcome, BackendStatus, Submission, WorkerBackend, WorkerRequest,
};
use recode_bots::cloud_model::{
    CloudConfig, DeliveryConfig, DeliveryMode, DeployAdapterKind, Notification, NotifyConfig,
    NotifyFormat, OrbdConfig, ReleaseState, WorkerBackendKind,
};
use recode_bots::commands::{self, Answer, Decision};
use recode_bots::controller::{Config, Controller};
use recode_bots::db::open_in_memory;
use recode_bots::deploy::{
    DeployAdapter, HealthChecker, HealthResult, PromoteResult, StageRequest, StageResult,
};
use recode_bots::error::Result;
use recode_bots::github::{GitHub, Issue, PrRequest, PullRequest};
use recode_bots::model::{Bot, BotModel, NewBot, Run, Task, TaskSpec, TaskState};
use recode_bots::notify::NotifyTransport;
use recode_bots::store::tasks::TaskOrigin;
use recode_bots::store::{bots, inbox, releases, tasks};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

struct NoopGitHub;
impl GitHub for NoopGitHub {
    fn push(&self, _project: &Path, _worktree: &Path, _branch: &str) -> Result<()> {
        Ok(())
    }
    fn create_pr(&self, _repo: &str, pr: &PrRequest) -> Result<PullRequest> {
        Ok(PullRequest {
            number: 1,
            url: "https://github.com/acme/app/pull/1".into(),
            state: "open".into(),
            head: pr.head.clone(),
        })
    }
    fn find_pr(&self, _repo: &str, _branch: &str) -> Result<Option<PullRequest>> {
        Ok(None)
    }
    fn list_issues(&self, _repo: &str, _label: &str) -> Result<Vec<Issue>> {
        Ok(Vec::new())
    }
}

struct ScriptedOrbd {
    polls_before_done: Mutex<u32>,
    diff: String,
    cost_micro_usd: i64,
    preview_url: String,
    submissions: Mutex<Vec<String>>,
}

impl WorkerBackend for ScriptedOrbd {
    fn submit(&self, req: &WorkerRequest) -> Result<Submission> {
        self.submissions
            .lock()
            .unwrap()
            .push(req.submission_key.clone());
        Ok(Submission {
            external_id: "orbd_run_42".into(),
            reattached: false,
            preview_url: Some(self.preview_url.clone()),
        })
    }

    fn poll(&self, _run: &Run, _bot: &Bot) -> Result<BackendStatus> {
        let mut left = self.polls_before_done.lock().unwrap();
        if *left > 0 {
            *left -= 1;
            return Ok(BackendStatus::Running {
                cost_micro_usd: Some(self.cost_micro_usd / 2),
                preview_url: Some(self.preview_url.clone()),
                note: Some("running tests".into()),
            });
        }
        Ok(BackendStatus::Finished {
            ok: true,
            state: "Completed".into(),
            reason: Some("all checks passed".into()),
            turns: Some(3),
            prompt_tokens: Some(900),
            completion_tokens: Some(250),
            cost_micro_usd: Some(self.cost_micro_usd),
            receipt_path: None,
        })
    }

    fn cancel(&self, _run: &Run, _bot: &Bot) -> Result<()> {
        Ok(())
    }

    fn collect(&self, _run: &Run, _bot: &Bot, _task: &Task) -> Result<BackendOutcome> {
        Ok(BackendOutcome {
            ok: true,
            summary: "Fixed header styling and verified in orbd".into(),
            diff: Some(self.diff.clone()),
            checks_passed: Some(true),
            cost_micro_usd: Some(self.cost_micro_usd),
            used_requests: Some(3),
            usage: serde_json::json!({"cost_micro_usd": self.cost_micro_usd}),
            preview_url: Some(self.preview_url.clone()),
            receipt_json: Some("{\"verified\":true}".into()),
            error: None,
        })
    }
}

struct FakeDeployer {
    deployment_id: String,
    previous_id: Option<String>,
    current_live: Mutex<Option<String>>,
    staged_calls: Mutex<u32>,
    promoted: Mutex<Vec<String>>,
    rolled_back: Mutex<Vec<String>>,
}

impl DeployAdapter for FakeDeployer {
    fn stage(&self, _req: &StageRequest) -> Result<StageResult> {
        *self.staged_calls.lock().unwrap() += 1;
        Ok(StageResult {
            deployment_id: self.deployment_id.clone(),
            staged_url: format!("https://{}.vercel.app", self.deployment_id),
            previous_deployment_id: self.previous_id.clone(),
        })
    }

    fn promote(&self, deployment_id: &str, config: &DeliveryConfig) -> Result<PromoteResult> {
        self.promoted.lock().unwrap().push(deployment_id.to_owned());
        *self.current_live.lock().unwrap() = Some(deployment_id.to_owned());
        Ok(PromoteResult {
            production_url: config
                .production_url
                .clone()
                .unwrap_or_else(|| "https://prod.example.com".into()),
        })
    }

    fn current_live(&self, _config: &DeliveryConfig) -> Result<Option<String>> {
        Ok(self.current_live.lock().unwrap().clone())
    }

    fn rollback(&self, previous_deployment_id: &str, _config: &DeliveryConfig) -> Result<()> {
        self.rolled_back
            .lock()
            .unwrap()
            .push(previous_deployment_id.to_owned());
        *self.current_live.lock().unwrap() = Some(previous_deployment_id.to_owned());
        Ok(())
    }
}

struct FakeHealth {
    staged_ok: bool,
    live_ok: Mutex<bool>,
}

impl HealthChecker for FakeHealth {
    fn check(&self, base_url: &str, path: &str, _expect: Option<&str>) -> HealthResult {
        let is_staged = base_url.contains("vercel.app");
        let ok = if is_staged {
            self.staged_ok
        } else {
            *self.live_ok.lock().unwrap()
        };
        HealthResult {
            url: format!("{base_url}{path}"),
            ok,
            status_code: Some(if ok { 200 } else { 500 }),
            detail: if ok {
                "HTTP 200 healthy".into()
            } else {
                "HTTP 500 error".into()
            },
        }
    }
}

#[derive(Default)]
struct RecordingNotifier {
    sent: Mutex<Vec<(String, String)>>,
}

impl NotifyTransport for RecordingNotifier {
    fn send(&self, _cfg: &NotifyConfig, n: &Notification) -> Result<()> {
        self.sent
            .lock()
            .unwrap()
            .push((n.event_kind.clone(), n.title.clone()));
        Ok(())
    }
}

const LEAD: TaskOrigin<'static> = TaskOrigin {
    origin: "lead",
    kind: "change",
    correlation: None,
};

fn init_git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let st = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::create_dir_all(dir.path().join("solana")).unwrap();
    std::fs::write(dir.path().join("src/Header.tsx"), "export const v = 1;\n").unwrap();
    std::fs::write(dir.path().join("solana/swap.rs"), "pub fn swap() {}\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "--no-gpg-sign", "-m", "initial"]);
    dir
}

fn make_bot(repo: &Path, mode: DeliveryMode, protected: &[&str], verify_cmd: &str) -> NewBot {
    NewBot {
        name: "Shipper".into(),
        responsibility: "Ship clean changes".into(),
        project_path: repo.display().to_string(),
        repos: vec!["acme/app".into()],
        verify_command: verify_cmd.into(),
        model: BotModel {
            model: Some("anthropic/claude-sonnet-4".into()),
            ..BotModel::default()
        },
        cloud: Some(CloudConfig {
            backend: WorkerBackendKind::Orbd,
            orbd: OrbdConfig {
                max_micro_usd_per_task: Some(2_000_000),
                max_micro_usd_per_day: Some(10_000_000),
                ..OrbdConfig::default()
            },
            delivery: DeliveryConfig {
                mode,
                adapter: DeployAdapterKind::Vercel,
                production_url: Some("https://prod.example.com".into()),
                health_path: Some("/api/health".into()),
                auto_rollback: true,
                protected_globs: protected.iter().map(|s| (*s).to_owned()).collect(),
                ..DeliveryConfig::default()
            },
            notify: NotifyConfig {
                url_env: Some("RECODE_TEST_NOTIFY_URL".into()),
                format: NotifyFormat::Ntfy,
                dashboard_url: Some("https://box.tail.ts.net".into()),
                ..NotifyConfig::default()
            },
        }),
        ..NewBot::default()
    }
}

#[test]
fn orbd_worker_to_auto_deploy_live_and_push_alert() {
    let repo = init_git_repo();
    let data = tempfile::tempdir().unwrap();
    let conn = open_in_memory().unwrap();
    let bot = bots::create(
        &conn,
        &make_bot(
            repo.path(),
            DeliveryMode::AutoDeploy,
            &["solana/**"],
            "true",
        ),
    )
    .unwrap();

    let diff = "diff --git a/src/Header.tsx b/src/Header.tsx\n\
                --- a/src/Header.tsx\n\
                +++ b/src/Header.tsx\n\
                @@ -1 +1 @@\n\
                -export const v = 1;\n\
                +export const v = 2;\n";
    let orbd = Arc::new(ScriptedOrbd {
        polls_before_done: Mutex::new(1),
        diff: diff.into(),
        cost_micro_usd: 42_500,
        preview_url: "https://box.tail.ts.net:7900/p/live1".into(),
        submissions: Mutex::new(Vec::new()),
    });
    let deployer = Arc::new(FakeDeployer {
        deployment_id: "dpl_new_1".into(),
        previous_id: Some("dpl_prev_0".into()),
        current_live: Mutex::new(Some("dpl_prev_0".into())),
        staged_calls: Mutex::new(0),
        promoted: Mutex::new(Vec::new()),
        rolled_back: Mutex::new(Vec::new()),
    });
    let health = Arc::new(FakeHealth {
        staged_ok: true,
        live_ok: Mutex::new(true),
    });
    let notifier = Arc::new(RecordingNotifier::default());

    let cfg = Config::new(
        data.path().to_path_buf(),
        repo.path().join("unused-bin"),
        recode_bots::agent::Isolation::WorktreeOnly,
    );
    let mut ctl = Controller::with_cloud(
        conn,
        cfg,
        Arc::new(NoopGitHub),
        orbd.clone(),
        deployer.clone(),
        health,
        notifier.clone(),
    );

    let task = tasks::create(
        ctl.conn(),
        &bot.id,
        &TaskSpec {
            key: Some("hdr-fix".into()),
            title: "Bump header version".into(),
            objective: "Change v=1 to v=2".into(),
            write_scope: vec!["src/**".into()],
            ..Default::default()
        },
        &[],
        LEAD,
        &bot.limits,
    )
    .unwrap();

    // Tick 1: dispatches to OrbdBackend with deterministic submission key.
    ctl.tick_at(10_000).unwrap();
    assert_eq!(orbd.submissions.lock().unwrap().len(), 1);
    assert!(orbd.submissions.lock().unwrap()[0].contains(&task.id));
    assert_eq!(
        tasks::get(ctl.conn(), &task.id).unwrap().state,
        TaskState::Running
    );

    // Tick 2: polls running (updates live cost + preview URL).
    ctl.tick_at(12_000).unwrap();
    assert_eq!(
        tasks::get(ctl.conn(), &task.id).unwrap().state,
        TaskState::Running
    );

    // Tick 3: finishes orbd worker, applies verified diff onto worktree branch -> Reviewing.
    ctl.tick_at(14_000).unwrap();
    let reviewed = tasks::get(ctl.conn(), &task.id).unwrap();
    assert_eq!(reviewed.state, TaskState::Reviewing);
    assert!(reviewed.outcomes.patch_prepared);
    assert_eq!(reviewed.outcomes.checks_passed, Some(true));
    assert_eq!(reviewed.outcomes.cost_micro_usd, Some(42_500));
    assert_eq!(
        reviewed.outcomes.preview_url.as_deref(),
        Some("https://box.tail.ts.net:7900/p/live1")
    );
    assert_eq!(reviewed.changed_files, vec!["src/Header.tsx".to_owned()]);

    // Enqueue release as AutoDeploy (simulating lead acceptance).
    let rel = releases::create_or_get(
        ctl.conn(),
        &releases::NewRelease {
            bot_id: &bot.id,
            task_id: &task.id,
            delivery_mode: DeliveryMode::AutoDeploy,
            target: "https://prod.example.com",
            base_commit: reviewed.base_commit.as_deref().unwrap(),
            source_commit: reviewed.head_commit.as_deref().unwrap(),
            evidence: serde_json::json!({}),
        },
    )
    .unwrap();
    tasks::transition(
        ctl.conn(),
        &task.id,
        TaskState::Reviewing,
        TaskState::Publishing,
    )
    .unwrap();

    // Tick 4: integrates + stages + staged health passes -> Promoting.
    ctl.tick_at(16_000).unwrap();
    assert_eq!(
        releases::get(ctl.conn(), &rel.id).unwrap().state,
        ReleaseState::Promoting
    );

    // Tick 5: promotes + live health passes -> Live + Succeeded + push notification!
    ctl.tick_at(18_000).unwrap();
    let final_rel = releases::get(ctl.conn(), &rel.id).unwrap();
    let final_task = tasks::get(ctl.conn(), &task.id).unwrap();
    assert_eq!(final_rel.state, ReleaseState::Live);
    assert_eq!(final_task.state, TaskState::Succeeded);
    assert_eq!(
        final_task.outcomes.production_url.as_deref(),
        Some("https://prod.example.com")
    );
    assert_eq!(deployer.promoted.lock().unwrap().as_slice(), &["dpl_new_1"]);
    assert!(
        notifier
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, _)| kind == "release_live")
    );
}

#[test]
fn staged_promote_one_tap_and_ownership_checked_rollback() {
    let repo = init_git_repo();
    let data = tempfile::tempdir().unwrap();
    let conn = open_in_memory().unwrap();
    let bot = bots::create(
        &conn,
        &make_bot(
            repo.path(),
            DeliveryMode::StagedPromote,
            &["solana/**"],
            "true",
        ),
    )
    .unwrap();

    let diff = "diff --git a/src/Header.tsx b/src/Header.tsx\n\
                --- a/src/Header.tsx\n\
                +++ b/src/Header.tsx\n\
                @@ -1 +1 @@\n\
                -export const v = 1;\n\
                +export const v = 3;\n";
    let orbd = Arc::new(ScriptedOrbd {
        polls_before_done: Mutex::new(0),
        diff: diff.into(),
        cost_micro_usd: 15_000,
        preview_url: "https://box.tail.ts.net:7900/p/s2".into(),
        submissions: Mutex::new(Vec::new()),
    });
    let deployer = Arc::new(FakeDeployer {
        deployment_id: "dpl_bad_2".into(),
        previous_id: Some("dpl_good_1".into()),
        current_live: Mutex::new(Some("dpl_good_1".into())),
        staged_calls: Mutex::new(0),
        promoted: Mutex::new(Vec::new()),
        rolled_back: Mutex::new(Vec::new()),
    });
    let health = Arc::new(FakeHealth {
        staged_ok: true,
        // Live health will FAIL after promote -> must trigger automatic rollback!
        live_ok: Mutex::new(false),
    });
    let notifier = Arc::new(RecordingNotifier::default());

    let cfg = Config::new(
        data.path().to_path_buf(),
        repo.path().join("unused-bin"),
        recode_bots::agent::Isolation::WorktreeOnly,
    );
    let mut ctl = Controller::with_cloud(
        conn,
        cfg,
        Arc::new(NoopGitHub),
        orbd,
        deployer.clone(),
        health,
        notifier.clone(),
    );

    let task = tasks::create(
        ctl.conn(),
        &bot.id,
        &TaskSpec {
            title: "Risky release".into(),
            objective: "Update header".into(),
            ..Default::default()
        },
        &[],
        LEAD,
        &bot.limits,
    )
    .unwrap();

    // Dispatch + finish worker.
    ctl.tick_at(10_000).unwrap();
    ctl.tick_at(12_000).unwrap();
    let ready = tasks::get(ctl.conn(), &task.id).unwrap();
    assert_eq!(ready.state, TaskState::Reviewing);

    let rel = releases::create_or_get(
        ctl.conn(),
        &releases::NewRelease {
            bot_id: &bot.id,
            task_id: &task.id,
            delivery_mode: DeliveryMode::StagedPromote,
            target: "https://prod.example.com",
            base_commit: ready.base_commit.as_deref().unwrap(),
            source_commit: ready.head_commit.as_deref().unwrap(),
            evidence: serde_json::json!({}),
        },
    )
    .unwrap();
    tasks::transition(
        ctl.conn(),
        &task.id,
        TaskState::Reviewing,
        TaskState::Publishing,
    )
    .unwrap();

    // Tick: stages and stops at AwaitingPromote with a hash-bound Needs-you item & push alert!
    ctl.tick_at(14_000).unwrap();
    let staged_rel = releases::get(ctl.conn(), &rel.id).unwrap();
    assert_eq!(staged_rel.state, ReleaseState::AwaitingPromote);
    let open_items = inbox::list(ctl.conn(), Some(&bot.id), false).unwrap();
    assert_eq!(open_items.len(), 1);
    assert_eq!(open_items[0].kind, "promote_release");
    assert!(
        notifier
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, _)| kind == "release_staged")
    );

    // User taps "Approve" on their phone!
    commands::answer(
        ctl.conn_mut(),
        &open_items[0].id,
        &Answer {
            decision: Decision::Approve,
            text: String::new(),
            snooze_until_ms: None,
        },
    )
    .unwrap();
    assert_eq!(
        releases::get(ctl.conn(), &rel.id).unwrap().state,
        ReleaseState::Promoting
    );

    // Tick: promotes -> live health fails -> ownership matches `dpl_bad_2` -> rolls back to `dpl_good_1`!
    ctl.tick_at(16_000).unwrap();
    let rolled = releases::get(ctl.conn(), &rel.id).unwrap();
    assert_eq!(rolled.state, ReleaseState::RolledBack);
    assert_eq!(
        deployer.rolled_back.lock().unwrap().as_slice(),
        &["dpl_good_1"]
    );
    assert_eq!(
        tasks::get(ctl.conn(), &task.id).unwrap().state,
        TaskState::Blocked
    );
    assert!(
        notifier
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, _)| kind == "release_rolled_back")
    );
}

#[test]
fn base_branch_move_triggers_reverify_and_blocks_staging_on_failure() {
    let repo = init_git_repo();
    let data = tempfile::tempdir().unwrap();
    let conn = open_in_memory().unwrap();
    // Verification fails when `FAIL_REVERIFY` exists on main!
    let bot = bots::create(
        &conn,
        &make_bot(
            repo.path(),
            DeliveryMode::AutoDeploy,
            &[],
            "test ! -f FAIL_REVERIFY",
        ),
    )
    .unwrap();

    let diff = "diff --git a/src/Header.tsx b/src/Header.tsx\n\
                --- a/src/Header.tsx\n\
                +++ b/src/Header.tsx\n\
                @@ -1 +1 @@\n\
                -export const v = 1;\n\
                +export const v = 4;\n";
    let orbd = Arc::new(ScriptedOrbd {
        polls_before_done: Mutex::new(0),
        diff: diff.into(),
        cost_micro_usd: 10_000,
        preview_url: "https://box.tail.ts.net:7900/p/s3".into(),
        submissions: Mutex::new(Vec::new()),
    });
    let deployer = Arc::new(FakeDeployer {
        deployment_id: "dpl_never".into(),
        previous_id: None,
        current_live: Mutex::new(None),
        staged_calls: Mutex::new(0),
        promoted: Mutex::new(Vec::new()),
        rolled_back: Mutex::new(Vec::new()),
    });
    let health = Arc::new(FakeHealth {
        staged_ok: true,
        live_ok: Mutex::new(true),
    });
    let notifier = Arc::new(RecordingNotifier::default());

    let cfg = Config::new(
        data.path().to_path_buf(),
        repo.path().join("unused-bin"),
        recode_bots::agent::Isolation::WorktreeOnly,
    );
    let mut ctl = Controller::with_cloud(
        conn,
        cfg,
        Arc::new(NoopGitHub),
        orbd,
        deployer.clone(),
        health,
        notifier,
    );

    let task = tasks::create(
        ctl.conn(),
        &bot.id,
        &TaskSpec {
            title: "Move with stale base".into(),
            objective: "Change v".into(),
            ..Default::default()
        },
        &[],
        LEAD,
        &bot.limits,
    )
    .unwrap();

    ctl.tick_at(10_000).unwrap();
    ctl.tick_at(12_000).unwrap();
    let ready = tasks::get(ctl.conn(), &task.id).unwrap();

    // Advance `main` with a commit that breaks verification when combined!
    std::fs::write(repo.path().join("FAIL_REVERIFY"), "boom\n").unwrap();
    let st = Command::new("git")
        .args(["add", "-A"])
        .current_dir(repo.path())
        .status()
        .unwrap();
    assert!(st.success());
    let st = Command::new("git")
        .args([
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "concurrent main move",
        ])
        .current_dir(repo.path())
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .unwrap();
    assert!(st.success());

    let rel = releases::create_or_get(
        ctl.conn(),
        &releases::NewRelease {
            bot_id: &bot.id,
            task_id: &task.id,
            delivery_mode: DeliveryMode::AutoDeploy,
            target: "https://prod.example.com",
            base_commit: ready.base_commit.as_deref().unwrap(),
            source_commit: ready.head_commit.as_deref().unwrap(),
            evidence: serde_json::json!({}),
        },
    )
    .unwrap();
    tasks::transition(
        ctl.conn(),
        &task.id,
        TaskState::Reviewing,
        TaskState::Publishing,
    )
    .unwrap();

    // Tick: integrates onto moved main, re-runs verify_command -> FAILS -> never calls stage()!
    ctl.tick_at(14_000).unwrap();
    assert_eq!(
        releases::get(ctl.conn(), &rel.id).unwrap().state,
        ReleaseState::Failed
    );
    assert_eq!(*deployer.staged_calls.lock().unwrap(), 0);
}

#[test]
fn a_release_with_a_key_in_it_is_not_uploaded() {
    let repo = init_git_repo();
    let data = tempfile::tempdir().unwrap();
    let conn = open_in_memory().unwrap();
    let bot = make_bot(repo.path(), DeliveryMode::AutoDeploy, &[], "");
    let bot = bots::create(&conn, &bot).unwrap();
    let key = format!("sk-ant-api03-{}", "A".repeat(48));
    let run = |args: &[&str]| {
        let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        let mut git = Command::new("git");
        git.args(who).args(args).current_dir(repo.path());
        let out = git.output().unwrap();
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let base = run(&["rev-parse", "HEAD"]);
    std::fs::write(repo.path().join("app.js"), format!("start('{key}')\n")).unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "--no-gpg-sign", "-m", "start"]);
    let source = run(&["rev-parse", "HEAD"]);
    run(&["reset", "-q", "--hard", &base]);

    let deployer = Arc::new(FakeDeployer {
        deployment_id: "dpl_never".into(),
        previous_id: None,
        current_live: Mutex::new(None),
        staged_calls: Mutex::new(0),
        promoted: Mutex::new(Vec::new()),
        rolled_back: Mutex::new(Vec::new()),
    });
    let mut ctl = Controller::with_cloud(
        conn,
        Config::new(
            data.path().to_path_buf(),
            repo.path().join("unused-bin"),
            recode_bots::agent::Isolation::WorktreeOnly,
        ),
        Arc::new(NoopGitHub),
        Arc::new(ScriptedOrbd {
            polls_before_done: Mutex::new(0),
            diff: String::new(),
            cost_micro_usd: 0,
            preview_url: String::new(),
            submissions: Mutex::new(Vec::new()),
        }),
        deployer.clone(),
        Arc::new(FakeHealth {
            staged_ok: true,
            live_ok: Mutex::new(true),
        }),
        Arc::new(RecordingNotifier::default()),
    );
    let spec = TaskSpec {
        title: "Start the app".into(),
        objective: "Start it".into(),
        ..Default::default()
    };
    let task = tasks::create(ctl.conn(), &bot.id, &spec, &[], LEAD, &bot.limits).unwrap();
    for (from, to) in [
        (TaskState::Queued, TaskState::Provisioning),
        (TaskState::Provisioning, TaskState::Reviewing),
        (TaskState::Reviewing, TaskState::Publishing),
    ] {
        tasks::transition(ctl.conn(), &task.id, from, to).unwrap();
    }
    let release = releases::NewRelease {
        bot_id: &bot.id,
        task_id: &task.id,
        delivery_mode: DeliveryMode::AutoDeploy,
        target: "https://prod.example.com",
        base_commit: &base,
        source_commit: &source,
        evidence: serde_json::json!({}),
    };
    let release = releases::create_or_get(ctl.conn(), &release).unwrap();

    ctl.tick_at(10_000).unwrap();
    let release = releases::get(ctl.conn(), &release.id).unwrap();
    assert_eq!(release.state, ReleaseState::Failed);
    let error = release.failure.unwrap();
    assert!(error.starts_with("nothing was uploaded"), "{error}");
    assert!(error.contains("app.js") && !error.contains(&key), "{error}");
    assert_eq!(*deployer.staged_calls.lock().unwrap(), 0);
}
