use recode_agent::{Agent, Update};
use recode_core::{Block, Gain, Message, ModelRef};
use recode_llm::{MockProvider, MockStep};
use recode_store::{Hold, NewTake, Store, TakeKind};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn take(store: &Store, root: &Path) -> recode_core::TakeId {
    let root = root.canonicalize().unwrap().to_string_lossy().into_owned();
    store
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "model"),
        ))
        .unwrap()
        .id
}

#[tokio::test]
async fn read_tool_requires_a_second_explicit_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    assert!(agent.enable_history_read().is_err());
    agent.enable_history_search(store).unwrap();
    agent.turn("Inspect", |_| {}).await.unwrap();
    let tools = &provider.requests()[0].tools;
    assert!(tools.iter().any(|tool| tool.name == "find_takes"));
    assert!(tools.iter().all(|tool| tool.name != "playback_take"));
    assert!(agent.enable_history_read().is_err());
}

#[tokio::test]
async fn pages_are_redacted_ordered_and_skip_guidance_and_tool_traffic() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let earlier = take(&store, dir.path());
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    store
        .append_message(&earlier, &Message::user(format!("First {secret}")))
        .unwrap();
    store
        .append_message(&earlier, &Message::harness("PRIVATE_GUIDANCE"))
        .unwrap();
    store
        .append_message(
            &earlier,
            &Message::assistant(vec![
                Block::text("Third result"),
                Block::Thinking {
                    text: "PRIVATE_THINKING".into(),
                },
                Block::ToolCall {
                    id: "call".into(),
                    name: "execute_command".into(),
                    input: json!({"command":"PRIVATE_TOOL_INPUT"}),
                },
            ]),
        )
        .unwrap();
    store
        .append_message(
            &earlier,
            &Message::tool_results(vec![Block::tool_result_text(
                "call",
                "PRIVATE_TOOL_RESULT",
                false,
            )]),
        )
        .unwrap();
    store
        .append_message(&earlier, &Message::user("Fifth"))
        .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("playback_take", json!({"take":earlier.as_str(), "limit":2})),
            MockStep::tool(
                "playback_take",
                json!({"take":earlier.as_str(), "after_seq":2, "limit":2}),
            ),
            MockStep::tool(
                "playback_take",
                json!({"take":earlier.as_str(), "after_seq":4, "limit":2}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store.clone()).unwrap();
    agent.enable_history_read().unwrap();
    let current = agent.attach_store(store.clone(), None).await.unwrap();
    let mut results = Vec::new();
    agent
        .turn("Read earlier work", |event| {
            if let Update::ToolResult(output) = event {
                assert!(!output.is_error);
                results.push(output.text());
            }
        })
        .await
        .unwrap();
    assert!(
        provider.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "playback_take")
    );
    assert_eq!(results.len(), 3);
    let pages: Vec<Value> = results
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(pages[0]["next_after_seq"], 2);
    assert_eq!(pages[0]["has_more"], true);
    assert_eq!(pages[0]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(pages[0]["messages"][0]["seq"], 1);
    assert_eq!(pages[1]["next_after_seq"], 4);
    assert_eq!(pages[1]["has_more"], true);
    assert_eq!(pages[1]["messages"][0]["seq"], 3);
    assert_eq!(pages[2]["next_after_seq"], 5);
    assert_eq!(pages[2]["has_more"], false);
    assert_eq!(pages[2]["messages"][0]["seq"], 5);
    let joined = results.join("\n");
    assert!(joined.contains("[REDACTED:provider_api_key]"));
    for forbidden in [
        secret,
        "PRIVATE_GUIDANCE",
        "PRIVATE_THINKING",
        "PRIVATE_TOOL_INPUT",
        "PRIVATE_TOOL_RESULT",
    ] {
        assert!(!joined.contains(forbidden));
    }
    assert!(!format!("{:?}", store.messages(&current).unwrap()).contains(secret));
}

#[tokio::test]
async fn an_empty_visible_page_still_advances_to_later_conversation_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let earlier = take(&store, dir.path());
    store
        .append_message(&earlier, &Message::harness("first guidance"))
        .unwrap();
    store
        .append_message(&earlier, &Message::harness("second guidance"))
        .unwrap();
    store
        .append_message(&earlier, &Message::user("Visible later."))
        .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("playback_take", json!({"take":earlier.as_str(), "limit":2})),
            MockStep::tool(
                "playback_take",
                json!({"take":earlier.as_str(), "after_seq":2, "limit":2}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store).unwrap();
    agent.enable_history_read().unwrap();
    let mut results = Vec::new();
    agent
        .turn("Read earlier work", |event| {
            if let Update::ToolResult(output) = event {
                assert!(!output.is_error);
                results.push(serde_json::from_str::<Value>(&output.text()).unwrap());
            }
        })
        .await
        .unwrap();
    assert!(results[0]["messages"].as_array().unwrap().is_empty());
    assert_eq!(results[0]["next_after_seq"], 2);
    assert_eq!(results[0]["has_more"], true);
    assert_eq!(results[1]["messages"][0]["text"], "Visible later.");
    assert_eq!(results[1]["has_more"], false);
}

#[tokio::test]
async fn the_agent_can_search_then_read_a_result_in_the_same_turn() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let earlier = take(&store, dir.path());
    store
        .append_message(&earlier, &Message::user("retry actionable evidence"))
        .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("find_takes", json!({"query":"retry"})),
            MockStep::tool("playback_take", json!({"take":earlier.as_str()})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store).unwrap();
    agent.enable_history_read().unwrap();
    let mut results = Vec::new();
    agent
        .turn("Find and read earlier retry work", |event| {
            if let Update::ToolResult(output) = event {
                assert!(!output.is_error);
                results.push(serde_json::from_str::<Value>(&output.text()).unwrap());
            }
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["matches"][0]["take"], earlier.as_str());
    assert_eq!(results[1]["take"], earlier.as_str());
    assert_eq!(
        results[1]["messages"][0]["text"],
        "retry actionable evidence"
    );
}

#[tokio::test]
async fn reading_never_exposes_current_foreign_hidden_held_or_helper_takes() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let foreign = dir.path().join("other/project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&foreign).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let current = take(&store, &project);
    let outside = take(&store, &foreign);
    let hidden = take(&store, &project);
    let held = take(&store, &project);
    store.set_shelved(&hidden, true).unwrap();
    store.set_hold(&held, Some(Hold::Activity)).unwrap();
    let root = project
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let helper = store
        .create_take(
            &NewTake::new(&root, &root, Gain::Warm, ModelRef::new("mock", "model")).child_of(
                TakeKind::Overdub,
                current.clone(),
                None,
            ),
        )
        .unwrap()
        .id;
    for id in [&outside, &hidden, &held, &helper] {
        store
            .append_message(id, &Message::user("PRIVATE_BODY"))
            .unwrap();
    }
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("playback_take", json!({"take":current.as_str()})),
            MockStep::tool("playback_take", json!({"take":outside.as_str()})),
            MockStep::tool("playback_take", json!({"take":hidden.as_str()})),
            MockStep::tool("playback_take", json!({"take":held.as_str()})),
            MockStep::tool("playback_take", json!({"take":helper.as_str()})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", &project, dir.path()).unwrap();
    agent.enable_history_search(store.clone()).unwrap();
    agent.enable_history_read().unwrap();
    agent
        .attach_store(store, Some(current.to_string()))
        .await
        .unwrap();
    let mut errors = Vec::new();
    agent
        .turn("Inspect earlier work", |event| {
            if let Update::ToolResult(output) = event {
                assert!(output.is_error);
                errors.push(output.text());
            }
        })
        .await
        .unwrap();
    assert_eq!(errors.len(), 5);
    assert!(errors.iter().all(|error| error == &errors[0]));
    assert!(!format!("{errors:?}").contains("PRIVATE_BODY"));
}

#[tokio::test]
async fn invalid_inputs_and_oversized_next_messages_fail_without_partial_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let big = take(&store, dir.path());
    store
        .append_message(&big, &Message::user("x".repeat(64 * 1024)))
        .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("playback_take", json!({"take":"tk_bad"})),
            MockStep::tool("playback_take", json!({"take":big.as_str(), "limit":0})),
            MockStep::tool(
                "playback_take",
                json!({"take":big.as_str(), "after_seq":u64::MAX}),
            ),
            MockStep::tool("playback_take", json!({"take":big.as_str()})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store).unwrap();
    agent.enable_history_read().unwrap();
    let mut errors = Vec::new();
    agent
        .turn("Read earlier work", |event| {
            if let Update::ToolResult(output) = event {
                assert!(output.is_error);
                errors.push(output.text());
            }
        })
        .await
        .unwrap();
    assert_eq!(errors.len(), 4);
    assert!(errors[3].contains("64 KiB"));
    assert!(!format!("{errors:?}").contains(&"x".repeat(100)));
}

#[tokio::test]
async fn encoded_page_limit_is_enforced_after_redaction() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let earlier = take(&store, dir.path());
    let message = (32_000..=32_768)
        .rev()
        .find_map(|count| {
            let mut message = Message::user("\"".repeat(count));
            message.meta.created_ms = 1;
            (serde_json::to_vec(&message).unwrap().len() <= 64 * 1024).then_some(message)
        })
        .unwrap();
    let saved = store.append_message(&earlier, &message).unwrap();
    assert!(serde_json::to_vec(&saved.message).unwrap().len() <= 64 * 1024);
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("playback_take", json!({"take":earlier.as_str(), "limit":1})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store).unwrap();
    agent.enable_history_read().unwrap();
    let mut result = None;
    agent
        .turn("Read earlier work", |event| {
            if let Update::ToolResult(output) = event {
                result = Some((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    let (is_error, text) = result.unwrap();
    assert!(is_error);
    assert!(text.contains("encoded history page exceeds"));
    assert!(!text.contains(&"\"".repeat(100)));
}
