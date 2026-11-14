use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, Update};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Answer, CancellationToken, Effect};
use recode_llm::{MockError, MockProvider, MockRule, MockScript, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn dirs(home: &Path) -> Dirs {
    Dirs {
        home: home.into(),
        config: home.join("config"),
        data: home.join("data"),
        cache: home.join("cache"),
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

fn task(id: &str, kind: &str, text: &str) -> Value {
    json!({"id":id, "kind":kind, "task":text})
}

fn provider(script: MockScript) -> Arc<MockProvider> {
    Arc::new(MockProvider::new("mock", script))
}

#[tokio::test]
async fn helpers_overlap_with_separate_contexts_and_ordered_results() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("visible.txt"), "visible\n").unwrap();
    fs::write(root.join(".env"), "PRIVATE_PARALLEL_TEST\n").unwrap();

    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks":[
                task("code", "code", "parallel task alpha"),
                task("tests", "tests", "parallel task beta")
            ]}),
        ))
        .step(MockStep::text("Finished."))
        .rule(
            MockRule::when_user_says(
                "parallel task alpha",
                MockStep::text("Alpha report.").after_ms(800),
            )
            .times(1),
        )
        .rule(
            MockRule::when_user_says(
                "parallel task beta",
                MockStep::text("Beta report.").after_ms(250),
            )
            .times(1),
        );
    let provider = provider(script);
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home));
    let mut outputs = Vec::new();
    let observed_budget = budget.clone();
    let monitor = async move {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if observed_budget.usage().unwrap().in_flight_requests >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok()
    };
    let turn = agent.turn("Coordinate", |event| {
        if let Update::ToolResult(output) = event {
            outputs.push((output.is_error, output.text(), output.data.clone()));
        }
    });
    let (result, overlap) = tokio::join!(turn, monitor);
    result.unwrap();
    assert!(
        overlap,
        "the helpers never had two model requests in flight"
    );
    assert_eq!(outputs.len(), 1);
    assert!(!outputs[0].0, "{}", outputs[0].1);
    let report: Value = serde_json::from_str(&outputs[0].1).unwrap();
    assert_eq!(report["format"], "recode-helper-batch@v1");
    assert_eq!(report["reports_untrusted"], true);
    assert_eq!(report["results"][0]["id"], "code");
    assert_eq!(report["results"][0]["report"], "Alpha report.");
    assert_eq!(report["results"][1]["id"], "tests");
    assert_eq!(report["results"][1]["report"], "Beta report.");
    assert_eq!(outputs[0].2["parallel"], true);
    assert_eq!(budget.usage().unwrap().admitted_requests, 4);

    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "delegate_investigations"
                && tool.effect == Effect::NonIdempotentEffect)
    );
    for request in &requests[1..3] {
        assert!(!request.tools.iter().any(|tool| matches!(
            tool.name.as_str(),
            "delegate_investigation"
                | "delegate_investigations"
                | "write_file"
                | "edit_file"
                | "execute_command"
        )));
        let text = serde_json::to_string(request).unwrap();
        assert!(!text.contains("PRIVATE_PARALLEL_TEST"));
        assert_ne!(
            text.contains("parallel task alpha"),
            text.contains("parallel task beta")
        );
        let snapshot = request
            .system
            .iter()
            .find_map(|part| part.text.strip_prefix("Project root: ").map(str::to_string))
            .unwrap();
        assert!(!Path::new(&snapshot).exists());
    }
    assert_eq!(
        fs::read_to_string(root.join("visible.txt")).unwrap(),
        "visible\n"
    );
}

#[tokio::test]
async fn parallel_helpers_can_read_different_files_before_reporting() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("alpha.txt"), "apple evidence\n").unwrap();
    fs::write(root.join("beta.txt"), "banana evidence\n").unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks":[
                task("alpha","code","read alpha"), task("beta","tests","read beta")
            ]}),
        ))
        .step(MockStep::text("Finished."))
        .rule(
            MockRule::when_user_says(
                "read alpha",
                MockStep::tool("read_file", json!({"path":"alpha.txt"})),
            )
            .times(1),
        )
        .rule(
            MockRule::when_user_says(
                "read beta",
                MockStep::tool("read_file", json!({"path":"beta.txt"})),
            )
            .times(1),
        )
        .rule(
            MockRule::when_tool_result_has("apple evidence", MockStep::text("Alpha file read."))
                .times(1),
        )
        .rule(
            MockRule::when_tool_result_has("banana evidence", MockStep::text("Beta file read."))
                .times(1),
        );
    let provider = provider(script);
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home));
    let mut outputs = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push(output.text());
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    let report: Value = serde_json::from_str(&outputs[0]).unwrap();
    assert_eq!(report["results"][0]["id"], "alpha");
    assert_eq!(report["results"][0]["report"], "Alpha file read.");
    assert_eq!(report["results"][1]["id"], "beta");
    assert_eq!(report["results"][1]["report"], "Beta file read.");
    assert_eq!(budget.usage().unwrap().admitted_requests, 6);
    assert_eq!(provider.request_count(), 6);
}

#[tokio::test]
async fn each_parallel_report_is_independently_bounded() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let long = format!("{}{}", "ordinary line\n".repeat(1151), "😀".repeat(500));
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks":[
                task("long","code","bounded task alpha"), task("short","tests","bounded task beta")
            ]}),
        ))
        .step(MockStep::text("Finished."))
        .rule(MockRule::when_user_says("bounded task alpha", MockStep::text(long)).times(1))
        .rule(
            MockRule::when_user_says("bounded task beta", MockStep::text("Short report.")).times(1),
        );
    let mut agent = Agent::new(provider(script), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));
    let mut outputs = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push(output.text());
            }
        })
        .await
        .unwrap();
    let report: Value = serde_json::from_str(&outputs[0]).unwrap();
    assert_eq!(report["results"][0]["report_truncated"], true);
    assert!(report["results"][0]["omitted_bytes"].as_u64().unwrap() > 0);
    assert!(report["results"][0]["report"].as_str().unwrap().len() <= 16 * 1024);
    assert_eq!(report["results"][1]["report_truncated"], false);
    assert_eq!(report["results"][1]["omitted_bytes"], 0);
    assert_eq!(report["results"][1]["report"], "Short report.");
}

#[tokio::test]
async fn invalid_batch_and_denied_gate_dispatch_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let duplicate = json!({"tasks":[
        task("same", "code", "One"), task("same", "tests", "Two")
    ]});
    let parent = MockStep::tool("delegate_investigations", duplicate).tool_call(
        "delegate_investigation",
        json!({"kind":"code","task":"Valid single"}),
    );
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            parent,
            MockStep::text("Single finished."),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));
    let mut outputs = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 2);
    assert!(outputs[0].0 && outputs[0].1.contains("unique IDs"));
    assert!(!outputs[1].0);
    assert_eq!(provider.request_count(), 3);

    for invalid in [
        json!({"tasks":[]}),
        json!({"tasks":[task("../outside","code","Inspect")]}),
        json!({"tasks":[task("ok","code","   ")]}),
        json!({"tasks":[task("a","code","A"), task("b","code","B"), task("c","code","C"), task("d","code","D")]}),
    ] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("delegate_investigations", invalid),
                MockStep::text("Done."),
            ],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
        agent.set_budget(budget(6));
        agent.enable_readonly_delegation(dirs(&home));
        let mut errors = Vec::new();
        agent
            .turn("Inspect", |event| {
                if let Update::ToolResult(output) = event {
                    errors.push(output.is_error);
                }
            })
            .await
            .unwrap();
        assert_eq!(errors, vec![true]);
        assert_eq!(provider.request_count(), 2);
    }

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigations",
                json!({"tasks":[task("one","code","Inspect")]}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_readonly_delegation(dirs(&home));
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut questions = 0;
    agent
        .turn_asking(
            "Inspect",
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
async fn combined_helper_limit_rejects_a_whole_batch_before_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let parent = MockStep::tool(
        "delegate_investigation",
        json!({"kind":"code","task":"One"}),
    )
    .tool_call(
        "delegate_investigations",
        json!({"tasks":[
            task("a","code","A"), task("b","tests","B"), task("c","review","C")
        ]}),
    );
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            parent,
            MockStep::text("Single report."),
            MockStep::text("Done."),
        ],
    ));
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home));
    let mut outputs = Vec::new();
    agent
        .turn("Inspect", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 2);
    assert!(!outputs[0].0);
    assert!(outputs[1].0 && outputs[1].1.contains("per-turn helper limit"));
    assert_eq!(provider.request_count(), 3);
    assert_eq!(budget.usage().unwrap().admitted_requests, 3);
}

#[tokio::test]
async fn shared_budget_failure_stops_parent_without_retrying_other_helpers() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks":[
                task("a","code","budget task alpha"), task("b","tests","budget task beta")
            ]}),
        ))
        .step(MockStep::text("Must not be sent."))
        .rule(MockRule::when_user_says("budget task alpha", MockStep::text("Alpha.")).times(1))
        .rule(MockRule::when_user_says("budget task beta", MockStep::text("Beta.")).times(1));
    let provider = provider(script);
    let budget = budget(2);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home));
    let error = agent
        .turn("Inspect", |_| {})
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("parallel helpers did not all finish"));
    assert!(error.contains("request_limit"));
    assert!(error.contains("no helper was retried"));
    assert_eq!(provider.request_count(), 2);
    assert_eq!(budget.usage().unwrap().admitted_requests, 2);
}

#[tokio::test]
async fn an_unknown_provider_outcome_is_reported_after_other_helpers_settle() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks":[
                task("a","code","unknown task alpha"), task("b","tests","unknown task beta")
            ]}),
        ))
        .step(MockStep::text("Must not be sent."))
        .rule(
            MockRule::when_user_says("unknown task alpha", MockStep::text("Alpha.").after_ms(150))
                .times(1),
        )
        .rule(
            MockRule::when_user_says(
                "unknown task beta",
                MockStep::fail(MockError::code("outcome_unknown")),
            )
            .times(1),
        );
    let provider = provider(script);
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home));
    let error = agent
        .turn("Inspect", |_| {})
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("a:completed"));
    assert!(error.contains("b:unknown(outcome_unknown)"));
    assert!(error.contains("no helper was retried"));
    assert_eq!(provider.request_count(), 3);
    let usage = budget.usage().unwrap();
    assert_eq!(usage.admitted_requests, 3);
    assert_eq!(usage.completed_requests, 2);
    assert_eq!(usage.failed_requests, 1);
}

#[tokio::test]
async fn interruption_cancels_both_helpers_and_does_not_retry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks":[
                task("a","code","cancel task alpha"), task("b","tests","cancel task beta")
            ]}),
        ))
        .step(MockStep::text("Must not be sent."))
        .rule(
            MockRule::when_user_says("cancel task alpha", MockStep::text("Alpha.").after_ms(5000))
                .times(1),
        )
        .rule(
            MockRule::when_user_says("cancel task beta", MockStep::text("Beta.").after_ms(5000))
                .times(1),
        );
    let provider = provider(script);
    let budget = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget.clone());
    agent.enable_readonly_delegation(dirs(&home));
    let token = CancellationToken::new();
    let signal = token.clone();
    let observed = budget.clone();
    let canceller = tokio::spawn(async move {
        let started = tokio::time::timeout(Duration::from_secs(5), async {
            while observed.usage().unwrap().in_flight_requests < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        signal.cancel();
        assert!(started.is_ok(), "both helpers did not start");
    });
    let result = agent
        .turn_asking_with_cancel("Inspect", |_| {}, false, |_| Answer::Unavailable, token)
        .await;
    canceller.await.unwrap();
    assert!(result.is_err());
    assert_eq!(provider.request_count(), 3);
    assert_eq!(budget.usage().unwrap().admitted_requests, 3);
    for request in &provider.requests()[1..] {
        let snapshot = request
            .system
            .iter()
            .find_map(|part| part.text.strip_prefix("Project root: ").map(str::to_string))
            .unwrap();
        assert!(!Path::new(&snapshot).exists());
    }
}
