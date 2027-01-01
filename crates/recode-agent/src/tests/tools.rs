//! Unit tests of tool calls: hashes, warnings, outcomes, swarm paths and patches.

use crate::*;

#[test]
fn request_hash_covers_the_exact_schema_without_weakening_other_scans() {
    let mut request = ModelRequest::simple("mock", Channel::Main, "system", Vec::new());
    let mut tool = ToolSpec::builtin(
        "mcp__local__inspect",
        "Inspect",
        serde_json::json!({"type":"object", "properties": {
            "api_key":{"type":"string", "description":"Reference one"}
        }}),
        recode_core::Effect::NonIdempotentEffect,
    );
    tool.source = recode_core::ToolSource::Mcp {
        server: "local".into(),
    };
    request.tools.push(tool);
    let first = checked_history::CheckedHistory::default()
        .check(&mut request)
        .unwrap();
    request.tools[0].input_schema["properties"]["api_key"]["description"] =
        serde_json::json!("Reference two");
    let second = checked_history::CheckedHistory::default()
        .check(&mut request)
        .unwrap();
    assert_ne!(first, second, "the actual schema must be hashed");

    request.tools[0].source = recode_core::ToolSource::Builtin;
    assert!(matches!(
        checked_history::CheckedHistory::default().check(&mut request),
        Err(AgentError::Redaction)
    ));
    request.tools[0].source = recode_core::ToolSource::Mcp {
        server: "local".into(),
    };
    request
        .system
        .push(SystemPart::stable(format!("sk-{}", "j".repeat(32))));
    assert!(matches!(
        checked_history::CheckedHistory::default().check(&mut request),
        Err(AgentError::Redaction)
    ));
}

#[test]
fn context_warning_uses_only_observed_nonoverflowing_lower_bounds() {
    let usage = recode_core::Usage {
        input: Some(40),
        cache_read: Some(50),
        cache_write: None,
        ..recode_core::Usage::default()
    };
    let saved = context_warning(&usage, Some(100), true).unwrap();
    assert!(saved.contains("recode compact"));
    assert!(
        saved.contains("bounce.enabled"),
        "it is turned off: {saved}"
    );
    assert!(
        context_warning(&usage, Some(100), false)
            .unwrap()
            .contains("not saved")
    );
    assert!(context_warning(&usage, Some(101), true).is_none());
    assert!(context_warning(&usage, None, true).is_none());
    assert!(context_warning(&recode_core::Usage::default(), Some(100), true).is_none());
    assert!(
        context_warning(
            &recode_core::Usage {
                input: Some(u64::MAX),
                cache_read: Some(1),
                ..recode_core::Usage::default()
            },
            Some(100),
            true,
        )
        .is_none()
    );
}

#[tokio::test]
async fn a_crashed_tool_worker_stops_the_turn_with_an_unknown_outcome() {
    let result = run_tool_worker("execute_command", || {
        panic!("simulated worker crash after a possible effect")
    })
    .await;
    assert!(
        matches!(result, Err(AgentError::Session(message)) if message.contains("outcome is unknown") && message.contains("execute_command"))
    );
}

#[test]
fn an_unknown_command_outcome_stops_the_turn() {
    let output = ToolOutput::error("cannot capture command output")
        .with_data(serde_json::json!({"outcome_unknown":true}));
    assert!(
        matches!(require_known_tool_outcome(output, "execute_command"), Err(AgentError::Session(message)) if message.contains("outcome is unknown") && message.contains("execute_command"))
    );
    assert!(require_known_tool_outcome(ToolOutput::error("ordinary failure"), "read_file").is_ok());
    let partial = ToolOutput::error("details withheld").with_data(serde_json::json!({
        "outcome_unknown": true, "error": "patch_outcome_unknown"
    }));
    let message = require_known_tool_outcome(partial, "patch")
        .unwrap_err()
        .to_string();
    assert!(message.contains("some files may already have changed"));
    assert!(!message.contains("details withheld"));
    let untrusted = ToolOutput::error("private details").with_data(serde_json::json!({
        "outcome_unknown": true, "error": "private_fixture"
    }));
    let message = require_known_tool_outcome(untrusted, "bad\nname")
        .unwrap_err()
        .to_string();
    assert!(message.contains("`unknown`"));
    assert!(!message.contains("private_fixture") && !message.contains("private details"));
}

#[tokio::test]
async fn swarm_roles_refuse_restricted_paths_in_multi_file_calls() {
    use recode_llm::{MockProvider, MockStep};

    for dry_run in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        let file = root.join("node_modules/hidden.txt");
        std::fs::write(&file, "fixture-private").unwrap();
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool(
                    "patch",
                    serde_json::json!({
                        "dry_run": dry_run,
                        "edits": [{
                            "path":"node_modules/hidden.txt", "old_text":"fixture-private", "new_text":"changed"
                        }]
                    }),
                ),
                MockStep::text("Done."),
            ],
        ));
        let mut agent = Agent::new(provider.clone(), "model", &root, temp.path()).unwrap();
        agent.profile = AgentProfile::Builder;
        agent.turn("Update the file", |_| {}).await.unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "fixture-private");
        assert!(matches!(
            &provider.requests()[1].messages.last().unwrap().blocks[0],
            Block::ToolResult { is_error: true, .. }
        ));
    }
}

#[tokio::test]
async fn swarm_paths_are_checked_relative_to_the_workspace_root() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("target/project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let file = root.join("note.txt");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "write_file",
                serde_json::json!({"path":file,"content":"ok"}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", &root, temp.path()).unwrap();
    agent.profile = AgentProfile::Builder;
    agent.turn("Write the note", |_| {}).await.unwrap();
    assert_eq!(std::fs::read_to_string(file).unwrap(), "ok");
}

#[tokio::test]
async fn shell_fallback_telemetry_records_preceding_dedicated_tool_failure() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", serde_json::json!({"path": "missing.txt"})),
            MockStep::tool(
                "execute_command",
                serde_json::json!({"command": "printf fallback > created.txt"}),
            ),
            MockStep::tool("execute_command", serde_json::json!({"command": "ls"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", &root, temp.path()).unwrap();

    let mut cmd_datas = Vec::new();
    agent
        .turn("inspect and fallback", |update| {
            if let Update::ToolResult(out) = update
                && out.data.get("shell_writes_detected").is_some()
            {
                cmd_datas.push(out.data.clone());
            }
        })
        .await
        .unwrap();

    assert_eq!(cmd_datas.len(), 2);
    assert_eq!(cmd_datas[0]["shell_writes_detected"], true);
    assert_eq!(
        cmd_datas[0]["changed_files"]["added"],
        serde_json::json!(["created.txt"])
    );
    assert_eq!(cmd_datas[0]["shell_fallback_after"]["tool"], "read_file");
    assert!(
        cmd_datas[0]["shell_fallback_after"]["reason"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    // Standalone execute_command without a preceding dedicated failure does not carry fallback info.
    assert_eq!(cmd_datas[1]["shell_writes_detected"], false);
    assert!(cmd_datas[1].get("shell_fallback_after").is_none());
}

#[tokio::test]
async fn a_command_that_times_out_is_reported_and_the_run_goes_on() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "execute_command",
                serde_json::json!({"command": "sleep 30", "timeout_ms": 300}),
            ),
            MockStep::tool(
                "execute_command",
                serde_json::json!({"command": "echo next"}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", &root, temp.path()).unwrap();
    let mut results = Vec::new();
    agent
        .turn("search the project", |update| {
            if let Update::ToolResult(out) = update {
                results.push((out.is_error, out.text()));
            }
        })
        .await
        .unwrap();

    assert_eq!(results.len(), 2, "{results:?}");
    assert!(
        results[0].0
            && results[0]
                .1
                .contains("timed out after 300 ms and was stopped")
    );
    assert!(!results[1].0 && results[1].1.contains("next"));
}

#[tokio::test]
async fn direct_patch_succeeds_in_free_mode_after_read_and_requires_review_id_in_ask() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let file = root.join("hello.txt");
    std::fs::write(&file, "hello world\n").unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", serde_json::json!({"path": "hello.txt"})),
            MockStep::tool(
                "patch",
                serde_json::json!({
                    "dry_run": false,
                    "edits": [{"path": "hello.txt", "old_text": "world", "new_text": "recode"}]
                }),
            ),
            MockStep::text("Patched."),
        ],
    ));
    let mut free_agent = Agent::new(provider, "model", &root, temp.path()).unwrap();
    free_agent.turn("patch hello", |_| {}).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello recode\n");

    // In Ask mode, direct patch without review_id is rejected even after read_file.
    let ask_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", serde_json::json!({"path": "hello.txt"})),
            MockStep::tool(
                "patch",
                serde_json::json!({
                    "dry_run": false,
                    "edits": [{"path": "hello.txt", "old_text": "recode", "new_text": "blocked"}]
                }),
            ),
            MockStep::text("Rejected."),
        ],
    ));
    let mut ask_agent = Agent::new(ask_provider, "model", &root, temp.path()).unwrap();
    ask_agent.set_gate_mode(GateMode::Ask).unwrap();
    ask_agent.turn("patch hello", |_| {}).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello recode\n");
}

#[tokio::test]
async fn review_id_only_patch_refreshes_hash_for_subsequent_direct_patch() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let file = root.join("hello.txt");
    std::fs::write(&file, "hello one\n").unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", serde_json::json!({"path": "hello.txt"})),
            MockStep::tool(
                "patch",
                serde_json::json!({
                    "dry_run": true,
                    "edits": [{"path": "hello.txt", "old_text": "one", "new_text": "two"}]
                }),
            ),
            // Omitting `edits` and applying purely with `review_id` must still refresh hashes.
            MockStep::tool(
                "patch",
                serde_json::json!({
                    "dry_run": false,
                    "review_id": "$review_id"
                }),
            ),
            // Subsequent direct patch without re-reading must succeed using the refreshed hash.
            MockStep::tool(
                "patch",
                serde_json::json!({
                    "dry_run": false,
                    "edits": [{"path": "hello.txt", "old_text": "two", "new_text": "three"}]
                }),
            ),
            MockStep::text("Patched cleanly."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &root, temp.path()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    agent.turn("patch twice", |_| {}).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello three\n");
}

#[tokio::test]
async fn write_file_create_allows_immediate_direct_patch() {
    use recode_llm::{MockProvider, MockStep};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let file = root.join("created.txt");

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "write_file",
                serde_json::json!({"path": "created.txt", "content": "alpha\n"}),
            ),
            MockStep::tool(
                "patch",
                serde_json::json!({
                    "dry_run": false,
                    "edits": [{"path": "created.txt", "old_text": "alpha", "new_text": "beta"}]
                }),
            ),
            MockStep::text("Updated created file."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", &root, temp.path()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    agent.turn("create and patch", |_| {}).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "beta\n");
}
