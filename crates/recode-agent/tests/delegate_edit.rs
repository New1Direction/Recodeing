use async_trait::async_trait;
use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, Update};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{
    Answer, CancellationToken, Effect, EventStream, LlmError, ModelCaps, ModelRequest, Provider,
    Usage,
};
use recode_llm::{MockError, MockProvider, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Barrier;

struct SourceChangeProvider {
    inner: MockProvider,
    gate: Arc<Barrier>,
    calls: AtomicUsize,
}

#[async_trait]
impl Provider for SourceChangeProvider {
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
        if self.calls.fetch_add(1, Ordering::SeqCst) == 1 {
            self.gate.wait().await;
            self.gate.wait().await;
        }
        self.inner.stream(request, cancel).await
    }
}

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, Dirs) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let dirs = Dirs {
        home: home.clone(),
        config: root.join("private-config"),
        data: root.join("private-data"),
        cache: root.join("private-cache"),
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

fn proposal(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn editable_helper_returns_a_diff_without_changing_the_original() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    fs::create_dir(root.join("private-data")).unwrap();
    fs::write(
        root.join("private-data/secret.txt"),
        "PRIVATE_DELEGATE_TEST\n",
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Update hello.txt"})),
            MockStep::tool("read_file", json!({"path":"hello.txt"})),
            MockStep::tool(
                "write_file",
                json!({"path":"hello.txt","content":"after\n"}),
            ),
            MockStep::text("Updated the copy; no tests were run."),
            MockStep::text("I will review the proposal."),
        ],
    ));
    let shared = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(shared.clone());
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    agent
        .turn("PRIVATE_PARENT_CONTEXT: use the helper", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text(), output.data.clone()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert!(!outputs[0].0, "{}", outputs[0].1);
    let result = proposal(&outputs[0].1);
    assert_eq!(result["format"], "recode-edit-proposal@v5");
    let mode = if cfg!(unix) { "identical" } else { "unknown" };
    let mode_reason = (!cfg!(unix)).then_some("unsupported");
    assert_eq!(
        result["source_check"]["comparisons"],
        json!([
            {"content_comparison":"identical","unknown_reason":null,"mode_comparison":mode,"mode_unknown_reason":mode_reason}
        ])
    );
    assert_eq!(outputs[0].2["source_check"], result["source_check"]);
    assert!(result["model_usage"]["input_tokens"].is_null());
    assert!(result["model_usage"]["cost_micro_usd"].is_null());
    assert_eq!(result["model_requests"], json!({"started":3,"completed":3}));
    assert_eq!(
        outputs[0].2["model_requests"],
        json!({"started":3,"completed":3})
    );
    assert_eq!(result["helper_applied_to_source"], false);
    assert_eq!(result["tests_run"], false);
    assert_eq!(result["authenticated"], false);
    assert_eq!(result["diff_is_applicable_patch"], false);
    assert_eq!(result["changed_paths"], json!(["hello.txt"]));
    assert_eq!(result["changed_path_count"], 1);
    assert_eq!(result["tool_errors"], 0);
    assert_eq!(result["write_attempts"], 1);
    assert!(result["diff"].as_str().unwrap().contains("-before"));
    assert!(result["diff"].as_str().unwrap().contains("+after"));
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert!(result["snapshot"]["omitted_by_policy"].as_u64().unwrap() >= 1);
    assert_eq!(shared.usage().unwrap().admitted_requests, 5);
    let requests = provider.requests();
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|t| t.name == "delegate_edit" && t.effect == Effect::NonIdempotentEffect)
    );
    assert!(
        !requests[0]
            .tools
            .iter()
            .any(|t| t.name == "delegate_investigation")
    );
    assert!(requests[1].tools.iter().any(|t| t.name == "write_file"));
    assert!(!requests[1].tools.iter().any(|t| matches!(
        t.name.as_str(),
        "execute_command" | "delegate_edit" | "ask_choice"
    )));
    assert!(
        !serde_json::to_string(&requests[1])
            .unwrap()
            .contains("PRIVATE_PARENT_CONTEXT")
    );
    assert!(
        !serde_json::to_string(&requests)
            .unwrap()
            .contains("PRIVATE_DELEGATE_TEST")
    );
    let root_part = requests[1]
        .system
        .iter()
        .find_map(|p| p.text.strip_prefix("Project root: "))
        .unwrap();
    assert!(
        !Path::new(root_part).exists(),
        "temporary editable copy was not removed"
    );
    assert!(
        serde_json::to_string(&requests[4])
            .unwrap()
            .contains("-before")
    );
}

/// A helper is an agent inside the turn of another one, so what one turn needs counts twice. A thread of the runtime has
/// 2 MiB, and an unoptimized build needs the most. It ends the whole program when there is not enough.
#[test]
fn a_helper_leaves_room_on_the_stack() {
    const STACK: usize = 1536 * 1024;
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(editable_helper_returns_a_diff_without_changing_the_original)
        .unwrap()
        .join()
        .unwrap();
}

#[tokio::test]
async fn editable_helper_reports_when_the_source_changes_during_its_work() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    let gate = Arc::new(Barrier::new(2));
    let provider = Arc::new(SourceChangeProvider {
        inner: MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("delegate_edit", json!({"task":"Update hello.txt"})),
                MockStep::tool("read_file", json!({"path":"hello.txt"})).tool_call(
                    "write_file",
                    json!({"path":"hello.txt","content":"helper\n"}),
                ),
                MockStep::text("Proposal ready."),
                MockStep::text("Done."),
            ],
        ),
        gate: gate.clone(),
        calls: AtomicUsize::new(0),
    });
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(5));
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    let turn = agent.turn("Propose", |event| {
        if let Update::ToolResult(output) = event {
            outputs.push(proposal(&output.text()));
        }
    });
    let mutate = async {
        gate.wait().await;
        fs::write(root.join("hello.txt"), "user change\n").unwrap();
        gate.wait().await;
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(turn, mutate)
    })
    .await
    .unwrap();
    result.unwrap();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0]["changed_paths"], json!(["hello.txt"]));
    let mode = if cfg!(unix) { "identical" } else { "unknown" };
    let mode_reason = (!cfg!(unix)).then_some("unsupported");
    assert_eq!(
        outputs[0]["source_check"]["comparisons"],
        json!([
            {"content_comparison":"different","unknown_reason":null,"mode_comparison":mode,"mode_unknown_reason":mode_reason}
        ])
    );
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "user change\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn editable_helper_reports_source_permission_changes_without_mistaking_them_for_content_changes()
 {
    use std::os::unix::fs::PermissionsExt;

    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    fs::set_permissions(root.join("hello.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    let gate = Arc::new(Barrier::new(2));
    let provider = Arc::new(SourceChangeProvider {
        inner: MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("delegate_edit", json!({"task":"Update hello.txt"})),
                MockStep::tool("read_file", json!({"path":"hello.txt"})).tool_call(
                    "write_file",
                    json!({"path":"hello.txt","content":"helper\n"}),
                ),
                MockStep::text("Proposal ready."),
                MockStep::text("Done."),
            ],
        ),
        gate: gate.clone(),
        calls: AtomicUsize::new(0),
    });
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.set_budget(budget(5));
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    let turn = agent.turn("Propose", |event| {
        if let Update::ToolResult(output) = event {
            outputs.push(proposal(&output.text()));
        }
    });
    let mutate = async {
        gate.wait().await;
        fs::set_permissions(root.join("hello.txt"), fs::Permissions::from_mode(0o600)).unwrap();
        gate.wait().await;
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(turn, mutate)
    })
    .await
    .unwrap();
    result.unwrap();
    assert_eq!(outputs.len(), 1);
    assert_eq!(
        outputs[0]["source_check"]["comparisons"],
        json!([{
            "content_comparison":"identical", "unknown_reason":null,
            "mode_comparison":"different", "mode_unknown_reason":null
        }])
    );
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert_eq!(
        fs::metadata(root.join("hello.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[tokio::test]
async fn helper_request_counts_exclude_another_agent_sharing_its_budget() {
    let (_temp, root, home, dirs) = setup();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Review in the copy"})),
            MockStep::text("No changes needed.")
                .with_usage(Usage {
                    input: Some(10),
                    ..Usage::default()
                })
                .after_ms(250),
            MockStep::text("Done."),
        ],
    ));
    let other_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("Independent work completed.").with_usage(Usage {
                input: Some(500),
                ..Usage::default()
            }),
        ],
    ));
    let shared = budget(8);
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(shared.clone());
    agent.enable_edit_delegation(dirs);
    let mut other = Agent::new(other_provider, "mock", &root, &home).unwrap();
    other.set_budget(shared.clone());
    let mut outputs = Vec::new();
    let first = agent.turn("Propose", |event| {
        if let Update::ToolResult(output) = event {
            outputs.push(proposal(&output.text()));
        }
    });
    let second = async {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while provider.request_count() < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        other.turn("Independent request", |_| {}).await.unwrap();
    };
    let (result, ()) = tokio::join!(first, second);
    result.unwrap();
    assert_eq!(
        outputs[0]["model_requests"],
        json!({"started":1,"completed":1})
    );
    assert_eq!(outputs[0]["model_usage"]["input_tokens"], 10);
    assert_eq!(shared.usage().unwrap().admitted_requests, 4);
}

#[tokio::test]
async fn helper_usage_preserves_missing_counts_zero_and_overflow() {
    let cases = [
        (
            Usage {
                input: Some(10),
                output: Some(4),
                cache_read: Some(5),
                cache_write: Some(1),
                reasoning: Some(2),
                web_searches: None,
            },
            Usage {
                input: Some(20),
                output: Some(6),
                cache_read: Some(7),
                cache_write: Some(2),
                reasoning: Some(3),
                web_searches: None,
            },
            json!({"input_tokens":30,"output_tokens":10,"cache_read_tokens":12,
                   "cache_write_tokens":3,"reasoning_tokens":5,"cost_micro_usd":null}),
        ),
        (
            Usage {
                input: Some(10),
                output: Some(0),
                cache_read: Some(0),
                cache_write: Some(1),
                reasoning: Some(0),
                web_searches: None,
            },
            Usage {
                input: None,
                output: Some(0),
                cache_read: Some(0),
                cache_write: None,
                reasoning: Some(0),
                web_searches: None,
            },
            json!({"input_tokens":null,"output_tokens":0,"cache_read_tokens":0,
                   "cache_write_tokens":null,"reasoning_tokens":0,"cost_micro_usd":null}),
        ),
        (
            Usage {
                input: Some(u64::MAX),
                ..Usage::default()
            },
            Usage {
                input: Some(1),
                ..Usage::default()
            },
            json!({"input_tokens":null,"output_tokens":null,"cache_read_tokens":null,
                   "cache_write_tokens":null,"reasoning_tokens":null,"cost_micro_usd":null}),
        ),
    ];
    for (first, second, expected) in cases {
        let (_temp, root, home, dirs) = setup();
        fs::write(root.join("hello.txt"), "before\n").unwrap();
        let parent = Usage {
            input: Some(1000),
            output: Some(900),
            ..Usage::default()
        };
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("delegate_edit", json!({"task":"Read hello.txt"}))
                    .with_usage(parent),
                MockStep::tool("read_file", json!({"path":"hello.txt"})).with_usage(first),
                MockStep::text("Reviewed the copy.").with_usage(second),
                MockStep::text("Done.").with_usage(parent),
            ],
        ));
        let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
        agent.set_budget(budget(8));
        agent.enable_edit_delegation(dirs);
        let mut outputs = Vec::new();
        agent
            .turn("Propose", |event| {
                if let Update::ToolResult(output) = event {
                    outputs.push((proposal(&output.text()), output.data.clone()));
                }
            })
            .await
            .unwrap();
        assert_eq!(
            outputs[0].0["model_requests"],
            json!({"started":2,"completed":2})
        );
        assert_eq!(outputs[0].0["model_usage"], expected);
        assert_eq!(outputs[0].1["model_usage"], expected);
    }
}

#[tokio::test]
async fn editable_helper_cannot_replace_an_omitted_source_file() {
    let (_temp, root, home, dirs) = setup();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    fs::write(root.join("notes.txt"), &secret).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Update notes.txt"})),
            MockStep::tool(
                "write_file",
                json!({"path":"notes.txt","content":"replacement"}),
            ),
            MockStep::text("Write was refused."),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push(proposal(&output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs[0]["tool_errors"], 1);
    assert_eq!(outputs[0]["write_attempts"], 1);
    assert_eq!(outputs[0]["changed_path_count"], 0);
    assert_eq!(fs::read_to_string(root.join("notes.txt")).unwrap(), secret);
    assert!(
        !serde_json::to_string(&provider.requests())
            .unwrap()
            .contains(&secret)
    );
}

#[tokio::test]
async fn editable_helper_cannot_escape_the_copy_or_run_commands() {
    let (_temp, root, home, dirs) = setup();
    let source = root.join("original.txt");
    let marker = root.join("command-ran.txt");
    fs::write(&source, "PRIVATE_ORIGINAL_CONTENT\n").unwrap();
    let attempted_escape = MockStep::tool("write_file", json!({"path":source,"content":"changed"}))
        .tool_call("read_file", json!({"path":source}))
        .tool_call(
            "execute_command",
            json!({"command":format!("touch {}", marker.display())}),
        )
        .tool_call("delegate_edit", json!({"task":"Nested helper"}));
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Propose a change"})),
            attempted_escape,
            MockStep::text("The attempted calls were refused."),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push(proposal(&output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs[0]["tool_errors"], 4);
    assert_eq!(outputs[0]["write_attempts"], 1);
    assert_eq!(outputs[0]["changed_path_count"], 0);
    assert_eq!(
        fs::read_to_string(&source).unwrap(),
        "PRIVATE_ORIGINAL_CONTENT\n"
    );
    assert!(!marker.exists());
    assert!(
        !serde_json::to_string(&provider.requests())
            .unwrap()
            .contains("PRIVATE_ORIGINAL_CONTENT")
    );
}

#[tokio::test]
async fn editable_helper_refuses_assembling_a_secret_inside_the_copy() {
    let (_temp, root, home, dirs) = setup();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Update sample.txt"})),
            MockStep::tool(
                "write_file",
                json!({"path":"sample.txt","content":"sk-abc"}),
            ),
            MockStep::tool(
                "patch",
                json!({"dry_run":true, "edits":[{"path":"sample.txt","old_text":"abc","new_text":"abcdefghijklmnopqrstuvwxyz0123456789"}]}),
            ),
            MockStep::text("Stopped before writing secret."),
            MockStep::text("I will review the proposal."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push(proposal(&output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs[0]["tool_errors"], 1);
    assert!(!outputs[0].to_string().contains(&secret));
    assert!(
        !serde_json::to_string(&provider.requests())
            .unwrap()
            .contains(&secret)
    );
    assert!(!root.join("sample.txt").exists());
}

#[tokio::test]
async fn editable_helper_is_opt_in_and_requires_a_shared_budget() {
    let (_temp, root, home, dirs) = setup();
    for enabled in [false, true] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("delegate_edit", json!({"task":"Make a proposal"})),
                MockStep::text("Done."),
            ],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
        if enabled {
            agent.enable_edit_delegation(dirs.clone());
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
        assert_eq!(provider.request_count(), 2);
        assert!(errors[0].0);
        if enabled {
            assert!(
                errors[0]
                    .1
                    .contains("requires a shared model request limit")
            );
        }
        assert_eq!(
            provider.requests()[0]
                .tools
                .iter()
                .any(|t| t.name == "delegate_edit"),
            enabled
        );
    }
}

#[tokio::test]
async fn denying_the_delegation_prevents_the_helper_from_running() {
    let (_temp, root, home, dirs) = setup();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Propose a change"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_edit_delegation(dirs);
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
async fn editable_and_readonly_helpers_share_one_attempt_limit() {
    let (_temp, root, home, dirs) = setup();
    let first = MockStep::tool(
        "delegate_investigation",
        json!({"kind":"code","task":"Inspect"}),
    )
    .tool_call("delegate_edit", json!({"task":"Propose one"}))
    .tool_call("delegate_edit", json!({"task":"Propose two"}))
    .tool_call("delegate_edit", json!({"task":"Propose three"}));
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            first,
            MockStep::text("Investigation."),
            MockStep::text("Proposal one."),
            MockStep::text("Proposal two."),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs.clone());
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    agent
        .turn("Investigate", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs.len(), 4);
    assert!(outputs[..3].iter().all(|row| !row.0));
    assert!(outputs[3].0 && outputs[3].1.contains("per-turn helper limit"));
    assert_eq!(provider.request_count(), 5);
}

#[tokio::test]
async fn unknown_helper_outcome_stops_the_parent_without_retrying() {
    let (_temp, root, home, dirs) = setup();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Propose a change"})),
            MockStep::fail(MockError::code("outcome_unknown")),
            MockStep::text("Must not run."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_edit_delegation(dirs);
    let mut results = 0;
    let result = agent
        .turn("Propose", |event| {
            if matches!(event, Update::ToolResult(_)) {
                results += 1;
            }
        })
        .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("no work was retried")
    );
    assert_eq!(provider.request_count(), 2);
    assert_eq!(
        results, 0,
        "unknown outcomes do not return a proposal count"
    );
}

#[tokio::test]
async fn large_diff_is_bounded_and_does_not_invent_an_omitted_size() {
    let (_temp, root, home, dirs) = setup();
    fs::write(root.join("hello.txt"), "before\n").unwrap();
    let content = "new line with enough content\n".repeat(6000);
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("delegate_edit", json!({"task":"Propose a large change"})),
            MockStep::tool("read_file", json!({"path":"hello.txt"}))
                .tool_call("write_file", json!({"path":"hello.txt","content":content})),
            MockStep::text("Changed the copy."),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &home).unwrap();
    agent.set_budget(budget(6));
    agent.enable_edit_delegation(dirs);
    let mut outputs = Vec::new();
    agent
        .turn("Propose", |event| {
            if let Update::ToolResult(output) = event {
                outputs.push(proposal(&output.text()));
            }
        })
        .await
        .unwrap();
    assert_eq!(outputs[0]["changed_path_count"], 1);
    assert_eq!(outputs[0]["diff_truncated"], true);
    assert!(outputs[0]["diff_omitted_bytes"].is_null());
    assert!(outputs[0]["diff"].as_str().unwrap().len() <= 32 * 1024);
    assert_eq!(
        fs::read_to_string(root.join("hello.txt")).unwrap(),
        "before\n"
    );
}
