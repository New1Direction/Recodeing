use recode_agent::{Agent, Update};
use recode_core::{Gain, Message, ModelRef};
use recode_llm::{MockProvider, MockStep};
use recode_store::{Hold, NewTake, Store};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn take(store: &Store, root: &Path, text: &str) -> recode_core::TakeId {
    let root = root.canonicalize().unwrap().to_string_lossy().into_owned();
    let take = store
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "model"),
        ))
        .unwrap();
    store
        .append_message(&take.id, &Message::user(text))
        .unwrap();
    take.id
}

#[tokio::test]
async fn history_tool_is_not_offered_without_explicit_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.turn("Continue", |_| {}).await.unwrap();
    assert!(
        provider.requests()[0]
            .tools
            .iter()
            .all(|tool| tool.name != "find_takes")
    );
}

#[tokio::test]
async fn search_excludes_current_and_foreign_takes_and_redacts_before_shortening() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let foreign = dir.path().join("other/project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&foreign).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let earlier = take(
        &store,
        &project,
        &format!("retry plan {} {secret} end", "a".repeat(2020)),
    );
    let outside = take(&store, &foreign, "retry FOREIGN_CONTENT");
    let hidden = take(&store, &project, "retry HIDDEN_CONTENT");
    let held = take(&store, &project, "retry HELD_CONTENT");
    store.set_shelved(&hidden, true).unwrap();
    store.set_hold(&held, Some(Hold::Activity)).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("find_takes", json!({"query":"retry"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &project, dir.path()).unwrap();
    agent.enable_history_search(store.clone()).unwrap();
    let current = agent.attach_store(store.clone(), None).await.unwrap();
    let mut results = Vec::new();
    agent
        .turn("Find retry history", |event| {
            if let Update::ToolResult(result) = event {
                results.push(result.text());
            }
        })
        .await
        .unwrap();
    assert!(
        provider.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "find_takes")
    );
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert!(result.contains(earlier.as_str()));
    assert!(result.contains("retry plan"));
    let parsed: serde_json::Value = serde_json::from_str(result).unwrap();
    assert_eq!(parsed["matches"][0]["preview_truncated"], true);
    assert!(!result.contains(secret));
    assert!(!result.contains("sk-"));
    assert!(!result.contains(outside.as_str()));
    assert!(!result.contains(hidden.as_str()));
    assert!(!result.contains(held.as_str()));
    assert!(!result.contains(current.as_str()));
    assert!(!result.contains("FOREIGN_CONTENT"));
    assert!(!result.contains("HIDDEN_CONTENT"));
    assert!(!result.contains("HELD_CONTENT"));
    assert!(!format!("{:?}", store.messages(&current).unwrap()).contains(secret));
}

#[tokio::test]
async fn search_reports_additional_results_without_returning_the_current_take() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    for number in 0..3 {
        take(&store, dir.path(), &format!("retry prior {number}"));
    }
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("find_takes", json!({"query":"retry", "limit":1})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store.clone()).unwrap();
    let current = agent.attach_store(store, None).await.unwrap();
    let mut result = String::new();
    agent
        .turn("Find retry history", |event| {
            if let Update::ToolResult(output) = event {
                result = output.text();
            }
        })
        .await
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["matches"].as_array().unwrap().len(), 1);
    assert_eq!(result["has_more"], true);
    assert_ne!(result["matches"][0]["take"], current.as_str());
}

#[tokio::test]
async fn invalid_filters_and_limits_do_not_reveal_any_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let prior = take(&store, dir.path(), "retry private prior");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("find_takes", json!({"query":"retry shelved:any"})),
            MockStep::tool("find_takes", json!({"query":"retry held:any"})),
            MockStep::tool("find_takes", json!({"query":"retry kind:any"})),
            MockStep::tool("find_takes", json!({"query":"retry", "limit":0})),
            MockStep::tool("find_takes", json!({"query":"\nretry"})),
            MockStep::tool(
                "find_takes",
                json!({"query":format!("{}retry", " ".repeat(512))}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store).unwrap();
    let mut results = Vec::new();
    agent
        .turn("Find history", |event| {
            if let Update::ToolResult(result) = event {
                assert!(result.is_error);
                results.push(result.text());
            }
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 6);
    assert!(!format!("{results:?}").contains(prior.as_str()));
    assert!(!format!("{results:?}").contains("private prior"));
}

#[tokio::test]
async fn oversized_indexed_text_is_omitted_and_result_limit_is_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let big = take(&store, dir.path(), &format!("retry {}", "x".repeat(20_000)));
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("find_takes", json!({"query":"retry", "limit":1})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.enable_history_search(store).unwrap();
    let mut result = String::new();
    agent
        .turn("Find history", |event| {
            if let Update::ToolResult(output) = event {
                result = output.text();
            }
        })
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(json["matches"][0]["take"], big.as_str());
    assert_eq!(json["matches"][0]["preview_omitted"], true);
    assert!(json["matches"][0]["preview"].is_null());
    assert!(!result.contains(&"x".repeat(100)));
}
