use recode_agent::{Agent, AgentError, Update};
use recode_core::{Block, StopReason};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::sync::Arc;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

#[tokio::test]
async fn interactive_turns_keep_the_prior_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("First answer"),
            MockStep::text("Second answer"),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("First question", |_| {}).await.unwrap();
    agent.turn("Follow-up", |_| {}).await.unwrap();
    let requests = provider.requests();
    let messages = &requests[1].messages;
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].text(), "First question");
    assert_eq!(messages[1].text(), "First answer");
    assert_eq!(messages[2].text(), "Follow-up");
}

#[tokio::test]
async fn reads_a_file_writes_a_change_and_returns_a_final_answer() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("hello.txt"), "before\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"hello.txt"})),
            MockStep::tool(
                "write_file",
                json!({"path":"hello.txt", "content":"after\n"}),
            ),
            MockStep::text("Updated the file."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let mut text = String::new();
    agent
        .turn("Update hello.txt", |event| {
            if let Update::Text(delta) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(text, "Updated the file.");
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    let read_result = requests[1].messages.last().unwrap();
    assert!(
        matches!(&read_result.blocks[0], Block::ToolResult { is_error: false, parts, .. } if format!("{parts:?}").contains("1: before"))
    );
    let write_result = requests[2].messages.last().unwrap();
    assert!(matches!(
        &write_result.blocks[0],
        Block::ToolResult {
            is_error: false,
            ..
        }
    ));
}

#[tokio::test]
async fn runs_foreground_commands_and_blocks_a_guarded_write() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".env"), "original\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("execute_command", json!({"command":"printf hello"})).tool_call(
                "execute_command",
                json!({"command":"printf changed > .env"}),
            ),
            MockStep::text("Commands finished."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Run the checks", |_| {}).await.unwrap();
    let requests = provider.requests();
    let results = &requests[1].messages.last().unwrap().blocks;
    assert!(
        matches!(&results[0], Block::ToolResult { is_error: false, parts, .. } if format!("{parts:?}").contains("hello"))
    );
    assert!(matches!(
        &results[1],
        Block::ToolResult { is_error: true, .. }
    ));
    assert_eq!(
        fs::read_to_string(dir.path().join(".env")).unwrap(),
        "original\n"
    );
}

#[tokio::test]
async fn ask_mode_respects_the_persons_answer() {
    use recode_core::Answer;
    use recode_core::config::GateMode;

    let dir = tempfile::tempdir().unwrap();
    for (answer, should_exist) in [("no", false), ("yes", true)] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool("write_file", json!({"path":"answer.txt","content":"ok"})),
                MockStep::text("Finished."),
            ],
        ));
        let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
        agent.set_gate_mode(GateMode::Ask).unwrap();
        let mut questions = 0;
        agent
            .turn_asking(
                "Write the file",
                |_| {},
                true,
                |_| {
                    questions += 1;
                    Answer::Chose {
                        value: answer.into(),
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(questions, 1);
        assert_eq!(dir.path().join("answer.txt").exists(), should_exist);
    }
}

#[tokio::test]
async fn search_honors_ignore_rules_and_skips_protected_files() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(dir.path().join("ignored.txt"), "needle in ignored file\n").unwrap();
    fs::write(dir.path().join(".env"), "needle in secret file\n").unwrap();
    fs::write(dir.path().join("source.rs"), "first\nneedle in source\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("search_code", json!({"pattern":"needle"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Find needle", |_| {}).await.unwrap();
    let requests = provider.requests();
    let result = format!("{:?}", requests[1].messages.last().unwrap().blocks);
    assert!(result.contains("source.rs:2"));
    assert!(!result.contains("ignored.txt"));
    assert!(!result.contains("secret file"));
}

#[tokio::test]
async fn blocks_secret_paths_traversal_and_unknown_tools() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join(".env"), "TOP_SECRET=secret\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":".env"}))
                .tool_call(
                    "write_file",
                    json!({"path":"../escape.txt", "content":"bad"}),
                )
                .tool_call("unknown_tool", json!({"command":"echo bad"})),
            MockStep::text("Those operations were blocked."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &project, &project).unwrap();
    agent.turn("Try the tools", |_| {}).await.unwrap();

    assert!(!dir.path().join("escape.txt").exists());
    let requests = provider.requests();
    let results = &requests[1].messages.last().unwrap().blocks;
    assert_eq!(results.len(), 3);
    assert!(
        results
            .iter()
            .all(|result| matches!(result, Block::ToolResult { is_error: true, .. }))
    );
    assert!(!format!("{results:?}").contains("TOP_SECRET"));
}

#[tokio::test]
async fn does_not_execute_a_tool_call_from_a_truncated_reply() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("write_file", json!({"path":"oops.txt", "content":"bad"}))
                .with_stop(StopReason::MaxTokens),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    assert!(matches!(
        agent.turn("Try writing", |_| {}).await,
        Err(AgentError::Stop(_))
    ));
    assert!(!dir.path().join("oops.txt").exists());
    assert!(matches!(
        agent.turn("Continue", |_| {}).await,
        Err(AgentError::Stop(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn blocks_symlinks_to_files_outside_the_project() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(dir.path().join("outside.txt"), "outside").unwrap();
    symlink(dir.path().join("outside.txt"), project.join("link.txt")).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"link.txt"})),
            MockStep::text("Blocked."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &project, &project).unwrap();
    agent.turn("Read the link", |_| {}).await.unwrap();
    let requests = provider.requests();
    assert!(matches!(
        &requests[1].messages.last().unwrap().blocks[0],
        Block::ToolResult { is_error: true, .. }
    ));
}

#[tokio::test]
async fn anthropic_wire_round_trip_includes_file_results() {
    use recode_core::config::ConnectionKind;
    use recode_llm::{AnthropicProvider, ConnectionSpec, HttpOptions};
    use test_server::{Reply, TestServer};

    let first = include_bytes!("../../recode-llm/tests/fixtures/anthropic/parallel_tools.sse");
    let second = include_bytes!("../../recode-llm/tests/fixtures/anthropic/text_only.sse");
    let server = TestServer::start(vec![Reply::sse(first, 31), Reply::sse(second, 31)]).await;
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("test-key"));
    let provider = Arc::new(AnthropicProvider::new(spec, &HttpOptions::default()).unwrap());
    let mut agent = Agent::new(provider, "claude-opus-5-5", dir.path(), dir.path()).unwrap();
    let mut text = String::new();
    agent
        .turn("Inspect the project", |event| {
            if let Update::Text(delta) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap();

    assert!(text.contains("Hello, wörld"));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let follow_up = requests[1].json();
    let messages = follow_up["messages"].as_array().unwrap();
    let results = messages.last().unwrap()["content"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["type"], "tool_result");
    assert!(results[0].to_string().contains("1: fn main() {}"));
    assert_eq!(results[1]["is_error"], true);
    assert_eq!(results[2]["is_error"], true);
}

#[tokio::test]
async fn openai_tool_turn_is_journaled_and_replays_reasoning_and_file_results() {
    use recode_core::config::ConnectionKind;
    use recode_llm::{ConnectionSpec, HttpOptions, OpenAiResponsesProvider};
    use recode_store::{RunState, Store};
    use test_server::{Reply, TestServer};

    let first = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"reasoning","id":"rs_1","encrypted_content":"encrypted"},
        {"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","arguments":"{\"path\":\"note.txt\"}","status":"completed"}
    ]});
    let second = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}
    ]});
    let server = TestServer::start(vec![
        Reply::json(200, &first.to_string()),
        Reply::json(200, &second.to_string()),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.txt"), "useful note\n").unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = Arc::new(OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap());
    let mut agent = Agent::new(provider, "gpt-test", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let mut text = String::new();
    agent
        .turn("Read the note", |event| {
            if let Update::Text(delta) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap();

    assert_eq!(text, "Done.");
    let follow_up = server.requests()[1].json();
    assert_eq!(follow_up["input"][1]["encrypted_content"], "encrypted");
    assert_eq!(follow_up["input"][3]["type"], "function_call_output");
    assert!(
        follow_up["input"][3]["output"]
            .as_str()
            .unwrap()
            .contains("useful note")
    );
    let runs = store.runs(&take).unwrap();
    assert_eq!(runs[0].state, RunState::Finished);
    assert_eq!(store.tool_calls(&runs[0].id).unwrap().len(), 1);
    assert!(store.open_tool_calls(Some(&take)).unwrap().is_empty());
}
