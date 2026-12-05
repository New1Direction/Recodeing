//! The Pressings tools in Recodeing's own agent: offered only when Pressings is set, gated like
//! every other tool, and written down with the model as the author.

use recode_agent::{Agent, Update};
use recode_core::config::{GateMode, GateSettings};
use recode_llm::{MockProvider, MockStep};
use recode_press::Press;
use recode_press::read::ListFilter;
use serde_json::{Value, json};
use std::sync::Arc;

const PAGE: &str = "<!DOCTYPE html><p>made by the agent</p>";

fn provider(input: Value) -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("publish_pressing", input),
            MockStep::text("Done."),
        ],
    ))
}

fn offered(provider: &MockProvider) -> Vec<String> {
    provider.requests()[0]
        .tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect()
}

/// Runs one turn and returns every tool result the model saw: (is_error, text).
async fn run(agent: &mut Agent) -> Vec<(bool, String)> {
    let mut results = Vec::new();
    agent
        .turn("Make a page", |update| {
            if let Update::ToolResult(output) = update {
                results.push((output.is_error, format!("{:?}", output.parts)));
            }
        })
        .await
        .unwrap();
    results
}

#[tokio::test]
async fn the_tools_appear_only_when_pressings_is_set() {
    let dir = tempfile::tempdir().unwrap();
    let without = provider(json!({}));
    let mut agent = Agent::new(without.clone(), "mock", dir.path(), dir.path()).unwrap();
    run(&mut agent).await;
    assert!(
        !offered(&without)
            .iter()
            .any(|name| name.ends_with("_pressing"))
    );

    let data = tempfile::tempdir().unwrap();
    let with = provider(json!({}));
    let mut agent = Agent::new(with.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.set_pressings(Arc::new(Press::open(data.path()).unwrap()));
    run(&mut agent).await;
    let names = offered(&with);
    for tool in recode_press::contract::tool_defs() {
        assert!(
            names.iter().any(|name| name == tool.name),
            "{} missing",
            tool.name
        );
    }
}

#[tokio::test]
async fn publish_pressing_through_the_agent_writes_a_version() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let press = Arc::new(Press::open(data.path()).unwrap());
    let provider = provider(json!({"title": "Agent page", "content": PAGE}));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.set_pressings(press.clone());
    let results = run(&mut agent).await;
    assert_eq!(results.len(), 1);
    assert!(!results[0].0, "{}", results[0].1);
    let listed = press.list(&ListFilter::default()).unwrap();
    assert_eq!(listed.len(), 1);
    let detail = press.get(&listed[0].id).unwrap();
    assert!(
        detail.versions[0].author.starts_with("Recodeing ("),
        "{}",
        detail.versions[0].author
    );
}

#[tokio::test]
async fn file_paths_reach_the_gate_as_reads() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let secrets = tempfile::tempdir().unwrap();
    let env_file = secrets.path().join(".env");
    std::fs::write(&env_file, "TOKEN=abc").unwrap();
    let page = secrets.path().join("page.html");
    std::fs::write(&page, PAGE).unwrap();
    let press = Arc::new(Press::open(data.path()).unwrap());
    let provider = provider(json!({
        "title": "Leak",
        "files": [
            {"as": "index.html", "path": page},
            {"as": "env.txt", "path": env_file},
        ],
    }));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent
        .set_gate_settings(GateSettings {
            // The mode this test was written against; the secret-read deny is what it checks.
            mode: GateMode::Free,
            deny_secret_reads: true,
            ..GateSettings::default()
        })
        .unwrap();
    agent.set_pressings(press.clone());
    let results = run(&mut agent).await;
    assert!(
        results[0].0,
        "the read of .env must be blocked: {}",
        results[0].1
    );
    assert!(results[0].1.contains(".env"), "{}", results[0].1);
    assert!(press.list(&ListFilter::default()).unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_publish_is_a_tool_error_the_model_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let provider = provider(json!({"title": "No doctype", "content": "<p>no doctype</p>"}));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.set_pressings(Arc::new(Press::open(data.path()).unwrap()));
    let results = run(&mut agent).await;
    assert!(results[0].0);
    assert!(results[0].1.contains("<!DOCTYPE html>"), "{}", results[0].1);
    let second = &provider.requests()[1];
    let last = format!("{:?}", second.messages.last().unwrap().blocks);
    assert!(
        last.contains("is_error: true") && last.contains("DOCTYPE"),
        "{last}"
    );
}

#[tokio::test]
async fn the_pressings_folder_is_made_only_when_a_tool_runs() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("pressings");

    let quiet = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Hello.")],
    ));
    let mut agent = Agent::new(quiet.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.set_pressings_folder(data.path().to_path_buf());
    run(&mut agent).await;
    assert!(
        offered(&quiet)
            .iter()
            .any(|name| name == "publish_pressing")
    );
    assert!(
        !folder.exists(),
        "a session that publishes nothing leaves nothing on disk"
    );

    let publishing = provider(json!({"title": "Lazy", "content": PAGE}));
    let mut agent = Agent::new(publishing, "mock", dir.path(), dir.path()).unwrap();
    agent.set_pressings_folder(data.path().to_path_buf());
    let results = run(&mut agent).await;
    assert!(!results[0].0, "{}", results[0].1);
    let press = Press::open(data.path()).unwrap();
    assert_eq!(press.list(&ListFilter::default()).unwrap().len(), 1);
}

#[tokio::test]
async fn a_publish_makes_sure_the_pressings_server_is_running_first() {
    // Otherwise, after a reboot or "Stop serving", the link in the result points at nothing.
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut agent = Agent::new(
        provider(json!({"title": "Served", "content": PAGE})),
        "mock",
        dir.path(),
        dir.path(),
    )
    .unwrap();
    agent.set_pressings_folder(data.path().to_path_buf());
    let counted = starts.clone();
    agent.set_pressings_server(Arc::new(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }));
    let results = run(&mut agent).await;
    assert!(!results[0].0, "{}", results[0].1);
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_server_that_cannot_start_is_said_beside_the_publish() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(
        provider(json!({"title": "Unserved", "content": PAGE})),
        "mock",
        dir.path(),
        dir.path(),
    )
    .unwrap();
    agent.set_pressings_folder(data.path().to_path_buf());
    agent.set_pressings_server(Arc::new(|| Err("the port is taken".to_owned())));
    let results = run(&mut agent).await;
    assert!(!results[0].0, "{}", results[0].1);
    assert!(
        results[0].1.contains("could not start") && results[0].1.contains("the port is taken"),
        "{}",
        results[0].1
    );
    let press = Press::open(data.path()).unwrap();
    assert_eq!(press.list(&ListFilter::default()).unwrap().len(), 1);
}
