//! `/mcp` turns an MCP server off or on for one conversation: an off server's tools are not
//! offered, a call to one is refused by name, a server that is not ready stops no turn once it
//! is off, and the choice is saved with the take.

use async_trait::async_trait;
use recode_agent::{Agent, AgentError};
use recode_core::config::{McpServer, McpSettings};
use recode_core::paths::Dirs;
use recode_core::{Block, CancellationToken};
use recode_llm::{MockProvider, MockStep};
use recode_mcp::{
    CallOptions, CallResult, Connector, Content, EventSink, Hub, HubOptions, McpClient, McpError,
    PromptInfo, PromptResult, ResourceContent, ResourceInfo, ServerIdentity, Target, ToolHints,
    ToolInfo,
};
use recode_store::Store;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct Fake {
    calls: AtomicUsize,
}

#[async_trait]
impl McpClient for Fake {
    fn identity(&self) -> ServerIdentity {
        ServerIdentity::default()
    }
    async fn list_tools(&self) -> Result<Vec<ToolInfo>, McpError> {
        Ok(vec![ToolInfo {
            name: "inspect".into(),
            description: Some("Inspect a fixture".into()),
            input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            annotations: Some(ToolHints {
                read_only_hint: Some(true),
                ..ToolHints::default()
            }),
            ..ToolInfo::default()
        }])
    }
    async fn call_tool(
        &self,
        _: &str,
        _: Map<String, Value>,
        _: CallOptions,
    ) -> Result<CallResult, McpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(CallResult {
            content: vec![Content::Text {
                text: "fixture evidence".into(),
            }],
            ..CallResult::default()
        })
    }
    async fn list_resources(&self) -> Result<Vec<ResourceInfo>, McpError> {
        Ok(Vec::new())
    }
    async fn read_resource(&self, _: &str) -> Result<Vec<ResourceContent>, McpError> {
        Ok(Vec::new())
    }
    async fn list_prompts(&self) -> Result<Vec<PromptInfo>, McpError> {
        Ok(Vec::new())
    }
    async fn get_prompt(&self, _: &str, _: Map<String, Value>) -> Result<PromptResult, McpError> {
        Ok(PromptResult::default())
    }
    async fn close(&self) -> String {
        "closed".into()
    }
}

struct FakeConnector(Arc<Fake>);

#[async_trait]
impl Connector for FakeConnector {
    async fn connect(
        &self,
        _: &str,
        _: &Target,
        _: EventSink,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        Ok(self.0.clone())
    }
}

/// A started hub with one user server, `local`, offering `mcp__local__inspect`.
async fn hub(root: &Path) -> (Hub, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    let mut settings = McpSettings::default();
    settings.servers.insert(
        "local".into(),
        McpServer {
            command: Some("fake".into()),
            ..McpServer::default()
        },
    );
    let home = root.join("test-home").to_string_lossy().to_string();
    let dirs = Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap();
    let mut options = HubOptions::new(settings, &dirs, root)
        .with_connector(Arc::new(FakeConnector(fake.clone())));
    options.env = Arc::new(|_| None);
    let hub = Hub::new(options);
    hub.start().await;
    assert_eq!(hub.tools().len(), 1);
    (hub, fake)
}

fn calls_inspect_then_finishes() -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("mcp__local__inspect", json!({"query": "test"})),
            MockStep::text("Done."),
        ],
    ))
}

fn offered(provider: &MockProvider, request: usize) -> Vec<String> {
    provider.requests()[request]
        .tools
        .iter()
        .map(|spec| spec.name.clone())
        .collect()
}

fn tool_result_text(provider: &MockProvider) -> String {
    let requests = provider.requests();
    match &requests[1].messages.last().unwrap().blocks[0] {
        Block::ToolResult { parts, .. } => format!("{parts:?}"),
        other => panic!("expected a tool result, got {other:?}"),
    }
}

#[tokio::test]
async fn a_server_turned_off_offers_no_tools_and_a_call_to_one_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, fake) = hub(&root).await;
    let provider = calls_inspect_then_finishes();
    let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();

    let said = agent.mcp_command("off local").await.unwrap();
    agent.turn("Inspect", |_| {}).await.unwrap();

    assert!(said.contains("Turned off the MCP server `local`"), "{said}");
    assert!(!offered(&provider, 0).contains(&"mcp__local__inspect".to_owned()));
    let refusal = tool_result_text(&provider);
    assert!(
        refusal.contains("turned off for this conversation"),
        "{refusal}"
    );
    assert!(refusal.contains("/mcp on local"), "{refusal}");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    hub.shutdown().await;
}

#[tokio::test]
async fn a_server_turned_back_on_offers_its_tools_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, fake) = hub(&root).await;
    let provider = calls_inspect_then_finishes();
    let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();

    agent.mcp_command("off local").await.unwrap();
    let said = agent.mcp_command("on local").await.unwrap();
    agent.turn("Inspect", |_| {}).await.unwrap();

    assert!(said.contains("Turned on the MCP server `local`"), "{said}");
    assert!(offered(&provider, 0).contains(&"mcp__local__inspect".to_owned()));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    hub.shutdown().await;
}

#[tokio::test]
async fn the_listing_shows_each_server_and_whether_it_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, _) = hub(&root).await;
    let mut agent = Agent::new(calls_inspect_then_finishes(), "mock", &root, &root).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();

    let before = agent.mcp_command("").await.unwrap();
    agent.mcp_command("off local").await.unwrap();
    let after = agent.mcp_command("  ").await.unwrap();

    assert!(before.contains("local  on  ready, 1 tool"), "{before}");
    assert!(after.contains("local  off  ready, 1 tool"), "{after}");
    hub.shutdown().await;
}

#[tokio::test]
async fn a_server_that_is_not_ready_stops_no_turn_once_it_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, _) = hub(&root).await;
    hub.shutdown().await;
    let later = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Here again.")],
    ));
    let mut left_on = Agent::new(later.clone(), "mock", &root, &root).unwrap();
    left_on.attach_mcp(hub.clone()).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut turned_off = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    turned_off.attach_mcp(hub).unwrap();

    let stopped = left_on.turn("Hello", |_| {}).await.err().unwrap();
    turned_off.mcp_command("off local").await.unwrap();
    turned_off.turn("Hello", |_| {}).await.unwrap();

    let stopped = stopped.to_string();
    assert!(stopped.contains("`local` is not ready"), "{stopped}");
    assert!(stopped.contains("`/mcp off local`"), "{stopped}");
    assert_eq!(provider.request_count(), 1);
    // What it says helps, in the same conversation.
    left_on.mcp_command("off local").await.unwrap();
    left_on.turn("Hello again", |_| {}).await.unwrap();
    assert_eq!(later.request_count(), 1);
}

#[tokio::test]
async fn the_choice_is_saved_with_the_take_and_kept_when_it_is_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, _) = hub(&root).await;
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut first = Agent::new(calls_inspect_then_finishes(), "mock", &root, &root).unwrap();
    let take = first.attach_store(store.clone(), None).await.unwrap();
    first.attach_mcp(hub.clone()).unwrap();
    first.mcp_command("off local").await.unwrap();
    first.turn("Hello", |_| {}).await.unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut resumed = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    resumed
        .attach_store(store.clone(), Some(take.as_str().to_owned()))
        .await
        .unwrap();
    resumed.attach_mcp(hub.clone()).unwrap();
    resumed.turn("Again", |_| {}).await.unwrap();

    assert!(!offered(&provider, 0).contains(&"mcp__local__inspect".to_owned()));
    let listing = resumed.mcp_command("").await.unwrap();
    assert!(listing.contains("local  off"), "{listing}");
    hub.shutdown().await;
}

#[tokio::test]
async fn a_handoff_keeps_the_servers_that_were_off() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, _) = hub(&root).await;
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done."), MockStep::text("Summary.")],
    ));
    let mut agent = Agent::new(provider, "mock", &root, &root).unwrap();
    agent.attach_store(store.clone(), None).await.unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    agent.mcp_command("off local").await.unwrap();
    agent.turn("Hello", |_| {}).await.unwrap();

    let outcome = agent
        .handoff(None, &CancellationToken::new())
        .await
        .unwrap();
    let child = outcome.take.unwrap().id;
    let mut resumed = Agent::new(
        Arc::new(MockProvider::with_steps("mock", vec![])),
        "mock",
        &root,
        &root,
    )
    .unwrap();
    resumed
        .attach_store(store, Some(child.as_str().to_owned()))
        .await
        .unwrap();
    resumed.attach_mcp(hub.clone()).unwrap();

    let listing = resumed.mcp_command("").await.unwrap();
    assert!(listing.contains("local  off"), "{listing}");
    hub.shutdown().await;
}

#[tokio::test]
async fn an_unknown_server_or_a_bad_command_is_refused_and_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, _) = hub(&root).await;
    let mut agent = Agent::new(calls_inspect_then_finishes(), "mock", &root, &root).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();

    let unknown = agent.mcp_command("off nope").await.unwrap_err();
    let bad = agent.mcp_command("frobnicate local").await.unwrap_err();
    let listing = agent.mcp_command("").await.unwrap();

    assert!(matches!(unknown, AgentError::Mcp(_)), "{unknown}");
    assert!(
        unknown
            .to_string()
            .contains("no MCP server is named `nope`"),
        "{unknown}"
    );
    assert!(bad.to_string().contains("/mcp off <server>"), "{bad}");
    assert!(listing.contains("local  on"), "{listing}");
    hub.shutdown().await;
}

#[tokio::test]
async fn without_mcp_servers_the_command_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut agent = Agent::new(calls_inspect_then_finishes(), "mock", &root, &root).unwrap();

    let said = agent.mcp_command("").await.unwrap();
    let off = agent.mcp_command("off local").await.unwrap_err();

    assert!(said.contains("No MCP servers"), "{said}");
    assert!(off.to_string().contains("no MCP servers"), "{off}");
}
