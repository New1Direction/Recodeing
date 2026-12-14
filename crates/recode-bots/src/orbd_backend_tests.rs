use super::*;
use crate::cloud_model::{CloudConfig, OrbdConfig, WorkerBackendKind};
use crate::model::{BotLimits, BotModel, BotPolicy, BotState, Outcomes, TaskState};
use std::sync::Mutex;

struct FakeOrbdExec {
    calls: Mutex<Vec<Vec<String>>>,
    existing_list: String,
}

impl OrbdExec for FakeOrbdExec {
    fn run(&self, _home: &Path, args: &[String]) -> Result<String> {
        self.calls.lock().unwrap().push(args.to_vec());
        match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            ["agent", "list"] => Ok(self.existing_list.clone()),
            ["create", ..] => Ok("created".into()),
            ["agent", "start", ..] => Ok("run_orbd_99\n".into()),
            ["agent", "status", id] => Ok(serde_json::json!({
                "run": id,
                "orb": "rbot-bot1-task1",
                "state": "Completed",
                "reason": "verified",
                "usage": {
                    "turns": 4,
                    "prompt_tokens": 1200,
                    "completion_tokens": 300,
                    "cost_usd": 0.0425
                },
                "receipt": null
            })
            .to_string()),
            ["agent", "diff", _] => Ok(
                "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-old\n+new\n"
                    .into(),
            ),
            ["agent", "receipt", _] => Ok("{\"verified\":true}".into()),
            ["portal", "url", ..] => Ok("https://box.tail.ts.net:7900/p/abc123\n".into()),
            ["agent", "cancel", _] => Ok("cancelled".into()),
            other => Err(BotsError::Process(format!("unexpected args: {other:?}"))),
        }
    }
}

fn sample_req(dir: &Path) -> WorkerRequest {
    let bot = Bot {
        id: "bot_1".into(),
        name: "CloudBot".into(),
        description: String::new(),
        owner: "local".into(),
        responsibility: "ship".into(),
        project_path: dir.display().to_string(),
        repos: vec!["acme/app".into()],
        instructions: String::new(),
        success_criteria: String::new(),
        verify_command: "cargo test".into(),
        base_branch: "main".into(),
        model: BotModel {
            model: Some("anthropic/claude-sonnet-4".into()),
            ..BotModel::default()
        },
        policy: BotPolicy::default(),
        limits: BotLimits::default(),
        cloud: CloudConfig {
            backend: WorkerBackendKind::Orbd,
            orbd: OrbdConfig {
                home: Some(dir.display().to_string()),
                max_micro_usd_per_task: Some(1_500_000),
                allow_egress: vec!["registry.npmjs.org".into()],
                portal_service: Some("web".into()),
                portal_base_url: Some("https://box.tail.ts.net:7900".into()),
                ..OrbdConfig::default()
            },
            ..CloudConfig::default()
        },
        state: BotState::Active,
        lead_cursor: 0,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let task = Task {
        id: "task_1".into(),
        bot_id: "bot_1".into(),
        key: None,
        kind: "change".into(),
        mode: "change".into(),
        origin: "lead".into(),
        title: "Fix header".into(),
        objective: "Update README".into(),
        acceptance: Vec::new(),
        context: String::new(),
        evidence: Vec::new(),
        write_scope: vec!["README.md".into()],
        depends_on: Vec::new(),
        inputs: Vec::new(),
        state: TaskState::Provisioning,
        outcomes: Outcomes::default(),
        base_commit: Some("abc123".into()),
        branch: Some("recode-bot/bot_1/task_1".into()),
        head_commit: None,
        patch_sha256: None,
        changed_files: Vec::new(),
        attempt: 1,
        max_attempts: 2,
        max_requests: 10,
        max_runtime_ms: 300_000,
        next_attempt_at_ms: None,
        failure: None,
        correlation: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    WorkerRequest {
        submission_key: "rbot:bot_1:task_1:a1".into(),
        bot,
        task,
        prompt: "Update README".into(),
        base_commit: "abc123".into(),
        branch: "recode-bot/bot_1/task_1".into(),
        worktree: dir.to_path_buf(),
        run_dir: dir.to_path_buf(),
    }
}

#[test]
fn submit_reattaches_when_submission_key_already_exists() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeOrbdExec {
        calls: Mutex::new(Vec::new()),
        existing_list: serde_json::json!([
            {"id": "run_existing_77", "root_goal_id": "rbot:bot_1:task_1:a1"}
        ])
        .to_string(),
    });
    let backend = OrbdBackend::new(fake.clone());
    let req = sample_req(dir.path());
    let sub = backend.submit(&req).unwrap();
    assert_eq!(sub.external_id, "run_existing_77");
    assert!(sub.reattached);
    assert_eq!(
        sub.preview_url.as_deref(),
        Some("https://box.tail.ts.net:7900/p/abc123")
    );
    let calls = fake.calls.lock().unwrap();
    assert!(
        !calls
            .iter()
            .any(|c| c.get(1).map(String::as_str) == Some("start"))
    );
}

#[test]
fn submit_poll_and_collect_extracts_cost_diff_and_portal() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeOrbdExec {
        calls: Mutex::new(Vec::new()),
        existing_list: "[]".into(),
    });
    let backend = OrbdBackend::new(fake);
    let req = sample_req(dir.path());
    let sub = backend.submit(&req).unwrap();
    assert_eq!(sub.external_id, "run_orbd_99");
    assert!(!sub.reattached);

    let run = Run {
        id: "run_worker_1".into(),
        bot_id: req.bot.id.clone(),
        task_id: Some(req.task.id.clone()),
        kind: "worker".into(),
        attempt: 1,
        dir: dir.path().display().to_string(),
        pid: None,
        state: "running".into(),
        exit_code: None,
        epoch: 1,
        cursor: 0,
        reserved_requests: 10,
        used_requests: None,
        usage: serde_json::json!({}),
        deadline_at_ms: 0,
        started_at_ms: 0,
        heartbeat_at_ms: 0,
        ended_at_ms: None,
        note: None,
        backend: "orbd".into(),
        external_id: Some(sub.external_id),
        submission_key: Some(req.submission_key),
        cost_micro_usd: None,
        preview_url: sub.preview_url,
    };
    let outcome = backend.collect(&run, &req.bot, &req.task).unwrap();
    assert!(outcome.ok);
    assert_eq!(outcome.cost_micro_usd, Some(42_500));
    assert_eq!(outcome.checks_passed, Some(true));
    assert!(outcome.diff.unwrap().contains("+new"));
    assert_eq!(
        outcome.preview_url.as_deref(),
        Some("https://box.tail.ts.net:7900/p/abc123")
    );
}
