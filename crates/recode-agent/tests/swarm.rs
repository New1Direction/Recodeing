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
    }
}

fn mock(steps: Vec<MockStep>) -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps("mock", steps))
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
        MockStep::tool(
            "edit_file",
            json!({"path":"code.txt","old_text":"old","new_text":"middle"}),
        ),
        MockStep::text("First change."),
        MockStep::tool(
            "edit_file",
            json!({"path":"code.txt","old_text":"middle","new_text":"new"}),
        ),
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
        launcher: Some(std::env::current_exe().unwrap()),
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
        launcher: Some(std::env::current_exe().unwrap()),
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
        MockStep::tool(
            "edit_file",
            json!({"path":"code.txt","old_text":"old","new_text":"middle"}),
        ),
        MockStep::text("First attempt."),
        MockStep::tool(
            "edit_file",
            json!({"path":"code.txt","old_text":"middle","new_text":"new"}),
        ),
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
                MockStep::tool(
                    "edit_file",
                    json!({"path":"code.txt","old_text":"old","new_text":"new"}),
                ),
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
        MockStep::tool(
            "edit_file",
            json!({"path":"code.txt","old_text":"old","new_text":"new"}),
        )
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
            .any(|tool| tool.name == "edit_file")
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
        MockStep::tool(
            "edit_file",
            json!({"path":"code.txt","old_text":"old","new_text":"new"}),
        ),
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
    let call = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"function_call","id":"fc_1","call_id":"call_1","name":"edit_file",
         "arguments":"{\"path\":\"code.txt\",\"old_text\":\"old\",\"new_text\":\"new\"}","status":"completed"}
    ]}).to_string();
    let server = TestServer::start(vec![
        Reply::json(200, &text("Found the relevant code.")),
        Reply::json(200, &text("Found the relevant code.")),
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
    assert_eq!(server.requests().len(), 5);
    let builder_followup = server.requests()[3].json();
    assert!(
        builder_followup["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "function_call_output")
    );
    assert!(
        server.requests()[4]
            .json()
            .to_string()
            .contains("-old\\n+new")
    );
}
