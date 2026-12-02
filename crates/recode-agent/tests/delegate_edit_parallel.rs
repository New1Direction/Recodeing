use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, Update};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Answer, CancellationToken, Effect};
use recode_llm::{MockError, MockProvider, MockRule, MockScript, MockStep};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, Dirs) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let dirs = Dirs {
        home: home.clone(),
        config: home.join("config"),
        data: home.join("data"),
        cache: home.join("cache"),
    };
    (temp, root, home, dirs)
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

fn task(id: &str, task: &str) -> Value {
    json!({"id":id,"task":task})
}

fn parallel(agent: &mut Agent, dirs: Dirs) {
    agent.enable_edit_delegation(dirs);
    agent.enable_parallel_edit_delegation().unwrap();
}

#[tokio::test]
async fn independent_helpers_overlap_and_return_separate_conflicting_proposals() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    fs::write(root.join(".env"), "PRIVATE_PARALLEL_EDIT\n").unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[
                task("alpha", "draft alpha"), task("beta", "draft beta")
            ]}),
        ))
        .step(MockStep::text("Both proposals need review."))
        .rule(
            MockRule::when_user_says(
                "draft alpha",
                MockStep::tool("read_file", json!({"path":"hello.txt"}))
                    .tool_call(
                        "write_file",
                        json!({"path":"hello.txt","content":"alpha\n"}),
                    )
                    .after_ms(600),
            )
            .times(1),
        )
        .rule(
            MockRule::when_user_says(
                "draft beta",
                MockStep::tool("read_file", json!({"path":"hello.txt"}))
                    .tool_call("write_file", json!({"path":"hello.txt","content":"beta\n"}))
                    .after_ms(300),
            )
            .times(1),
        )
        .rule(
            MockRule::when_tool_result_has("wrote 6 bytes", MockStep::text("Alpha drafted."))
                .times(1),
        )
        .rule(
            MockRule::when_tool_result_has("wrote 5 bytes", MockStep::text("Beta drafted."))
                .times(1),
        );
    let provider = Arc::new(MockProvider::new("mock", script));
    let shared = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(shared.clone());
    parallel(&mut agent, dirs);
    let mut outputs = Vec::new();
    let observed = shared.clone();
    let monitor = async move {
        tokio::time::timeout(Duration::from_secs(5), async {
            while observed.usage().unwrap().in_flight_requests < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok()
    };
    let turn = agent.turn("Coordinate privately", |event| {
        if let Update::ToolResult(output) = event {
            outputs.push((output.is_error, output.text(), output.data.clone()));
        }
    });
    let (result, overlap) = tokio::join!(turn, monitor);
    result.unwrap();
    assert!(overlap, "helper model requests did not overlap");
    assert_eq!(outputs.len(), 1);
    assert!(!outputs[0].0, "{}", outputs[0].1);
    let batch: Value = serde_json::from_str(&outputs[0].1).unwrap();
    assert_eq!(batch["format"], "recode-edit-batch@v5");
    assert_eq!(batch["reports_untrusted"], true);
    assert_eq!(batch["helper_applied_to_source"], false);
    assert_eq!(batch["same_starting_snapshot"], true);
    assert_eq!(batch["overlap"]["exact_paths_only"], true);
    assert_eq!(batch["overlap"]["path_count"], 1);
    assert_eq!(batch["overlap"]["paths_omitted"], 0);
    assert_eq!(
        batch["overlap"]["paths"],
        json!([{"path":"hello.txt","helpers":["alpha","beta"],
                "content_comparison":"different","unknown_reason":null}])
    );
    assert_eq!(outputs[0].2["overlap"], batch["overlap"]);
    assert_eq!(batch["results"][0]["id"], "alpha");
    assert_eq!(batch["results"][1]["id"], "beta");
    let mode = if cfg!(unix) { "identical" } else { "unknown" };
    let mode_reason = (!cfg!(unix)).then_some("unsupported");
    for (index, own, other) in [(0, "+alpha", "+beta"), (1, "+beta", "+alpha")] {
        let proposal = &batch["results"][index]["proposal"];
        assert_eq!(proposal["format"], "recode-edit-proposal@v5");
        assert_eq!(proposal["changed_paths"], json!(["hello.txt"]));
        assert_eq!(
            proposal["source_check"]["comparisons"],
            json!([
                {"content_comparison":"identical","unknown_reason":null,"mode_comparison":mode,"mode_unknown_reason":mode_reason}
            ])
        );
        assert_eq!(
            proposal["model_requests"],
            json!({"started":2,"completed":2})
        );
        let diff = proposal["diff"].as_str().unwrap();
        assert!(diff.contains("-before") && diff.contains(own));
        assert!(!diff.contains(other));
    }
    assert_eq!(outputs[0].2["parallel"], true);
    assert_eq!(shared.usage().unwrap().admitted_requests, 6);
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
    let requests = provider.requests();
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|t| t.name == "delegate_edits" && t.effect == Effect::NonIdempotentEffect)
    );
    let mut copies = BTreeSet::new();
    for request in requests.iter().filter(|request| {
        !request
            .tools
            .iter()
            .any(|tool| tool.name == "delegate_edits")
    }) {
        assert!(!request.tools.iter().any(|t| matches!(
            t.name.as_str(),
            "execute_command" | "delegate_edit" | "delegate_edits"
        )));
        let text = serde_json::to_string(request).unwrap();
        assert!(!text.contains("PRIVATE_PARALLEL_EDIT"));
        assert!(!text.contains("Coordinate privately"));
        let path = request
            .system
            .iter()
            .find_map(|part| part.text.strip_prefix("Project root: "))
            .unwrap();
        copies.insert(path.to_string());
    }
    assert_eq!(copies.len(), 2);
    for copy in copies {
        assert!(!Path::new(&copy).exists());
    }
}

#[tokio::test]
async fn overlapping_proposals_with_identical_bytes_are_identified() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[task("a","same alpha"),task("b","same beta")]}),
        ))
        .step(MockStep::text("Done."))
        .rule(
            MockRule::when_user_says(
                "same alpha",
                MockStep::tool("read_file", json!({"path":"hello.txt"}))
                    .tool_call("write_file", json!({"path":"hello.txt","content":"same\n"})),
            )
            .times(1),
        )
        .rule(
            MockRule::when_user_says(
                "same beta",
                MockStep::tool("read_file", json!({"path":"hello.txt"}))
                    .tool_call("write_file", json!({"path":"hello.txt","content":"same\n"})),
            )
            .times(1),
        )
        .rule(
            MockRule::when_tool_result_has("wrote 5 bytes", MockStep::text("Done in copy."))
                .times(2),
        );
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    parallel(&mut agent, dirs);
    let mut output = None;
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(result) = event {
                output = Some(serde_json::from_str::<Value>(&result.text()).unwrap());
            }
        })
        .await
        .unwrap();
    let batch = output.unwrap();
    assert_eq!(
        batch["overlap"]["paths"][0]["content_comparison"],
        "identical"
    );
    assert!(batch["overlap"]["paths"][0]["unknown_reason"].is_null());
    assert_eq!(batch["overlap"]["comparison_authenticated"], false);
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[tokio::test]
async fn patch_refuses_assembled_secrets_inside_parallel_copies() {
    let (_temp, root, home, dirs) = setup();
    let first = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let second = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456788");
    let script = MockScript::new()
        .step(MockStep::tool("delegate_edits", json!({"tasks":[task("a","secret alpha"),task("b","secret beta")]})))
        .step(MockStep::text("Done."))
        .rule(MockRule::when_user_says("secret alpha", MockStep::tool("write_file", json!({"path":"sample.txt","content":"sk-abc"}))).times(1))
        .rule(MockRule::when_user_says("secret beta", MockStep::tool("write_file", json!({"path":"sample.txt","content":"sk-abc"}))).times(1))
        .rule(MockRule::when_tool_result_has("/work/sample.txt", MockStep::tool("patch", json!({
            "dry_run":true, "edits":[{"path":"sample.txt","old_text":"abc","new_text":"abcdefghijklmnopqrstuvwxyz0123456789"}]
        }))).times(1))
        .rule(MockRule::when_tool_result_has("/edit-work-1/sample.txt", MockStep::tool("patch", json!({
            "dry_run":true, "edits":[{"path":"sample.txt","old_text":"abc","new_text":"abcdefghijklmnopqrstuvwxyz0123456788"}]
        }))).times(1))
        .rule(MockRule::when_tool_result_has("credential-like", MockStep::text("Blocked secret assembly.")).times(2));
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(10));
    parallel(&mut agent, dirs);
    let mut output = None;
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(result) = event {
                output = Some(serde_json::from_str::<Value>(&result.text()).unwrap());
            }
        })
        .await
        .unwrap();
    let batch = output.unwrap();
    assert_eq!(batch["results"][0]["proposal"]["tool_errors"], 1);
    assert_eq!(batch["results"][1]["proposal"]["tool_errors"], 1);
    let result = batch.to_string();
    assert!(!result.contains(&first) && !result.contains(&second));
    let sent = serde_json::to_string(&provider.requests()).unwrap();
    assert!(!sent.contains(&first) && !sent.contains(&second));
    assert!(!root.join("sample.txt").exists());
}

#[tokio::test]
async fn parallel_editing_is_separately_opted_in_and_needs_a_budget() {
    let (_temp, root, home, dirs) = setup();
    let tasks = json!({"tasks":[task("a","first"),task("b","second")]});
    for enabled in [false, true] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("delegate_edits", tasks.clone()),
                MockStep::text("Done."),
            ],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
        assert!(agent.enable_parallel_edit_delegation().is_err());
        agent.enable_edit_delegation(dirs.clone());
        if enabled {
            agent.enable_parallel_edit_delegation().unwrap();
        }
        let mut errors = Vec::new();
        agent
            .turn("Propose", |event| {
                if let Update::ToolResult(output) = event {
                    errors.push((output.is_error, output.text()));
                }
            })
            .await
            .unwrap();
        assert!(errors[0].0);
        assert_eq!(provider.request_count(), 2);
        assert_eq!(
            provider.requests()[0]
                .tools
                .iter()
                .any(|t| t.name == "delegate_edits"),
            enabled
        );
        if enabled {
            assert!(
                errors[0]
                    .1
                    .contains("requires a shared model request limit")
            );
        }
    }
}

#[tokio::test]
async fn overlap_counts_include_paths_omitted_from_individual_proposal_lists() {
    let (_temp, root, home, dirs) = setup();
    let mut alpha = MockStep::default();
    let mut beta = MockStep::default();
    for index in 0..66 {
        let path = format!("file-{index:03}.txt");
        alpha = alpha.tool_call("write_file", json!({"path":path,"content":"a"}));
        beta = beta.tool_call("write_file", json!({"path":path,"content":"b"}));
    }
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[
                task("alpha","many alpha"),task("beta","many beta")
            ]}),
        ))
        .step(MockStep::text("Done."))
        .rule(MockRule::when_user_says("many alpha", alpha).times(1))
        .rule(MockRule::when_user_says("many beta", beta).times(1))
        .rule(
            MockRule::when_tool_result_has("wrote 1 bytes", MockStep::text("Changes proposed."))
                .times(2),
        );
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    parallel(&mut agent, dirs);
    let mut output = None;
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(result) = event {
                output = Some(serde_json::from_str::<Value>(&result.text()).unwrap());
            }
        })
        .await
        .unwrap();
    let batch = output.unwrap();
    assert_eq!(batch["overlap"]["path_count"], 66);
    assert_eq!(batch["overlap"]["paths_omitted"], 2);
    assert_eq!(batch["overlap"]["paths"].as_array().unwrap().len(), 64);
    assert_eq!(batch["overlap"]["paths"][0]["path"], "file-000.txt");
    assert_eq!(batch["overlap"]["paths"][63]["path"], "file-063.txt");
    for index in 0..2 {
        assert_eq!(
            batch["results"][index]["proposal"]["changed_path_count"],
            66
        );
        assert_eq!(batch["results"][index]["proposal"]["paths_omitted"], 2);
    }
    assert!(!root.join("file-000.txt").exists());
}

#[tokio::test]
async fn invalid_or_denied_batches_dispatch_no_helpers() {
    let (_temp, root, home, dirs) = setup();
    let invalid = MockStep::tool("delegate_edits", json!({"tasks":[task("x","one")]}))
        .tool_call(
            "delegate_edits",
            json!({"tasks":[task("x","one"),task("x","two")]}),
        )
        .tool_call(
            "delegate_edits",
            json!({"tasks":[task("bad!","one"),task("ok","two")]}),
        )
        .tool_call(
            "delegate_edits",
            json!({"tasks":[task("a","one"),task("b","two"),task("c","three"),task("d","four")]}),
        );
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![invalid, MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    parallel(&mut agent, dirs.clone());
    let mut errors = 0;
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(output) = event {
                assert!(output.is_error);
                errors += 1;
            }
        })
        .await
        .unwrap();
    assert_eq!(errors, 4);
    assert_eq!(provider.request_count(), 2);

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_edits",
                json!({"tasks":[task("a","one"),task("b","two")]}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    parallel(&mut agent, dirs);
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let mut questions = 0;
    agent
        .turn_asking(
            "Propose",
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
async fn parallel_batches_share_the_per_turn_attempt_limit() {
    let (_temp, root, home, dirs) = setup();
    let first = MockStep::tool("delegate_edit", json!({"task":"single proposal"})).tool_call(
        "delegate_edits",
        json!({"tasks":[task("a","one"),task("b","two"),task("c","three")]}),
    );
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            first,
            MockStep::text("Single proposal complete."),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    parallel(&mut agent, dirs);
    let mut results = Vec::new();
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(output) = event {
                results.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 2);
    assert!(!results[0].0);
    assert!(results[1].0 && results[1].1.contains("per-turn helper limit"));
    assert_eq!(provider.request_count(), 3);
}

#[tokio::test]
async fn budget_exhaustion_waits_for_the_admitted_helper_without_retry() {
    let (_temp, root, home, dirs) = setup();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[task("a","admitted alpha"),task("b","refused beta")]}),
        ))
        .step(MockStep::text("Must not run."))
        .rule(
            MockRule::when_user_says(
                "admitted alpha",
                MockStep::text("Alpha done.").after_ms(200),
            )
            .times(1),
        )
        .rule(MockRule::when_user_says("refused beta", MockStep::text("Must not run.")).times(1));
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(2));
    parallel(&mut agent, dirs);
    let mut outputs = 0;
    let error = agent
        .turn("Propose", |event| {
            if matches!(event, Update::ToolResult(_)) {
                outputs += 1;
            }
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("a:completed"));
    assert!(error.contains("b:failed(request_limit)"));
    assert!(error.contains("no helper was retried"));
    assert_eq!(outputs, 0);
    assert_eq!(provider.request_count(), 2);
}

#[tokio::test]
async fn oversized_batch_stops_after_helpers_without_returning_or_retrying() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    let large_file = "\"".repeat(32 * 1024);
    let large_summary = "\"".repeat(16 * 1024);
    let mut script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[
                task("a","large alpha"),task("b","large beta"),task("c","large gamma")
            ]}),
        ))
        .step(MockStep::text("Must not run."));
    for label in ["large alpha", "large beta", "large gamma"] {
        script = script.rule(
            MockRule::when_user_says(
                label,
                MockStep::tool("read_file", json!({"path":"hello.txt"})).tool_call(
                    "write_file",
                    json!({"path":"hello.txt","content":large_file}),
                ),
            )
            .times(1),
        );
    }
    script = script.rule(
        MockRule::when_tool_result_has("wrote 32768 bytes", MockStep::text(large_summary)).times(3),
    );
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(10));
    parallel(&mut agent, dirs);
    let mut outputs = 0;
    let error = agent
        .turn("Propose", |event| {
            if matches!(event, Update::ToolResult(_)) {
                outputs += 1;
            }
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("exceeded its 256 KiB result limit"));
    assert!(error.contains("no proposal was returned and no helper was retried"));
    assert_eq!(outputs, 0);
    assert_eq!(provider.request_count(), 7);
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[tokio::test]
async fn one_helper_cannot_write_to_another_helpers_copy() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[task("a","edit alpha"),task("b","escape beta")]}),
        ))
        .step(MockStep::text("Done."))
        .rule(
            MockRule::when_user_says(
                "edit alpha",
                MockStep::tool("read_file", json!({"path":"hello.txt"})).tool_call(
                    "write_file",
                    json!({"path":"hello.txt","content":"alpha\n"}),
                ),
            )
            .times(1),
        )
        .rule(
            MockRule::when_user_says(
                "escape beta",
                MockStep::tool(
                    "write_file",
                    json!({"path":"../work/hello.txt","content":"intrusion"}),
                ),
            )
            .times(1),
        )
        .rule(
            MockRule::when_tool_result_has("wrote 6 bytes", MockStep::text("Alpha done.")).times(1),
        )
        .rule(
            MockRule::when_tool_result_has(
                "parent traversal is not allowed",
                MockStep::text("Escape denied."),
            )
            .times(1),
        );
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    parallel(&mut agent, dirs);
    let mut output = None;
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(result) = event {
                output = Some(serde_json::from_str::<Value>(&result.text()).unwrap());
            }
        })
        .await
        .unwrap();
    let batch = output.unwrap();
    assert!(
        batch["results"][0]["proposal"]["diff"]
            .as_str()
            .unwrap()
            .contains("+alpha")
    );
    assert_eq!(batch["results"][1]["proposal"]["tool_errors"], 1);
    assert_eq!(batch["results"][1]["proposal"]["changed_path_count"], 0);
    assert_eq!(batch["overlap"]["path_count"], 0);
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[tokio::test]
async fn unknown_batch_outcome_waits_for_other_helpers_and_does_not_retry() {
    let (_temp, root, home, dirs) = setup();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[task("a","finish alpha"),task("b","fail beta")]}),
        ))
        .step(MockStep::text("Must not run."))
        .rule(
            MockRule::when_user_says("finish alpha", MockStep::text("Alpha done.").after_ms(300))
                .times(1),
        )
        .rule(
            MockRule::when_user_says(
                "fail beta",
                MockStep::fail(MockError::code("outcome_unknown")).after_ms(50),
            )
            .times(1),
        );
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    parallel(&mut agent, dirs);
    let mut outputs = 0;
    let error = agent
        .turn("Propose", |event| {
            if matches!(event, Update::ToolResult(_)) {
                outputs += 1;
            }
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("a:completed"));
    assert!(error.contains("b:unknown(outcome_unknown)"));
    assert!(error.contains("no proposal was returned and no helper was retried"));
    assert_eq!(outputs, 0);
    assert_eq!(provider.request_count(), 3);
    for request in provider.requests().iter().skip(1) {
        let copy = request
            .system
            .iter()
            .find_map(|part| part.text.strip_prefix("Project root: "))
            .unwrap();
        assert!(
            !Path::new(copy).exists(),
            "failed batch left its temporary copy"
        );
    }
}

#[tokio::test]
async fn cancellation_stops_both_helpers_without_returning_partial_proposals() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks":[task("a","slow alpha"),task("b","slow beta")]}),
        ))
        .step(MockStep::text("Must not run."))
        .rule(
            MockRule::when_user_says("slow alpha", MockStep::text("Alpha.").after_ms(3000))
                .times(1),
        )
        .rule(
            MockRule::when_user_says("slow beta", MockStep::text("Beta.").after_ms(3000)).times(1),
        );
    let provider = Arc::new(MockProvider::new("mock", script));
    let shared = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(shared.clone());
    parallel(&mut agent, dirs);
    let cancel = CancellationToken::new();
    let monitor_cancel = cancel.clone();
    let monitor = async move {
        let ready = tokio::time::timeout(Duration::from_secs(5), async {
            while shared.usage().unwrap().in_flight_requests < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();
        monitor_cancel.cancel();
        ready
    };
    let mut outputs = 0;
    let turn = agent.turn_asking_with_cancel(
        "Propose",
        |event| {
            if matches!(event, Update::ToolResult(_)) {
                outputs += 1;
            }
        },
        false,
        |_| Answer::Unavailable,
        cancel,
    );
    let (result, ready) = tokio::join!(turn, monitor);
    assert!(ready);
    assert!(result.is_err());
    assert_eq!(outputs, 0);
    assert_eq!(provider.request_count(), 3);
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
    for request in provider.requests().iter().skip(1) {
        let copy = request
            .system
            .iter()
            .find_map(|part| part.text.strip_prefix("Project root: "))
            .unwrap();
        assert!(
            !Path::new(copy).exists(),
            "cancelled batch left its temporary copy"
        );
    }
}
