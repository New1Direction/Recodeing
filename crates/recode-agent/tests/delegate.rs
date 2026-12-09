use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::cli_worker::{ExternalCliKind, ExternalCliWorkerConfig};
use recode_agent::{Agent, DelegateVerificationConfig, Needle, Update};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Answer, CancellationToken, Effect, Effort};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

fn dirs(home: &Path, root: &Path) -> Dirs {
    Dirs {
        home: home.into(),
        config: root.join("private-config"),
        data: root.join("private-data"),
        cache: root.join("private-cache"),
    }
}

fn budget(max_requests: u32) -> Arc<RunBudget> {
    Arc::new(
        RunBudget::new(RunLimits {
            max_requests,
            output_per_request: 1024,
            max_requested_output: None,
        })
        .unwrap(),
    )
}

#[tokio::test]
async fn helper_has_separate_read_only_context_and_shares_the_request_budget() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::create_dir(root.join("private-data")).unwrap();
    fs::write(root.join("public.txt"), "visible evidence\n").unwrap();
    #[cfg(unix)]
    {
        fs::create_dir(root.join("skills")).unwrap();
        fs::write(
            root.join("skills/SKILL.md"),
            "---\nname: parent-only\ndescription: Parent guidance\n---\nUNIQUE_PARENT_SKILL_BODY",
        )
        .unwrap();
    }
    fs::write(
        root.join("private-data/secret.txt"),
        "PRIVATE_HELPER_TEST\n",
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Find public.txt"}),
            ),
            MockStep::tool("read_file", json!({"path":"public.txt"})),
            MockStep::text("Evidence: public.txt is present."),
            MockStep::text("Finished."),
        ],
    ));
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    #[cfg(unix)]
    agent
        .select_skills(vec!["skills/SKILL.md".into()])
        .await
        .unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home, &root));
    let mut outputs = Vec::new();
    agent
        .turn("UNIQUE PARENT CONTEXT: raspberry telescope", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text(), output.data.clone()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(!outputs[0].0, "{}", outputs[0].1);
    assert!(outputs[0].1.contains("Evidence: public.txt is present."));
    assert!(outputs[0].1.contains("untrusted"));
    assert_eq!(outputs[0].2["helper_kind"], "code");
    assert_eq!(outputs[0].2["tool_errors"], 0);
    assert!(
        outputs[0].2["snapshot"]["omitted_by_policy"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert_eq!(budget.usage().unwrap().admitted_requests, 4);
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    #[cfg(unix)]
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "load_riff")
    );
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "delegate_investigation"
                && tool.effect == Effect::NonIdempotentEffect)
    );
    assert!(!requests[1].tools.iter().any(|tool| matches!(
        tool.name.as_str(),
        "delegate_investigation"
            | "write_file"
            | "patch"
            | "execute_command"
            | "ask_choice"
            | "list_riffs"
            | "load_riff"
    )));
    assert!(
        requests[1]
            .tools
            .iter()
            .any(|tool| tool.name == "read_file")
    );
    assert!(
        !serde_json::to_string(&requests[1])
            .unwrap()
            .contains("raspberry telescope")
    );
    #[cfg(unix)]
    assert!(
        !serde_json::to_string(&requests[1])
            .unwrap()
            .contains("UNIQUE_PARENT_SKILL_BODY")
    );
    let all_requests = serde_json::to_string(&requests).unwrap();
    assert!(!all_requests.contains("PRIVATE_HELPER_TEST"));
    assert!(
        serde_json::to_string(&requests[3])
            .unwrap()
            .contains("Evidence: public.txt is present.")
    );
    assert_eq!(
        fs::read_to_string(root.join("public.txt")).unwrap(),
        "visible evidence\n"
    );
    let snapshot_root = requests[1]
        .system
        .iter()
        .find_map(|part| part.text.strip_prefix("Project root: ").map(str::to_string))
        .unwrap();
    assert!(
        !Path::new(&snapshot_root).exists(),
        "temporary helper copy was not removed"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn helper_does_not_expose_hardlinked_external_data_to_the_model() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "EXTERNAL_FILE_SENTINEL\n").unwrap();
    fs::hard_link(&outside, root.join("link.txt")).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Read link.txt"}),
            ),
            MockStep::tool("read_file", json!({"path":"link.txt"})),
            MockStep::text("The file was not available in the copy."),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_readonly_delegation(dirs(&home, &root));
    let mut outputs = Vec::new();
    agent
        .turn("Investigate", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push(output.data.clone());
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(outputs[0]["snapshot"]["unsupported"].as_u64().unwrap() >= 1);
    assert!(outputs[0]["tool_errors"].as_u64().unwrap() >= 1);
    assert!(
        !serde_json::to_string(&provider.requests())
            .unwrap()
            .contains("EXTERNAL_FILE_SENTINEL")
    );
    assert_eq!(
        fs::read_to_string(outside).unwrap(),
        "EXTERNAL_FILE_SENTINEL\n"
    );
}

#[tokio::test]
async fn helper_cannot_use_write_tools_even_if_provider_requests_one() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("public.txt"), "original\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"review","task":"Review public.txt"}),
            ),
            MockStep::tool(
                "write_file",
                json!({"path":"public.txt","content":"changed\n"}),
            ),
            MockStep::text("The write was refused."),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home, &root));
    let mut outputs = Vec::new();
    agent
        .turn("Review", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.data.clone()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(!outputs[0].0);
    assert_eq!(outputs[0].1["tool_errors"], 1);
    assert_eq!(
        fs::read_to_string(root.join("public.txt")).unwrap(),
        "original\n"
    );
}

#[tokio::test]
async fn helper_cannot_read_the_original_project_or_protected_user_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::create_dir(root.join("private-data")).unwrap();
    fs::write(
        root.join("private-data/secret.txt"),
        "PRIVATE_ABSOLUTE_PATH_TEST\n",
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Investigate"}),
            ),
            MockStep::tool(
                "read_file",
                json!({"path":root.join("private-data/secret.txt")}),
            ),
            MockStep::text("The file was not available."),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home, &root));
    let mut output_data = Vec::new();
    agent
        .turn("Investigate", |event| {
            if let Update::ToolResult(output) = event {
                output_data.push(output.data.clone());
            }
        })
        .await
        .unwrap();
    assert_eq!(output_data.len(), 1);
    assert_eq!(output_data[0]["tool_errors"], 1);
    assert!(
        !serde_json::to_string(&provider.requests())
            .unwrap()
            .contains("PRIVATE_ABSOLUTE_PATH_TEST")
    );
}

#[tokio::test]
async fn helper_report_is_bounded_and_keeps_utf8_valid() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let long_report = format!("{}{}", "ordinary line\n".repeat(1151), "😀".repeat(500));
    assert!(long_report.len() > 16 * 1024);
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Inspect"}),
            ),
            MockStep::text(long_report),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_readonly_delegation(dirs(&home, &root));
    let mut results = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                results.push((output.text(), output.data.clone()));
            }
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1["report_truncated"], true);
    assert!(results[0].0.contains("helper report truncated;"));
    assert!(results[0].0.ends_with("bytes omitted and not retained]"));
    assert!(results[0].1["omitted_bytes"].as_u64().unwrap() > 0);
    assert!(results[0].0.len() < 17 * 1024);
}

#[tokio::test]
async fn helpers_require_a_shared_budget_and_obey_the_per_turn_limit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let task = json!({"kind":"code","task":"Find evidence"});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_investigation", task.clone()),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.enable_readonly_delegation(dirs(&home, &root));
    let mut errors = Vec::new();
    agent
        .turn("Investigate", |event| {
            if let Update::ToolResult(output) = event {
                errors.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(provider.request_count(), 2);
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].0
            && errors[0]
                .1
                .contains("requires a shared model request limit")
    );

    let four = MockStep::tool("delegate_investigation", task.clone())
        .tool_call("delegate_investigation", task.clone())
        .tool_call("delegate_investigation", task.clone())
        .tool_call("delegate_investigation", task);
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            four,
            MockStep::text("One."),
            MockStep::text("Two."),
            MockStep::text("Three."),
            MockStep::text("Finished."),
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Look again"}),
            ),
            MockStep::text("Four."),
            MockStep::text("Finished again."),
        ],
    ));
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home, &root));
    let mut results = Vec::new();
    agent
        .turn("Investigate", |event| {
            if let Update::ToolResult(output) = event {
                results.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 4);
    assert!(results[..3].iter().all(|item| !item.0));
    assert!(results[3].0 && results[3].1.contains("per-turn helper limit"));
    assert_eq!(provider.request_count(), 5);
    assert_eq!(budget.usage().unwrap().admitted_requests, 5);
    let mut next_results = Vec::new();
    agent
        .turn("Look again", |event| {
            if let Update::ToolResult(output) = event {
                next_results.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(next_results.len(), 1);
    assert!(!next_results[0].0);
    assert!(next_results[0].1.contains("Four."));
    assert_eq!(provider.request_count(), 8);
    assert_eq!(budget.usage().unwrap().admitted_requests, 8);
}

#[tokio::test]
async fn unavailable_or_declined_delegation_never_starts_a_helper() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let task = json!({"kind":"code","task":"Find evidence"});
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_investigation", task.clone()),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    let mut errors = Vec::new();
    agent
        .turn("Investigate", |event| {
            if let Update::ToolResult(output) = event {
                errors.push(output.is_error);
            }
        })
        .await
        .unwrap();
    assert_eq!(errors, vec![true]);
    assert_eq!(provider.request_count(), 2);
    assert!(
        !provider.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "delegate_investigation")
    );

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_investigation", task),
            MockStep::text("Finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_readonly_delegation(dirs(&home, &root));
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut questions = 0;
    agent
        .turn_asking(
            "Investigate",
            |_| {},
            true,
            |_| {
                questions += 1;
                Answer::Chose { value: "no".into() }
            },
        )
        .await
        .unwrap();
    assert_eq!(questions, 1);
    assert_eq!(provider.request_count(), 2);
}

#[tokio::test]
async fn asynchronous_denial_prevents_a_helper_from_running() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Inspect"}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_readonly_delegation(dirs(&home, &root));
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (sender, mut receiver) = mpsc::channel(1);
    let turn = agent.turn_observed_with_interactions(
        "Investigate",
        |_| {},
        |_| {},
        choices,
        Some(sender),
        CancellationToken::new(),
    );
    let answer = async {
        let request = receiver.recv().await.unwrap();
        assert!(
            request
                .question
                .detail
                .as_deref()
                .unwrap()
                .contains("delegate_investigation")
        );
        request
            .answer(Answer::Chose {
                value: "Deny".into(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    assert_eq!(provider.request_count(), 2);
}

#[tokio::test]
async fn shared_request_limit_stops_a_helper_without_retrying() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("public.txt"), "visible\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Read public.txt"}),
            ),
            MockStep::tool("read_file", json!({"path":"public.txt"})),
            MockStep::text("Must not be sent."),
        ],
    ));
    let budget = budget(2);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home, &root));
    assert!(agent.turn("Read", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 2);
    assert_eq!(budget.usage().unwrap().admitted_requests, 2);
    assert_eq!(
        fs::read_to_string(root.join("public.txt")).unwrap(),
        "visible\n"
    );
}

#[tokio::test]
async fn interruption_stops_a_helper_without_retrying_the_model_call() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"tests","task":"Find tests"}),
            ),
            MockStep::text("Too late.").after_ms(5000),
            MockStep::text("Must not be sent."),
        ],
    ));
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home, &root));
    let cancel = CancellationToken::new();
    let signal = cancel.clone();
    let observer = provider.clone();
    let canceller = tokio::spawn(async move {
        let started = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while observer.request_count() < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        signal.cancel();
        assert!(started.is_ok(), "helper request did not start");
    });
    let result = agent
        .turn_asking_with_cancel("Find tests", |_| {}, false, |_| Answer::Unavailable, cancel)
        .await;
    canceller.await.unwrap();
    assert!(result.is_err());
    assert_eq!(provider.request_count(), 2);
    assert_eq!(budget.usage().unwrap().admitted_requests, 2);
    let snapshot_root = provider.requests()[1]
        .system
        .iter()
        .find_map(|part| part.text.strip_prefix("Project root: ").map(str::to_string))
        .unwrap();
    assert!(!Path::new(&snapshot_root).exists());
}

#[tokio::test]
async fn delegated_helper_uses_separate_backend_when_configured() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();

    let lead_provider = Arc::new(MockProvider::with_steps(
        "openrouter",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Summarize project"}),
            ),
            MockStep::text("Lead done."),
        ],
    ));
    let sub_provider = Arc::new(MockProvider::with_steps(
        "openai",
        vec![MockStep::text("Subagent report from gpt-6.2.")],
    ));

    let mut agent = Agent::new(lead_provider.clone(), "fable-5.2", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home, &root));
    agent.set_delegate_backend(sub_provider.clone(), "gpt-6.2");

    let mut seen = String::new();
    agent
        .turn("Run mixed orchestration", |u| {
            if let Update::Text(text) = u {
                seen.push_str(text);
            }
        })
        .await
        .unwrap();
    assert_eq!(seen, "Lead done.");
    assert_eq!(lead_provider.request_count(), 2);
    assert_eq!(lead_provider.requests()[0].model, "fable-5.2");
    assert_eq!(sub_provider.request_count(), 1);
    assert_eq!(sub_provider.requests()[0].model, "gpt-6.2");
}

#[tokio::test]
async fn editable_helper_runs_post_condition_and_escalates_on_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("status.txt"), "initial\n").unwrap();

    let lead = Arc::new(MockProvider::with_steps(
        "lead",
        vec![
            MockStep::tool(
                "delegate_edit",
                json!({"task":"Update status.txt to fixed"}),
            ),
            MockStep::text("Lead received verified proposal."),
        ],
    ));
    let sub_primary = Arc::new(MockProvider::with_steps(
        "openai",
        vec![
            MockStep::tool("read_file", json!({"path":"status.txt"})).tool_call(
                "write_file",
                json!({"path":"status.txt","content":"broken\n"}),
            ),
            MockStep::text("Initial builder attempt."),
        ],
    ));
    let sub_escalate = Arc::new(MockProvider::with_steps(
        "openrouter",
        vec![
            MockStep::tool("read_file", json!({"path":"status.txt"})).tool_call(
                "write_file",
                json!({"path":"status.txt","content":"fixed\n"}),
            ),
            MockStep::text("Escalated model repaired the failure."),
        ],
    ));

    let mut agent = Agent::new(lead.clone(), "claude-sonnet", &root, &home).unwrap();
    agent.set_budget(budget(12));
    agent.enable_edit_delegation(dirs(&home, &root));
    agent.set_delegate_backend(sub_primary.clone(), "gpt-mini");
    agent.set_delegate_verification(DelegateVerificationConfig {
        command: "grep -qx fixed status.txt".into(),
        max_retries: 2,
        escalation_backend: Some((sub_escalate.clone(), "fable-5.2".into())),
        use_sandbox: false,
    });

    let mut tool_json: Option<serde_json::Value> = None;
    agent
        .turn("Fix status.txt", |update| {
            if let Update::ToolResult(output) = update {
                tool_json = serde_json::from_str(&output.text()).ok();
            }
        })
        .await
        .unwrap();

    let proposal = tool_json.expect("delegate_edit JSON proposal");
    assert_eq!(proposal["tests_run"], true);
    assert_eq!(proposal["worker_runtime"], "native");
    assert_eq!(proposal["verification"]["passed"], true);
    assert_eq!(proposal["verification"]["attempts"], 2);
    assert_eq!(proposal["verification"]["escalated"], true);
    assert_eq!(proposal["verification"]["model_used"], "fable-5.2");
    assert_eq!(sub_primary.request_count(), 2);
    assert_eq!(sub_escalate.request_count(), 2);
    assert_eq!(
        fs::read_to_string(root.join("status.txt")).unwrap(),
        "initial\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn external_cli_worker_executes_in_isolated_snapshot_and_produces_reviewable_diff() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    let bin_dir = temp.path().join("bin");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::create_dir(&bin_dir).unwrap();
    fs::write(root.join("hello.txt"), "before\n").unwrap();

    let script = bin_dir.join("mock-claude");
    fs::write(
        &script,
        "#!/bin/sh\necho 'after' > hello.txt\necho 'CLI worker updated hello.txt cleanly.'\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();

    let lead = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Set hello.txt to after"})),
            MockStep::text("Reviewed external CLI diff."),
        ],
    ));

    let mut agent = Agent::new(lead.clone(), "claude-sonnet", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_edit_delegation(dirs(&home, &root));
    let mut cli_cfg = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
    cli_cfg.binary_override = Some(script);
    agent.set_external_cli_worker(cli_cfg);

    let mut tool_json: Option<serde_json::Value> = None;
    agent
        .turn("Run CLI worker", |update| {
            if let Update::ToolResult(output) = update {
                tool_json = serde_json::from_str(&output.text()).ok();
            }
        })
        .await
        .unwrap();

    let proposal = tool_json.expect("delegate_edit JSON proposal");
    assert_eq!(proposal["worker_runtime"], "claude");
    assert!(
        proposal["changed_paths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "hello.txt")
    );
    assert!(proposal["diff"].as_str().unwrap().contains("+after"));
    // Real project root must remain untouched until user approves.
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
}

fn needle(provider: Arc<MockProvider>) -> Needle {
    Needle {
        provider,
        model: "needle-model".into(),
        effort: Some(Effort::Low),
        max_output_tokens: Some(700),
    }
}

#[tokio::test]
async fn the_read_only_helper_uses_the_needle_model_when_no_helper_model_is_chosen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let lead = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Summarize project"}),
            ),
            MockStep::text("Lead done."),
        ],
    ));
    let needle_provider = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![MockStep::text("Report from the needle model.")],
    ));
    let mut agent = Agent::new(lead.clone(), "claude-opus-5-5", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home, &root));
    agent.set_needle(needle(needle_provider.clone()));

    agent.turn("Look around", |_| {}).await.unwrap();

    assert_eq!(lead.request_count(), 2);
    assert_eq!(needle_provider.request_count(), 1);
    let asked = &needle_provider.requests()[0];
    assert_eq!(asked.model, "needle-model");
    assert_eq!(asked.effort, Some(Effort::Low));
    assert_eq!(asked.max_output_tokens, 700, "the route's output cap");
}

#[tokio::test]
async fn a_chosen_helper_model_is_used_before_the_needle_model() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let lead = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind":"code","task":"Summarize project"}),
            ),
            MockStep::text("Lead done."),
        ],
    ));
    let chosen = Arc::new(MockProvider::with_steps(
        "openai",
        vec![MockStep::text("Report from the chosen model.")],
    ));
    let needle_provider = Arc::new(MockProvider::with_steps("anthropic", vec![]));
    let mut agent = Agent::new(lead.clone(), "claude-opus-5-5", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home, &root));
    agent.set_delegate_backend(chosen.clone(), "gpt-6-luna");
    agent.set_needle(needle(needle_provider.clone()));

    agent.turn("Look around", |_| {}).await.unwrap();

    assert_eq!(chosen.request_count(), 1);
    assert_eq!(chosen.requests()[0].model, "gpt-6-luna");
    assert_eq!(
        chosen.requests()[0].effort,
        None,
        "no Needle effort on another model"
    );
    assert_eq!(needle_provider.request_count(), 0);
}

#[tokio::test]
async fn the_editing_helper_uses_the_needle_model_when_no_helper_model_is_chosen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("status.txt"), "initial\n").unwrap();
    let lead = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Set status.txt to fixed"})),
            MockStep::text("Lead reviewed the proposal."),
        ],
    ));
    let needle_provider = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![
            MockStep::tool(
                "write_file",
                json!({"path":"status.txt","content":"fixed\n"}),
            ),
            MockStep::text("Set it."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "claude-opus-5-5", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_edit_delegation(dirs(&home, &root));
    agent.set_needle(needle(needle_provider.clone()));

    agent.turn("Fix status.txt", |_| {}).await.unwrap();

    assert_eq!(needle_provider.request_count(), 2);
    for asked in needle_provider.requests() {
        assert_eq!(asked.model, "needle-model");
        assert_eq!(asked.effort, Some(Effort::Low));
    }
}

#[tokio::test]
async fn the_search_helper_uses_the_needle_model_when_no_helper_model_is_chosen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("src/engine.rs"), "fn target_entry() {}\n").unwrap();
    let lead = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![
            MockStep::tool(
                "search_subagent",
                json!({"question": "Where is target_entry defined?", "path": "src", "max_steps": 2}),
            ),
            MockStep::text("Found it."),
        ],
    ));
    let needle_provider = Arc::new(MockProvider::with_steps(
        "anthropic",
        vec![MockStep::text("`target_entry` is in src/engine.rs:1.")],
    ));
    let mut agent = Agent::new(lead.clone(), "claude-opus-5-5", &root, &home).unwrap();
    agent.set_needle(needle(needle_provider.clone()));

    agent.turn("Find target_entry", |_| {}).await.unwrap();

    assert_eq!(needle_provider.request_count(), 1);
    let asked = &needle_provider.requests()[0];
    assert_eq!(asked.model, "needle-model");
    assert_eq!(asked.effort, Some(Effort::Low));
}
