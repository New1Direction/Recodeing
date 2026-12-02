use async_trait::async_trait;
use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::swarm::{
    self, SwarmCheck, SwarmError, SwarmOptions, SwarmProviders, SwarmUpdate,
};
use recode_core::config::GateMode;
use recode_core::{CancellationToken, EventStream, LlmError, ModelCaps, ModelRequest, Provider};
use recode_llm::{MockError, MockProvider, MockStep};
use recode_store::{RunState, Store};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Barrier;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

struct RendezvousProvider {
    inner: MockProvider,
    barrier: Arc<Barrier>,
    first: AtomicBool,
}

#[async_trait]
impl Provider for RendezvousProvider {
    fn family(&self) -> &'static str {
        self.inner.family()
    }
    fn connection(&self) -> &str {
        self.inner.connection()
    }
    fn caps(&self, model: &str) -> ModelCaps {
        self.inner.caps(model)
    }
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        if self.first.swap(false, Ordering::SeqCst) {
            self.barrier.wait().await;
        }
        self.inner.stream(request, cancel).await
    }
}

fn options(parent: &Path, project: &Path, store: Option<Arc<Store>>) -> SwarmOptions {
    SwarmOptions {
        project: project.into(),
        home: parent.into(),
        workspace_parent: parent.into(),
        model: "model".into(),
        gate_mode: GateMode::Free,
        store,
        dirs: None,
        check: None,
        budget: None,
        review_repair: false,
        local_workers: false,
        cancel: None,
    }
}

fn mock(steps: Vec<MockStep>) -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps("mock", steps))
}

#[tokio::test]
async fn an_already_cancelled_swarm_does_not_create_a_snapshot_or_call_a_model() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let provider = mock(vec![]);
    let token = CancellationToken::new();
    token.cancel();
    let mut settings = options(temp.path(), &project, None);
    settings.cancel = Some(token);
    let result = swarm::run(
        settings,
        SwarmProviders::single(provider.clone()),
        "Inspect the project",
        |_| {},
    )
    .await;
    assert!(matches!(result, Err(SwarmError::CancelledBeforeStart)));
    assert!(provider.requests().is_empty());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn cancellation_after_snapshot_keeps_an_inspectable_workspace_without_model_calls() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let provider = mock(vec![]);
    let token = CancellationToken::new();
    let signal = token.clone();
    let mut settings = options(temp.path(), &project, None);
    settings.cancel = Some(token);
    let result = swarm::run(
        settings,
        SwarmProviders::single(provider.clone()),
        "Inspect the project",
        |event| {
            if matches!(event, SwarmUpdate::Workspace { .. }) {
                signal.cancel();
            }
        },
    )
    .await;
    let workspace = match result {
        Err(SwarmError::Cancelled { workspace }) => workspace,
        _ => panic!("an interrupted swarm did not retain its workspace"),
    };
    let journal = swarm::progress::inspect(&workspace).unwrap();
    assert!(!journal.complete);
    assert!(journal.records.is_empty());
    assert!(provider.requests().is_empty());
}

#[tokio::test]
async fn cancelling_parallel_investigators_keeps_their_phase_unknown_and_stops_the_builder() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "hello\n").unwrap();
    let investigator = mock(vec![MockStep::text("late").after_ms(10_000)]);
    let scout = mock(vec![MockStep::text("late").after_ms(10_000)]);
    let builder = mock(vec![]);
    let reviewer = mock(vec![]);
    let token = CancellationToken::new();
    let (signal_investigator, signal_scout, signal_token) =
        (investigator.clone(), scout.clone(), token.clone());
    let signal = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(3), async {
            while signal_investigator.request_count() == 0 || signal_scout.request_count() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        signal_token.cancel();
    });
    let mut settings = options(temp.path(), &project, None);
    settings.cancel = Some(token);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        swarm::run(
            settings,
            SwarmProviders {
                investigator: investigator.clone(),
                test_scout: scout.clone(),
                builder: builder.clone(),
                reviewer: reviewer.clone(),
            },
            "Inspect the project",
            |_| {},
        ),
    )
    .await
    .unwrap();
    signal.await.unwrap();
    let workspace = match result {
        Err(SwarmError::Cancelled { workspace }) => workspace,
        _ => panic!("an interrupted swarm did not report cancellation"),
    };
    let journal = swarm::progress::inspect(&workspace).unwrap();
    assert_eq!(journal.active, Some(swarm::progress::Phase::Investigation));
    assert!(!journal.complete);
    assert!(!workspace.join("summary.json").exists());
    assert_eq!(investigator.request_count(), 1);
    assert_eq!(scout.request_count(), 1);
    assert!(builder.requests().is_empty());
    assert!(reviewer.requests().is_empty());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn cancellation_at_the_check_boundary_does_not_start_the_check_or_reviewer() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let role = || mock(vec![MockStep::text("Finished.")]);
    let reviewer = mock(vec![]);
    let token = CancellationToken::new();
    let signal = token.clone();
    let mut settings = options(temp.path(), &project, None);
    settings.cancel = Some(token);
    settings.check = Some(SwarmCheck {
        command: "echo should-not-run".into(),
        launcher: None,
        timeout_ms: 1_000,
        vm: None,
    });
    let result = swarm::run(
        settings,
        SwarmProviders {
            investigator: role(),
            test_scout: role(),
            builder: role(),
            reviewer: reviewer.clone(),
        },
        "Inspect the project",
        |event| {
            if let SwarmUpdate::Phase("Running the requested check in a separate sandboxed copy") =
                event
            {
                signal.cancel();
            }
        },
    )
    .await;
    let workspace = match result {
        Err(SwarmError::Cancelled { workspace }) => workspace,
        _ => panic!("an interrupted swarm did not report cancellation"),
    };
    let journal = swarm::progress::inspect(&workspace).unwrap();
    assert!(!journal.complete);
    assert!(
        journal
            .records
            .iter()
            .all(|record| record.phase != swarm::progress::Phase::Check)
    );
    assert!(!workspace.join("check").exists());
    assert!(reviewer.requests().is_empty());
}

#[tokio::test]
async fn assembled_credentials_are_blocked_by_patch_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("file"), "safe").unwrap();
    let role = || mock(vec![MockStep::text("Done.")]);
    let builder = mock(vec![
        MockStep::tool("read_file", json!({"path":"file"})),
        MockStep::tool(
            "write_file",
            json!({"path":"file","content":format!("Y{}", "a".repeat(36))}),
        ),
        MockStep::tool(
            "patch",
            json!({"dry_run":true, "edits":[{"path":"file","old_text":"Y","new_text":"ghp_"}]}),
        ),
        MockStep::text("Done."),
    ]);
    let reviewer = mock(vec![MockStep::text("Reviewed.")]);
    let mut settings = options(temp.path(), &project, None);
    settings.check = Some(SwarmCheck {
        command: "true".into(),
        launcher: None,
        timeout_ms: 10_000,
        vm: None,
    });
    let report = swarm::run(
        settings,
        SwarmProviders {
            investigator: role(),
            test_scout: role(),
            builder,
            reviewer: reviewer.clone(),
        },
        "Update file",
        |_| {},
    )
    .await
    .unwrap();
    let fake_secret = format!("ghp_{}", "a".repeat(36));
    assert_eq!(report.builder.tool_errors, 1);
    assert_eq!(fs::read_to_string(project.join("file")).unwrap(), "safe");
    assert!(
        !fs::read_to_string(report.workspace.join("work/file"))
            .unwrap()
            .contains(&fake_secret)
    );
    assert!(
        !reviewer
            .requests()
            .iter()
            .any(|r| format!("{r:?}").contains(&fake_secret))
    );
}

#[tokio::test]
async fn swarm_builder_cannot_create_a_contextual_credential_store() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let role = || mock(vec![MockStep::text("Done.")]);
    let builder = mock(vec![
        MockStep::tool(
            "write_file",
            json!({"path":".docker/config.json","content":"short value"}),
        ),
        MockStep::text("Done."),
    ]);
    let report = swarm::run(
        options(temp.path(), &project, None),
        SwarmProviders {
            investigator: role(),
            test_scout: role(),
            builder,
            reviewer: role(),
        },
        "Update the project",
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(report.builder.tool_errors, 1);
    assert!(!report.workspace.join("work/.docker/config.json").exists());
    assert!(!project.join(".docker/config.json").exists());
}

#[tokio::test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
async fn cancelling_a_running_mock_vm_check_leaves_its_outcome_unknown() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "hello\n").unwrap();
    let started = temp.path().join("fake-vm-started");
    let finished = temp.path().join("fake-vm-finished");
    let quote = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    let qemu = temp.path().join("fake-qemu");
    let script = format!(
        "#!/bin/sh\nprintf started > {}\nsleep 10\nprintf finished > {}\n",
        quote(&started),
        quote(&finished)
    );
    fs::write(&qemu, &script).unwrap();
    fs::set_permissions(&qemu, fs::Permissions::from_mode(0o700)).unwrap();
    let dummy = temp.path().join("dummy-asset");
    fs::write(&dummy, b"test asset").unwrap();
    let asset = |path: &Path| json!({"path":path,"sha256":hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))});
    let config_path = temp.path().join("vm.json");
    fs::write(
        &config_path,
        json!({"format":"recode-vm@v1", "qemu":asset(&qemu), "kernel":asset(&dummy),
            "busybox":asset(&dummy), "bios":asset(&dummy), "linuxboot_dma":asset(&dummy),
            "kvmvapic":asset(&dummy), "library_dir":null})
        .to_string(),
    )
    .unwrap();
    let vm = Arc::new(recode_tools::VmConfig::from_file(&config_path).unwrap());
    let role = || mock(vec![MockStep::text("Finished.")]);
    let reviewer = mock(vec![]);
    let token = CancellationToken::new();
    let signal_token = token.clone();
    let signal_started = started.clone();
    let signal = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !signal_started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        signal_token.cancel();
    });
    let mut settings = options(temp.path(), &project, None);
    settings.cancel = Some(token);
    settings.check = Some(SwarmCheck {
        command: "never executed by this fake VM".into(),
        launcher: None,
        timeout_ms: 15_000,
        vm: Some(vm),
    });
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        swarm::run(
            settings,
            SwarmProviders {
                investigator: role(),
                test_scout: role(),
                builder: role(),
                reviewer: reviewer.clone(),
            },
            "Inspect the project",
            |_| {},
        ),
    )
    .await
    .unwrap();
    signal.await.unwrap();
    let workspace = match result {
        Err(SwarmError::Role { workspace, .. }) => workspace,
        _ => panic!("a cancelled mock VM check did not stop the swarm"),
    };
    let journal = swarm::progress::inspect(&workspace).unwrap();
    assert_eq!(journal.active, Some(swarm::progress::Phase::Check));
    assert!(!journal.complete);
    assert!(started.exists());
    assert!(!finished.exists());
    assert!(reviewer.requests().is_empty());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn swarm_roles_can_opt_in_to_local_batches_and_keep_failure_statuses() {
    use recode_core::paths::Dirs;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "hello\n").unwrap();
    let batch = || {
        MockStep::tool(
            "batch_read",
            json!({"calls":[
                {"id":"read", "worker":"local-a", "operation":{"type":"read_file", "path":"hello.txt"}},
                {"id":"absent", "worker":"missing", "operation":{"type":"list_files"}}
            ]}),
        )
    };
    let role = || mock(vec![batch(), MockStep::text("Inspected the snapshots.")]);
    let investigator = role();
    let scout = role();
    let builder = role();
    let reviewer = role();
    let providers = SwarmProviders {
        investigator: investigator.clone(),
        test_scout: scout.clone(),
        builder: builder.clone(),
        reviewer: reviewer.clone(),
    };
    let mut settings = options(temp.path(), &project, None);
    settings.local_workers = true;
    settings.dirs = Some(Dirs {
        home: temp.path().into(),
        config: temp.path().join("config"),
        data: temp.path().join("data"),
        cache: temp.path().join("cache"),
    });
    let report = swarm::run(settings, providers, "Inspect hello.txt", |_| {})
        .await
        .unwrap();
    for role in [
        &report.investigator,
        &report.test_scout,
        &report.builder,
        &report.reviewer,
    ] {
        assert_eq!(role.tool_errors, 1);
        assert_eq!(role.worker_statuses.len(), 2);
        assert!(role.worker_statuses[0].contains("read @ local-a: completed"));
        assert!(role.worker_statuses[1].contains("absent @ missing: not_dispatched"));
        assert_eq!(role.worker_statuses_omitted, 0);
    }
    let stored = swarm::progress::read_summary(&report.workspace)
        .unwrap()
        .unwrap();
    for role in [
        &stored.investigator,
        &stored.test_scout,
        &stored.builder,
        &stored.reviewer,
    ] {
        assert_eq!(role.tool_errors, 1);
        assert_eq!(role.worker_statuses_observed, 2);
        assert_eq!(role.worker_statuses_omitted, 0);
    }
    assert!(stored.check.is_none());
    let saved = fs::read_to_string(report.workspace.join("summary.json")).unwrap();
    for content in [
        "Inspect hello.txt",
        "Inspected the snapshots",
        "hello.txt",
        "absent",
    ] {
        assert!(!saved.contains(content));
    }
    let builder_requests = builder.requests();
    let builder_prompt = builder_requests[0]
        .messages
        .iter()
        .map(|message| message.text())
        .find(|text| text.contains("Investigator report"))
        .unwrap();
    assert!(builder_prompt.contains("Tool errors: 1"));
    assert!(builder_prompt.contains("absent @ missing: not_dispatched"));
    let reviewer_requests = reviewer.requests();
    let reviewer_prompt = reviewer_requests[0]
        .messages
        .iter()
        .map(|message| message.text())
        .find(|text| text.contains("Builder report"))
        .unwrap();
    assert!(reviewer_prompt.contains("absent @ missing: not_dispatched"));
    for provider in [investigator, scout, builder, reviewer] {
        assert!(
            provider.requests()[0]
                .tools
                .iter()
                .any(|tool| tool.name == "batch_read")
        );
    }
    assert!(report.changed_paths.is_empty());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn swarm_local_workers_require_protected_directories_before_snapshotting() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let provider = mock(vec![]);
    let mut settings = options(temp.path(), &project, None);
    settings.local_workers = true;
    let result = swarm::run(
        settings,
        SwarmProviders::single(provider.clone()),
        "Inspect",
        |_| {},
    )
    .await;
    assert!(matches!(result, Err(SwarmError::Workspace(_))));
    assert!(provider.requests().is_empty());
    assert!(!fs::read_dir(temp.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("recode-swarm-")
    }));
}

#[tokio::test]
async fn a_summary_write_failure_does_not_record_the_run_as_complete() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "hello\n").unwrap();
    let role = || mock(vec![MockStep::text("Finished.")]);
    let providers = SwarmProviders {
        investigator: role(),
        test_scout: role(),
        builder: role(),
        reviewer: role(),
    };
    let mut workspace = None;
    let result = swarm::run(
        options(temp.path(), &project, None),
        providers,
        "Inspect the project",
        |event| {
            if let SwarmUpdate::Workspace { path, .. } = event {
                fs::write(path.join("summary.json"), "already present").unwrap();
                workspace = Some(path.to_path_buf());
            }
        },
    )
    .await;
    assert!(matches!(result, Err(SwarmError::Progress { .. })));
    let workspace = workspace.unwrap();
    let progress = swarm::progress::inspect(&workspace).unwrap();
    assert!(!progress.complete);
    assert_eq!(
        fs::read_to_string(workspace.join("summary.json")).unwrap(),
        "already present"
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn swarm_repair_retains_worker_statuses_from_both_builder_turns() {
    use recode_core::paths::Dirs;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "hello\n").unwrap();
    let batch = || {
        MockStep::tool(
            "batch_read",
            json!({"calls":[{"id":"read", "worker":"local-a", "operation":{"type":"read_file", "path":"hello.txt"}}]}),
        )
    };
    let one_turn = || mock(vec![batch(), MockStep::text("Inspected.")]);
    let two_turns = || {
        mock(vec![
            batch(),
            MockStep::text("Inspected."),
            batch(),
            MockStep::text("Inspected again."),
        ])
    };
    let builder = mock(vec![
        MockStep::tool(
            "batch_read",
            json!({"calls":[
                {"id":"read", "worker":"local-a", "operation":{"type":"read_file", "path":"hello.txt"}},
                {"id":"absent", "worker":"missing", "operation":{"type":"list_files"}}
            ]}),
        ),
        MockStep::text("Inspected."),
        batch(),
        MockStep::text("Inspected again."),
    ]);
    let providers = SwarmProviders {
        investigator: one_turn(),
        test_scout: one_turn(),
        builder,
        reviewer: two_turns(),
    };
    let mut settings = options(temp.path(), &project, None);
    settings.local_workers = true;
    settings.review_repair = true;
    settings.dirs = Some(Dirs {
        home: temp.path().into(),
        config: temp.path().join("config"),
        data: temp.path().join("data"),
        cache: temp.path().join("cache"),
    });
    let report = swarm::run(settings, providers, "Inspect hello.txt", |_| {})
        .await
        .unwrap();
    assert_eq!(report.builder.tool_errors, 1);
    assert_eq!(report.builder.worker_statuses.len(), 3);
    assert!(report.builder.worker_statuses[0].starts_with("initial: "));
    assert!(
        report.builder.worker_statuses[1].contains("initial: absent @ missing: not_dispatched")
    );
    assert!(report.builder.worker_statuses[2].starts_with("repair: "));
    let stored = swarm::progress::read_summary(&report.workspace)
        .unwrap()
        .unwrap();
    assert_eq!(stored.builder.tool_errors, 1);
    assert_eq!(stored.builder.worker_statuses_observed, 3);
    assert!(stored.first_review.is_some());
    assert_eq!(report.reviewer.worker_statuses.len(), 1);
    assert_eq!(report.repair.unwrap().first_review.worker_statuses.len(), 1);
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn each_swarm_role_can_rank_files_in_its_project_copy() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::create_dir(project.join("src")).unwrap();
    fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    let role = || {
        mock(vec![
            MockStep::tool("find_files", json!({"glob":"*.rs","query":"main"})),
            MockStep::text("Found the Rust file."),
        ])
    };
    let investigator = role();
    let scout = role();
    let builder = role();
    let reviewer = role();
    let report = swarm::run(
        options(temp.path(), &project, None),
        SwarmProviders {
            investigator: investigator.clone(),
            test_scout: scout.clone(),
            builder: builder.clone(),
            reviewer: reviewer.clone(),
        },
        "Find the source",
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(report.investigator.tool_errors, 0);
    assert_eq!(report.test_scout.tool_errors, 0);
    assert_eq!(report.builder.tool_errors, 0);
    assert_eq!(report.reviewer.tool_errors, 0);
    for provider in [&investigator, &scout, &builder, &reviewer] {
        let requests = provider.requests();
        let result = format!("{:?}", requests[1].messages.last().unwrap().blocks);
        assert!(result.contains("src/main.rs"), "{result}");
    }
    assert_eq!(
        fs::read_to_string(project.join("src/main.rs")).unwrap(),
        "fn main() {}\n"
    );
}

#[tokio::test]
async fn a_shared_limit_stops_the_swarm_before_the_builder_is_called() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let budget = Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 2,
            output_per_request: 80,
            max_requested_output: Some(150),
        })
        .unwrap(),
    );
    let investigator = mock(vec![MockStep::text("investigation")]);
    let scout = mock(vec![MockStep::text("tests")]);
    let builder = mock(vec![MockStep::text("builder should not be called")]);
    let reviewer = mock(vec![MockStep::text("reviewer should not be called")]);
    let mut options = options(temp.path(), &project, None);
    options.budget = Some(budget.clone());
    let result = swarm::run(
        options,
        SwarmProviders {
            investigator: investigator.clone(),
            test_scout: scout.clone(),
            builder: builder.clone(),
            reviewer: reviewer.clone(),
        },
        "make a change",
        |_| {},
    )
    .await;
    assert!(matches!(
        result,
        Err(SwarmError::Role {
            role: "builder",
            ..
        })
    ));
    assert!(builder.requests().is_empty());
    assert!(reviewer.requests().is_empty());
    let mut caps = vec![
        investigator.requests()[0].max_output_tokens,
        scout.requests()[0].max_output_tokens,
    ];
    caps.sort_unstable();
    assert_eq!(caps, [70, 80]);
    assert_eq!(budget.usage().unwrap().admitted_requests, 2);
}

#[tokio::test]
async fn optional_review_repair_tracks_changes_and_marks_the_old_check_stale() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let investigator = mock(vec![MockStep::text("The code is in code.txt.")]);
    let test_scout = mock(vec![MockStep::text("Consider the final value.")]);
    let builder = mock(vec![
        MockStep::tool("read_file", json!({"path":"code.txt"})),
        MockStep::tool(
            "write_file",
            json!({"path":"code.txt","content":"middle\n"}),
        ),
        MockStep::text("First change."),
        MockStep::tool("write_file", json!({"path":"code.txt","content":"new\n"})),
        MockStep::text("Addressed the review."),
    ]);
    let reviewer = mock(vec![
        MockStep::text("Change middle to new."),
        MockStep::text("Reviewed the repair."),
    ]);
    let mut options = options(temp.path(), &project, None);
    options.review_repair = true;
    options.check = Some(SwarmCheck {
        command: "true".into(),
        launcher: None,
        timeout_ms: 1000,
        vm: None,
    });
    let report = swarm::run(
        options,
        SwarmProviders {
            investigator,
            test_scout,
            builder: builder.clone(),
            reviewer: reviewer.clone(),
        },
        "Update code.txt",
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(project.join("code.txt")).unwrap(),
        "old\n"
    );
    assert_eq!(
        fs::read_to_string(report.workspace.join("work/code.txt")).unwrap(),
        "new\n"
    );
    assert!(report.workspace.join("changes.diff").exists());
    assert!(report.workspace.join("changes-after-review.diff").exists());
    let repair = report.repair.unwrap();
    assert_eq!(repair.first_review.text, "Change middle to new.");
    assert_eq!(repair.changed_paths, vec!["code.txt"]);
    assert!(repair.incremental_diff.contains("-middle\n+new\n"));
    assert_eq!(
        fs::read_to_string(repair.incremental_diff_file.unwrap()).unwrap(),
        repair.incremental_diff
    );
    assert!(report.diff.contains("-old\n+new\n"));
    assert!(report.check.unwrap().stale);
    assert!(
        reviewer
            .requests()
            .last()
            .unwrap()
            .messages
            .iter()
            .any(|message| message
                .text()
                .contains("does not verify the current proposal"))
    );
    let journal = swarm::progress::inspect(&report.workspace).unwrap();
    assert!(journal.complete);
    assert_eq!(
        journal
            .records
            .iter()
            .filter(|r| r.phase == swarm::progress::Phase::Check)
            .count(),
        2
    );
}

#[tokio::test]
async fn swarm_builder_can_patch_two_files_in_its_copy() {
    struct PatchBuilderProvider {
        edits: serde_json::Value,
        step: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl Provider for PatchBuilderProvider {
        fn family(&self) -> &'static str {
            "mock"
        }
        fn connection(&self) -> &str {
            "mock"
        }
        fn caps(&self, _model: &str) -> ModelCaps {
            ModelCaps::default()
        }
        async fn stream(
            &self,
            request: ModelRequest,
            cancel: CancellationToken,
        ) -> Result<EventStream, LlmError> {
            let idx = self.step.fetch_add(1, Ordering::SeqCst);
            let step = match idx {
                0 => MockStep::tool("read_file", json!({"path":"a.txt"}))
                    .tool_call("read_file", json!({"path":"b.txt"})),
                1 => MockStep::tool("patch", json!({"dry_run":true, "edits":self.edits.clone()})),
                2 => {
                    let body = format!("{:?}", request.messages.last().unwrap().blocks);
                    let marker = "Review ID: ";
                    let pos = body.find(marker).expect("missing review id in preview");
                    let id = &body[pos + marker.len()..pos + marker.len() + 64];
                    MockStep::tool(
                        "patch",
                        json!({"dry_run":false, "review_id":id, "edits":self.edits.clone()}),
                    )
                }
                _ => MockStep::text("Updated both files."),
            };
            MockProvider::with_steps("mock", vec![step])
                .stream(request, cancel)
                .await
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "first\n").unwrap();
    fs::write(project.join("b.txt"), "second\n").unwrap();
    let builder = Arc::new(PatchBuilderProvider {
        edits: json!([
            {"path":"a.txt", "old_text":"first", "new_text":"one"},
            {"path":"b.txt", "old_text":"second", "new_text":"two"}
        ]),
        step: std::sync::atomic::AtomicUsize::new(0),
    });
    let report = swarm::run(
        options(temp.path(), &project, None),
        SwarmProviders {
            investigator: mock(vec![MockStep::text("Investigated.")]),
            test_scout: mock(vec![MockStep::text("Consider tests.")]),
            builder,
            reviewer: mock(vec![MockStep::text("Reviewed.")]),
        },
        "Update both files",
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(report.builder.write_attempts, 1);
    assert_eq!(report.changed_paths, ["a.txt", "b.txt"]);
    assert_eq!(
        fs::read_to_string(project.join("a.txt")).unwrap(),
        "first\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("b.txt")).unwrap(),
        "second\n"
    );
    assert_eq!(
        fs::read_to_string(report.workspace.join("work/a.txt")).unwrap(),
        "one\n"
    );
    assert_eq!(
        fs::read_to_string(report.workspace.join("work/b.txt")).unwrap(),
        "two\n"
    );
}

#[tokio::test]
async fn repair_write_with_identical_content_still_invalidates_the_old_check() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "unchanged\n").unwrap();
    let builder = mock(vec![
        MockStep::text("No initial edits."),
        MockStep::tool(
            "write_file",
            json!({"path":"code.txt","content":"unchanged\n"}),
        ),
        MockStep::text("Rewrote the same content."),
    ]);
    let mut options = options(temp.path(), &project, None);
    options.review_repair = true;
    options.check = Some(SwarmCheck {
        command: "true".into(),
        launcher: None,
        timeout_ms: 1000,
        vm: None,
    });
    let report = swarm::run(
        options,
        SwarmProviders {
            investigator: mock(vec![MockStep::text("Investigated.")]),
            test_scout: mock(vec![MockStep::text("Consider tests.")]),
            builder,
            reviewer: mock(vec![
                MockStep::text("Review the file."),
                MockStep::text("Reviewed."),
            ]),
        },
        "Review code.txt",
        |_| {},
    )
    .await
    .unwrap();
    assert!(report.repair.unwrap().changed_paths.is_empty());
    assert_eq!(report.builder.write_attempts, 1);
    assert!(report.check.unwrap().stale);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn a_known_failed_check_is_repeated_once_after_repair_in_a_fresh_copy() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let qemu = temp.path().join("fake-qemu");
    fs::write(&qemu, b"#!/usr/bin/python3\nimport re,sys\nb=open(sys.argv[sys.argv.index('-initrd')+1],'rb').read()\nm=re.search(rb'RECODE_VM_RESULT_[0-9a-f]{32}',b).group().decode()\nprint(m+(':1' if b'middle\\n' in b else ':0'))\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&qemu, fs::Permissions::from_mode(0o755)).unwrap();
    let asset = |path: &Path| json!({"path": path, "sha256":hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))});
    let dummy = temp.path().join("dummy");
    fs::write(&dummy, b"trusted test fixture").unwrap();
    let config_path = temp.path().join("vm.json");
    fs::write(
        &config_path,
        serde_json::to_vec(&json!({
            "format":"recode-vm@v1", "qemu":asset(&qemu), "kernel":asset(&dummy),
            "busybox":asset(&dummy), "bios":asset(&dummy), "linuxboot_dma":asset(&dummy),
            "kvmvapic":asset(&dummy), "library_dir":null
        }))
        .unwrap(),
    )
    .unwrap();
    let mut options = options(temp.path(), &project, None);
    options.review_repair = true;
    options.check = Some(SwarmCheck {
        command: "true".into(),
        launcher: None,
        timeout_ms: 10_000,
        vm: Some(Arc::new(
            recode_tools::VmConfig::from_file(&config_path).unwrap(),
        )),
    });
    let builder = mock(vec![
        MockStep::tool("read_file", json!({"path":"code.txt"})),
        MockStep::tool(
            "write_file",
            json!({"path":"code.txt","content":"middle\n"}),
        ),
        MockStep::text("First attempt."),
        MockStep::tool("write_file", json!({"path":"code.txt","content":"new\n"})),
        MockStep::text("Repaired."),
    ]);
    let report = swarm::run(
        options,
        SwarmProviders {
            investigator: mock(vec![MockStep::text("Investigated.")]),
            test_scout: mock(vec![MockStep::text("Tests found.")]),
            builder,
            reviewer: mock(vec![
                MockStep::text("Fix the failing check."),
                MockStep::text("Reviewed."),
            ]),
        },
        "Update code.txt",
        |_| {},
    )
    .await
    .unwrap();
    let first = report
        .repair
        .as_ref()
        .unwrap()
        .first_check
        .as_ref()
        .unwrap();
    assert!(first.is_error && first.completed);
    let last = report.check.as_ref().unwrap();
    assert!(!last.is_error && last.completed && !last.stale);
    let journal = swarm::progress::inspect(&report.workspace).unwrap();
    assert_eq!(
        journal
            .records
            .iter()
            .filter(|record| record.phase == swarm::progress::Phase::Check)
            .count(),
        4
    );
    assert!(report.workspace.join("check-after-repair").exists());
    assert_eq!(
        fs::read_to_string(project.join("code.txt")).unwrap(),
        "old\n"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn an_unknown_vm_check_stops_before_repair_and_is_not_repeated() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let qemu = temp.path().join("fake-qemu");
    fs::write(&qemu, "#!/bin/sh\nsleep 2\n").unwrap();
    fs::set_permissions(&qemu, fs::Permissions::from_mode(0o755)).unwrap();
    let asset = |path: &Path| json!({"path":path, "sha256":hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))});
    let dummy = temp.path().join("dummy");
    fs::write(&dummy, b"trusted test fixture").unwrap();
    let config = temp.path().join("vm.json");
    fs::write(
        &config,
        serde_json::to_vec(&json!({"format":"recode-vm@v1", "qemu":asset(&qemu),
        "kernel":asset(&dummy), "busybox":asset(&dummy), "bios":asset(&dummy),
        "linuxboot_dma":asset(&dummy), "kvmvapic":asset(&dummy)}))
        .unwrap(),
    )
    .unwrap();
    let mut options = options(temp.path(), &project, None);
    options.review_repair = true;
    options.check = Some(SwarmCheck {
        command: "true".into(),
        launcher: None,
        timeout_ms: 50,
        vm: Some(Arc::new(
            recode_tools::VmConfig::from_file(&config).unwrap(),
        )),
    });
    let reviewer = mock(vec![MockStep::text("Should not run.")]);
    let mut workspace = None;
    let result = swarm::run(
        options,
        SwarmProviders {
            investigator: mock(vec![MockStep::text("Investigated.")]),
            test_scout: mock(vec![MockStep::text("Tests found.")]),
            builder: mock(vec![
                MockStep::text("No initial change."),
                MockStep::tool("read_file", json!({"path":"code.txt"})),
                MockStep::tool("write_file", json!({"path":"code.txt","content":"new\n"})),
                MockStep::text("Repaired."),
            ]),
            reviewer: reviewer.clone(),
        },
        "Update code.txt",
        |event| {
            if let SwarmUpdate::Workspace { path, .. } = event {
                workspace = Some(path.to_path_buf());
            }
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(SwarmError::Role { role: "check", .. })
    ));
    assert!(reviewer.requests().is_empty());
    let workspace = workspace.unwrap();
    assert!(!workspace.join("check-after-repair").exists());
    let journal = swarm::progress::inspect(&workspace).unwrap();
    assert_eq!(journal.active, Some(swarm::progress::Phase::Check));
    assert_eq!(
        journal
            .records
            .iter()
            .filter(|record| record.phase == swarm::progress::Phase::Check)
            .count(),
        1
    );
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
#[tokio::test]
async fn vm_check_on_non_x86_64_linux_fails_cleanly_without_running_qemu() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let sentinel = temp.path().join("qemu-started");
    let qemu = temp.path().join("fake-qemu");
    fs::write(
        &qemu,
        format!("#!/bin/sh\ntouch {}\nexit 0\n", sentinel.display()),
    )
    .unwrap();
    fs::set_permissions(&qemu, fs::Permissions::from_mode(0o755)).unwrap();
    let asset = |path: &Path| json!({"path": path, "sha256": hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))});
    let dummy = temp.path().join("dummy");
    fs::write(&dummy, b"trusted test fixture").unwrap();
    let config_path = temp.path().join("vm.json");
    fs::write(
        &config_path,
        serde_json::to_vec(&json!({
            "format":"recode-vm@v1", "qemu":asset(&qemu), "kernel":asset(&dummy),
            "busybox":asset(&dummy), "bios":asset(&dummy), "linuxboot_dma":asset(&dummy),
            "kvmvapic":asset(&dummy), "library_dir":null
        }))
        .unwrap(),
    )
    .unwrap();
    let mut options = options(temp.path(), &project, None);
    options.check = Some(SwarmCheck {
        command: "true".into(),
        launcher: None,
        timeout_ms: 10_000,
        vm: Some(Arc::new(
            recode_tools::VmConfig::from_file(&config_path).unwrap(),
        )),
    });
    let report = swarm::run(
        options,
        SwarmProviders {
            investigator: mock(vec![MockStep::text("Investigated.")]),
            test_scout: mock(vec![MockStep::text("Tests found.")]),
            builder: mock(vec![
                MockStep::tool("read_file", json!({"path":"code.txt"})),
                MockStep::tool("write_file", json!({"path":"code.txt","content":"new\n"})),
                MockStep::text("Updated."),
            ]),
            reviewer: mock(vec![MockStep::text("Reviewed.")]),
        },
        "Update code.txt",
        |_| {},
    )
    .await
    .unwrap();
    let check = report.check.expect("vm check report");
    assert!(check.is_error && !check.completed);
    assert!(!sentinel.exists());
}

#[tokio::test]
async fn roles_run_safely_in_a_copy_and_report_a_native_diff() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    fs::write(project.join(".env"), "PASSWORD=not-for-agents\n").unwrap();
    fs::write(project.join(".npmrc"), "registry=https://example.invalid\n").unwrap();
    fs::write(
        project.join("ordinary.txt"),
        "API_TOKEN=abcdefghijklmnopqrstuvwx\n",
    )
    .unwrap();
    fs::write(project.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(project.join("ignored.txt"), "ignored content\n").unwrap();
    fs::write(project.join("binary.dat"), [0, 1, 2]).unwrap();
    fs::create_dir(project.join(".git")).unwrap();
    fs::write(project.join(".git/config"), "private config").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(project.join("code.txt"), project.join("link.txt")).unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let investigator_mock = MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("write_file", json!({"path":"bad.txt","content":"bad"}))
                .tool_call("execute_command", json!({"command":"touch bad2"})),
            MockStep::text("The code is in code.txt."),
        ],
    );
    let investigator = Arc::new(RendezvousProvider {
        inner: investigator_mock.clone(),
        barrier: barrier.clone(),
        first: AtomicBool::new(true),
    });
    let test_mock = MockProvider::with_steps("mock", vec![MockStep::text("No tests found.")]);
    let test_scout = Arc::new(RendezvousProvider {
        inner: test_mock.clone(),
        barrier,
        first: AtomicBool::new(true),
    });
    let builder = mock(vec![
        MockStep::tool("read_file", json!({"path":"code.txt"})),
        MockStep::tool("write_file", json!({"path":"code.txt","content":"new\n"}))
            .tool_call("execute_command", json!({"command":"touch bad3"}))
            .tool_call("write_file", json!({"path":".GiT/config","content":"bad"}))
            .tool_call("write_file", json!({"path":"../escape","content":"bad"}))
            .tool_call("write_file", json!({"path":".npmrc","content":"bad"}))
            .tool_call("write_file", json!({"path":"secrets.json","content":"bad"}))
            .tool_call(
                "write_file",
                json!({"path":project.join("code.txt"),"content":"bad"}),
            ),
        MockStep::text("Changed code.txt."),
    ]);
    let reviewer = mock(vec![
        MockStep::tool("read_file", json!({"path":"code.txt"}))
            .tool_call("write_file", json!({"path":"bad4","content":"bad"})),
        MockStep::text("The new text is present; tests were not run."),
    ]);
    let providers = SwarmProviders {
        investigator,
        test_scout,
        builder: builder.clone(),
        reviewer: reviewer.clone(),
    };
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut phases = Vec::new();
    let report = tokio::time::timeout(
        Duration::from_secs(10),
        swarm::run(
            options(temp.path(), &project, Some(store.clone())),
            providers,
            "Update code.txt",
            |event| {
                if let SwarmUpdate::Phase(phase) = event {
                    phases.push(phase);
                }
            },
        ),
    )
    .await
    .expect("the investigators did not run concurrently")
    .unwrap();

    assert!(phases.iter().any(|phase| phase.contains("parallel")));
    let journal = swarm::progress::inspect(&report.workspace).unwrap();
    assert!(journal.complete);
    assert!(journal.active.is_none());
    assert!(!journal.incomplete_tail);
    let phase_text = fs::read_to_string(&report.progress_file).unwrap();
    assert!(!phase_text.contains("Update code.txt"));
    assert!(!phase_text.contains("The code is in code.txt"));
    assert_eq!(
        fs::read_to_string(project.join("code.txt")).unwrap(),
        "old\n"
    );
    assert_eq!(
        fs::read_to_string(report.workspace.join("base/code.txt")).unwrap(),
        "old\n"
    );
    assert_eq!(
        fs::read_to_string(report.workspace.join("work/code.txt")).unwrap(),
        "new\n"
    );
    assert_eq!(report.changed_paths, vec!["code.txt"]);
    assert!(report.diff.contains("-old\n+new\n"));
    assert_eq!(
        fs::read_to_string(report.diff_file.as_ref().unwrap()).unwrap(),
        report.diff
    );
    assert_eq!(report.investigator.tool_errors, 2);
    assert_eq!(report.builder.tool_errors, 6);
    assert_eq!(report.reviewer.tool_errors, 1);
    assert!(!report.workspace.join("work/.env").exists());
    assert!(!report.workspace.join("work/.npmrc").exists());
    assert!(!report.workspace.join("work/ordinary.txt").exists());
    assert!(!report.workspace.join("work/ignored.txt").exists());
    assert!(!report.workspace.join("work/binary.dat").exists());
    assert!(!report.workspace.join("work/.git").exists());
    assert!(!report.workspace.join("work/link.txt").exists());
    assert!(report.stats.protected_or_secret >= 3);
    assert!(!report.workspace.join("work/bad.txt").exists());
    assert!(!report.workspace.join("work/bad3").exists());
    assert!(!report.workspace.join("work/bad4").exists());
    assert!(!report.workspace.join("escape").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&report.workspace)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    assert!(
        investigator_mock.requests()[0]
            .tools
            .iter()
            .all(|tool| tool.name != "write_file" && tool.name != "execute_command")
    );
    assert!(
        builder.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "patch")
    );
    assert!(
        builder.requests()[0]
            .tools
            .iter()
            .all(|tool| tool.name != "execute_command")
    );
    assert!(
        reviewer.requests()[0].messages[0]
            .text()
            .contains("-old\n+new")
    );
    for take in [
        report.investigator.take,
        report.test_scout.take,
        report.builder.take,
        report.reviewer.take,
    ] {
        assert_eq!(
            store.runs(&take.unwrap()).unwrap()[0].state,
            RunState::Finished
        );
    }
}

#[tokio::test]
async fn a_failed_investigation_stops_before_any_builder_request() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "original").unwrap();
    let investigator = mock(vec![MockStep::fail(MockError::code("outcome_unknown"))]);
    let test_scout = mock(vec![MockStep::text("Tests noted.")]);
    let builder = mock(vec![MockStep::tool(
        "write_file",
        json!({"path":"code.txt","content":"changed"}),
    )]);
    let reviewer = mock(vec![MockStep::text("Reviewed.")]);
    let providers = SwarmProviders {
        investigator,
        test_scout: test_scout.clone(),
        builder: builder.clone(),
        reviewer,
    };
    let mut workspace = None;
    let result = swarm::run(
        options(temp.path(), &project, None),
        providers,
        "Change code",
        |event| {
            if let SwarmUpdate::Workspace { path, .. } = event {
                workspace = Some(path.to_path_buf());
            }
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(SwarmError::Role {
            role: "investigator",
            ..
        })
    ));
    assert_eq!(test_scout.request_count(), 1);
    assert_eq!(builder.request_count(), 0);
    assert_eq!(
        fs::read_to_string(project.join("code.txt")).unwrap(),
        "original"
    );
    assert!(workspace.unwrap().join("work/code.txt").exists());
}

#[tokio::test]
async fn a_role_stops_at_its_request_limit_without_starting_the_builder() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "text").unwrap();
    let investigator = mock(
        (0..10)
            .map(|_| MockStep::tool("read_file", json!({"path":"code.txt"})))
            .collect(),
    );
    let test_scout = mock(vec![MockStep::text("Tests noted.")]);
    let builder = mock(vec![MockStep::text("Should not run.")]);
    let reviewer = mock(vec![MockStep::text("Should not run.")]);
    let providers = SwarmProviders {
        investigator: investigator.clone(),
        test_scout,
        builder: builder.clone(),
        reviewer,
    };
    let result = swarm::run(
        options(temp.path(), &project, None),
        providers,
        "Inspect",
        |_| {},
    )
    .await;
    assert!(matches!(
        result,
        Err(SwarmError::Role {
            role: "investigator",
            ..
        })
    ));
    assert_eq!(investigator.request_count(), 8);
    assert_eq!(builder.request_count(), 0);
}

#[tokio::test]
async fn workspace_inside_the_project_is_rejected_before_any_model_call() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let provider = mock(vec![MockStep::text("Unused.")]);
    let mut config = options(temp.path(), &project, None);
    config.workspace_parent = project.clone();
    let result = swarm::run(
        config,
        SwarmProviders::single(provider.clone()),
        "Do work",
        |_| {},
    )
    .await;
    assert!(matches!(result, Err(SwarmError::Workspace(_))));
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test]
async fn configured_user_data_inside_the_project_is_not_copied() {
    use recode_core::paths::Dirs;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let data = project.join("private-data");
    fs::create_dir_all(&data).unwrap();
    fs::write(project.join("code.txt"), "code\n").unwrap();
    fs::write(data.join("ordinary.txt"), "private conversation\n").unwrap();
    let provider = mock(vec![
        MockStep::text("Investigated."),
        MockStep::text("Tests identified."),
        MockStep::text("No changes."),
        MockStep::text("Reviewed."),
    ]);
    let mut config = options(temp.path(), &project, None);
    config.dirs = Some(Dirs {
        home: temp.path().into(),
        config: temp.path().join("config"),
        data,
        cache: temp.path().join("cache"),
    });
    let report = swarm::run(config, SwarmProviders::single(provider), "Inspect", |_| {})
        .await
        .unwrap();
    assert!(report.stats.protected_or_secret >= 1);
    assert!(
        !report
            .workspace
            .join("base/private-data/ordinary.txt")
            .exists()
    );
    assert!(
        !report
            .workspace
            .join("work/private-data/ordinary.txt")
            .exists()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn builder_cannot_replace_an_existing_file_omitted_from_the_snapshot() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "original\n").unwrap();
    fs::write(
        project.join("ordinary.txt"),
        "API_TOKEN=abcdefghijklmnopqrstuvwx\n",
    )
    .unwrap();
    fs::write(project.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(project.join("ignored.txt"), "ignored original\n").unwrap();
    symlink(project.join("code.txt"), project.join("alias.txt")).unwrap();
    let investigator = mock(vec![MockStep::text("Found code.")]);
    let test_scout = mock(vec![MockStep::text("No tests.")]);
    let builder = mock(vec![
        MockStep::tool(
            "write_file",
            json!({"path":"ordinary.txt","content":"replacement"}),
        )
        .tool_call(
            "write_file",
            json!({"path":"ignored.txt","content":"replacement"}),
        )
        .tool_call(
            "write_file",
            json!({"path":"alias.txt","content":"replacement"}),
        )
        .tool_call("write_file", json!({"path":"new.txt","content":"new file"})),
        MockStep::text("Created one new file."),
    ]);
    let reviewer = mock(vec![MockStep::text("Reviewed.")]);
    let providers = SwarmProviders {
        investigator,
        test_scout,
        builder,
        reviewer,
    };
    let report = swarm::run(
        options(temp.path(), &project, None),
        providers,
        "Create files",
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(report.builder.tool_errors, 3);
    assert_eq!(report.changed_paths, vec!["new.txt"]);
    assert!(!report.workspace.join("work/ordinary.txt").exists());
    assert!(!report.workspace.join("work/ignored.txt").exists());
    assert!(!report.workspace.join("work/alias.txt").exists());
    assert_eq!(
        fs::read_to_string(report.workspace.join("work/new.txt")).unwrap(),
        "new file"
    );
    assert_eq!(
        fs::read_to_string(project.join("ignored.txt")).unwrap(),
        "ignored original\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("code.txt")).unwrap(),
        "original\n"
    );
}

#[tokio::test]
async fn the_saved_diff_cannot_send_terminal_control_sequences() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let investigator = mock(vec![MockStep::text("Found code.")]);
    let test_scout = mock(vec![MockStep::text("No tests.")]);
    let builder = mock(vec![
        MockStep::tool("read_file", json!({"path":"code.txt"})),
        MockStep::tool(
            "write_file",
            json!({"path":"code.txt","content":"new\u{1b}[2J\n"}),
        ),
        MockStep::text("Changed code."),
    ]);
    let reviewer = mock(vec![MockStep::text("Reviewed.")]);
    let providers = SwarmProviders {
        investigator,
        test_scout,
        builder,
        reviewer,
    };
    let report = swarm::run(
        options(temp.path(), &project, None),
        providers,
        "Edit the file",
        |_| {},
    )
    .await
    .unwrap();
    let saved = fs::read(report.diff_file.unwrap()).unwrap();
    assert!(!saved.contains(&0x1b));
    assert!(String::from_utf8_lossy(&saved).contains("terminal control characters replaced"));
    assert_eq!(
        fs::read(report.workspace.join("work/code.txt")).unwrap(),
        b"new\x1b[2J\n"
    );
}

#[tokio::test]
async fn a_user_check_requires_a_sandbox_and_is_journaled_without_running_unconfined() {
    use recode_agent::swarm::SwarmCheck;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let investigator = mock(vec![MockStep::text("Found code.")]);
    let test_scout = mock(vec![MockStep::text("Found tests.")]);
    let builder = mock(vec![
        MockStep::tool("read_file", json!({"path":"code.txt"})),
        MockStep::tool("write_file", json!({"path":"code.txt","content":"new\n"})),
        MockStep::text("Changed code."),
    ]);
    let reviewer = mock(vec![MockStep::text("The check did not run.")]);
    let providers = SwarmProviders {
        investigator,
        test_scout,
        builder,
        reviewer: reviewer.clone(),
    };
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut config = options(temp.path(), &project, Some(store.clone()));
    config.check = Some(SwarmCheck {
        command: "printf ran > marker".into(),
        launcher: None,
        timeout_ms: 1000,
        vm: None,
    });
    let report = swarm::run(config, providers, "Update code", |_| {})
        .await
        .unwrap();
    let check = report.check.unwrap();
    assert!(check.is_error);
    assert!(check.text.contains("launcher is unavailable"));
    assert!(!report.workspace.join("check/marker").exists());
    assert!(!report.workspace.join("work/marker").exists());
    assert_eq!(
        fs::read_to_string(report.workspace.join("work/code.txt")).unwrap(),
        "new\n"
    );
    assert!(
        reviewer.requests()[0].messages[0]
            .text()
            .contains("launcher is unavailable")
    );
    let runs = store.runs(&check.take.unwrap()).unwrap();
    assert_eq!(runs[0].state, RunState::Finished);
    assert_eq!(store.tool_calls(&runs[0].id).unwrap().len(), 1);
    assert!(store.tool_calls(&runs[0].id).unwrap()[0].end.is_some());
}

#[tokio::test]
async fn a_check_containing_a_credential_is_not_run_or_written_to_the_journal() {
    use recode_agent::swarm::SwarmCheck;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let investigator = mock(vec![MockStep::text("Found code.")]);
    let test_scout = mock(vec![MockStep::text("Found tests.")]);
    let builder = mock(vec![MockStep::text("No changes.")]);
    let reviewer = mock(vec![MockStep::text("Should not run.")]);
    let providers = SwarmProviders {
        investigator: investigator.clone(),
        test_scout,
        builder,
        reviewer: reviewer.clone(),
    };
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut config = options(temp.path(), &project, Some(store.clone()));
    config.check = Some(SwarmCheck {
        command: "API_TOKEN=abcdefghijklmnopqrstuvwx printf ran > marker".into(),
        launcher: None,
        timeout_ms: 1000,
        vm: None,
    });
    let mut check_take = None;
    let result = swarm::run(config, providers, "Inspect code", |event| {
        if let SwarmUpdate::Take { role: "check", id } = event {
            check_take = Some(id.clone());
        }
    })
    .await;
    assert!(matches!(result, Err(SwarmError::Workspace(_))));
    assert!(check_take.is_none());
    assert_eq!(investigator.request_count(), 0);
    assert_eq!(reviewer.request_count(), 0);
}

#[tokio::test]
async fn openai_http_adapter_completes_a_swarm_tool_round_trip() {
    use recode_core::config::ConnectionKind;
    use recode_llm::{ConnectionSpec, HttpOptions, OpenAiResponsesProvider};
    use test_server::{Reply, TestServer};

    let text = |value: &str| {
        json!({"status":"completed","model":"gpt-test","output":[
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":value}]}
        ]})
        .to_string()
    };
    let read_call = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"function_call","id":"fc_0","call_id":"call_0","name":"read_file",
         "arguments":"{\"path\":\"code.txt\"}","status":"completed"}
    ]})
    .to_string();
    let call = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file",
         "arguments":"{\"path\":\"code.txt\",\"content\":\"new\\n\"}","status":"completed"}
    ]})
    .to_string();
    let server = TestServer::start(vec![
        Reply::json(200, &text("Found the relevant code.")),
        Reply::json(200, &text("Found the relevant code.")),
        Reply::json(200, &read_call),
        Reply::json(200, &call),
        Reply::json(200, &text("Changed code.txt.")),
        Reply::json(200, &text("Reviewed; tests were not run.")),
    ])
    .await;
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("code.txt"), "old\n").unwrap();
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = Arc::new(OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap());
    let mut config = options(temp.path(), &project, None);
    config.model = "gpt-test".into();
    let report = swarm::run(
        config,
        SwarmProviders::single(provider),
        "Update code.txt",
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(project.join("code.txt")).unwrap(),
        "old\n"
    );
    assert_eq!(
        fs::read_to_string(report.workspace.join("work/code.txt")).unwrap(),
        "new\n"
    );
    assert_eq!(server.requests().len(), 6);
    let builder_followup = server.requests()[4].json();
    assert!(
        builder_followup["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "function_call_output")
    );
    assert!(
        server.requests()[5]
            .json()
            .to_string()
            .contains("-old\\n+new")
    );
}
