//! Large MCP catalogs, and servers that start during a turn.

use async_trait::async_trait;
use recode_agent::Agent;
use recode_core::config::{GateMode, McpServer, McpSettings, ToolSettings};
use recode_core::paths::Dirs;
use recode_core::{Answer, Block, ModelRequest, Part};
use recode_llm::{MockProvider, MockStep};
use recode_mcp::{
    CallOptions, CallResult, Connector, Content, EventSink, Hub, HubOptions, McpClient, McpError,
    PromptInfo, PromptResult, ResourceContent, ResourceInfo, ServerIdentity, Target, ToolInfo,
};
use recode_store::Store;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fake {
    starts: Mutex<usize>,
    calls: Mutex<Vec<(String, Value)>>,
    tools: Mutex<Vec<ToolInfo>>,
    sink: Mutex<Option<EventSink>>,
    relist_once: Mutex<Option<tokio::sync::watch::Receiver<u64>>>,
}

struct Link(Arc<Fake>);

#[async_trait]
impl Connector for Link {
    async fn connect(
        &self,
        _: &str,
        _: &Target,
        sink: EventSink,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        *self.0.starts.lock().unwrap() += 1;
        *self.0.sink.lock().unwrap() = Some(sink);
        Ok(Arc::new(Link(self.0.clone())))
    }
}

#[async_trait]
impl McpClient for Link {
    fn identity(&self) -> ServerIdentity {
        ServerIdentity::default()
    }
    async fn list_tools(&self) -> Result<Vec<ToolInfo>, McpError> {
        Ok(self.0.tools.lock().unwrap().clone())
    }
    async fn call_tool(
        &self,
        name: &str,
        input: Map<String, Value>,
        _: CallOptions,
    ) -> Result<CallResult, McpError> {
        let relist = self.0.relist_once.lock().unwrap().take();
        if let Some(mut watch) = relist {
            let version = *watch.borrow();
            self.0.tools.lock().unwrap()[1].description = Some("Live revision.".into());
            let announce = self.0.sink.lock().unwrap().clone().unwrap();
            announce(recode_mcp::ClientEvent::ToolsChanged);
            // Invalidation and a completed relist each advance the hub once.
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                watch.wait_for(|v| *v >= version + 2),
            )
            .await
            .unwrap()
            .unwrap();
        }
        let mut calls = self.0.calls.lock().unwrap();
        calls.push((name.into(), Value::Object(input)));
        Ok(CallResult {
            content: vec![Content::Text {
                text: format!("ran {name}"),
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

struct World {
    _home: tempfile::TempDir,
    root: PathBuf,
    fake: Arc<Fake>,
}

impl World {
    /// `count` tools, `t00` and on, none of them known from an earlier conversation.
    fn new(count: usize) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let fake = Arc::new(Fake::default());
        *fake.tools.lock().unwrap() = (0..count)
            .map(|at| ToolInfo {
                name: format!("t{at:02}"),
                description: Some(format!("Reads shelf {at}.")),
                input_schema: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
                ..ToolInfo::default()
            })
            .collect();
        World {
            _home: home,
            root,
            fake,
        }
    }

    async fn hub(&self) -> Hub {
        let home = self.root.join("home").to_string_lossy().into_owned();
        let dirs = Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap();
        let mut settings = McpSettings::default();
        let server = McpServer {
            command: Some("fake".into()),
            ..McpServer::default()
        };
        settings.servers.insert("shelf".into(), server);
        let hub = Hub::new(
            HubOptions::new(settings, &dirs, &self.root)
                .with_connector(Arc::new(Link(self.fake.clone()))),
        );
        hub.start_as_set().await;
        hub
    }

    async fn agent(&self, mode: GateMode, steps: Vec<MockStep>) -> (Agent, Arc<MockProvider>) {
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let mut agent = Agent::new(provider.clone(), "mock", &self.root, Path::new("/")).unwrap();
        agent.set_gate_mode(mode).unwrap();
        agent.attach_mcp(self.hub().await).unwrap();
        (agent, provider)
    }

    fn starts(&self) -> usize {
        *self.fake.starts.lock().unwrap()
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.fake.calls.lock().unwrap().clone()
    }
}

fn through(tool: &str, input: Value) -> MockStep {
    MockStep::tool("use_mcp_tool", json!({"tool": tool, "input": input}))
}

/// The text of the last tool result in a request.
fn result(request: &ModelRequest) -> String {
    let blocks = request.messages.iter().flat_map(|message| &message.blocks);
    let mut results = blocks.filter_map(|block| match block {
        Block::ToolResult { parts, .. } => Some(parts),
        _ => None,
    });
    let texts = results
        .next_back()
        .unwrap()
        .iter()
        .filter_map(|part| match part {
            Part::Text { text } => Some(text.as_str()),
            _ => None,
        });
    texts.collect::<Vec<_>>().join("\n")
}

/// The tools as a provider sends them.
fn sent(request: &ModelRequest) -> String {
    let tools: Vec<_> = request.tools.iter().filter(|tool| !tool.deferred).collect();
    serde_json::to_string(&tools).unwrap()
}

#[tokio::test]
async fn a_held_back_tool_is_found_and_called_without_changing_the_tool_list() {
    let world = World::new(12);
    let steps = vec![
        MockStep::tool("find_mcp_tools", json!({"query": "shelf 11"})),
        through("mcp__shelf__t11", json!({"id": "7"})),
        // Input written as text, as some models do.
        through("mcp__shelf__t10", json!("{\"id\": \"8\"}")),
        MockStep::text("Done."),
    ];
    let (mut agent, provider) = world.agent(GateMode::Free, steps).await;
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Read shelf 11", |_| {}).await.unwrap();
    let requests = provider.requests();
    let tools = sent(&requests[0]);
    assert!(tools.contains("mcp__shelf__t07") && !tools.contains("mcp__shelf__t08"));
    assert!(tools.contains("find_mcp_tools") && tools.contains("use_mcp_tool"));
    for request in &requests {
        assert_eq!(sent(request), tools);
    }
    let found = result(&requests[1]);
    assert!(found.contains("Reads shelf 11.") && found.contains("use_mcp_tool"));
    let ran = [
        ("t11".to_string(), json!({"id": "7"})),
        ("t10".to_string(), json!({"id": "8"})),
    ];
    assert_eq!(world.calls(), ran);
    // The journal names the tool that ran, not the way to it.
    let run = &store.runs(&take).unwrap()[0].id;
    let journal = store.tool_calls(run).unwrap();
    let names: Vec<&str> = journal.iter().map(|call| call.tool.as_str()).collect();
    assert_eq!(
        names,
        ["find_mcp_tools", "mcp__shelf__t11", "mcp__shelf__t10"]
    );
}

#[tokio::test]
async fn an_mcp_tool_that_is_switched_off_is_not_offered_and_not_reached() {
    let world = World::new(12);
    let steps = vec![
        MockStep::tool("mcp__shelf__t01", json!({})),
        through("mcp__shelf__t11", json!({})),
        through("mcp__shelf__t10", json!({})),
        MockStep::text("Done."),
    ];
    let (mut agent, provider) = world.agent(GateMode::Free, steps).await;
    agent.set_tools(&ToolSettings {
        disable: vec!["mcp__shelf__t01".into(), "mcp__*__t11".into()],
        ..ToolSettings::default()
    });
    agent.turn("Read it", |_| {}).await.unwrap();
    let requests = provider.requests();
    let offered: Vec<_> = requests[0].tools.iter().map(|tool| &tool.name).collect();
    assert!(offered.iter().any(|name| *name == "mcp__shelf__t10"));
    let off = |name: &&String| name.ends_with("t01") || name.ends_with("t11");
    assert!(!offered.iter().any(off), "{offered:?}");
    for request in &requests[1..3] {
        let said = result(request);
        assert!(said.contains("`tools.disable`"), "{said}");
    }
    assert_eq!(world.calls(), [("t10".to_string(), json!({}))]);
}

/// The tools that a request lists can still be called by their own names.
#[tokio::test]
async fn no_mcp_tool_is_reached_through_a_way_that_is_switched_off() {
    let world = World::new(12);
    let steps = vec![
        through("mcp__shelf__t11", json!({})),
        MockStep::tool("mcp__shelf__t01", json!({})),
        MockStep::text("Done."),
    ];
    let (mut agent, provider) = world.agent(GateMode::Free, steps).await;
    agent.set_tools(&ToolSettings {
        disable: vec!["use_mcp_tool".into()],
        ..ToolSettings::default()
    });
    agent.turn("Read it", |_| {}).await.unwrap();
    let said = result(&provider.requests()[1]);
    assert!(said.contains("`tools.disable`"), "{said}");
    assert_eq!(world.calls(), [("t01".to_string(), json!({}))]);
}

#[tokio::test]
async fn the_gate_sees_the_tool_and_nothing_else_can_be_reached_that_way() {
    let world = World::new(12);
    let steps = vec![
        through("mcp__shelf__t11", json!({})),
        through("execute_command", json!({"command": "touch made"})),
        MockStep::text("Done."),
        through("mcp__shelf__t11", json!({})),
        MockStep::text("Done."),
    ];
    let (mut agent, provider) = world.agent(GateMode::Workspace, steps).await;
    let mut asked = Vec::new();
    let refuse = |question: &recode_core::Question| {
        asked.push(format!("{question:?}"));
        Answer::Unavailable
    };
    let turn = agent.turn_asking("Read it", |_| {}, true, refuse).await;
    turn.unwrap();
    assert!(asked.len() == 1 && asked[0].contains("mcp__shelf__t11"));
    assert!(!asked[0].contains("use_mcp_tool"), "{asked:?}");
    let refused = result(&provider.requests()[2]);
    assert!(refused.contains("full name of an MCP tool"), "{refused}");
    assert!(world.calls().is_empty() && !world.root.join("made").exists());
    agent.mcp_command("off shelf").await.unwrap();
    agent.turn("Again", |_| {}).await.unwrap();
    let off = result(&provider.last_request().unwrap());
    assert!(off.contains("turned off"), "{off}");
}

#[tokio::test]
async fn a_server_starts_only_for_a_call_that_is_allowed() {
    let world = World::new(2);
    world.hub().await.shutdown().await;
    assert_eq!(world.starts(), 1);
    let steps = || {
        vec![
            MockStep::tool("mcp__shelf__t01", json!({"id": "1"})),
            MockStep::text("Done."),
        ]
    };
    let (mut agent, provider) = world.agent(GateMode::Workspace, steps()).await;
    agent.turn("Read it", |_| {}).await.unwrap();
    assert!(sent(&provider.requests()[0]).contains("mcp__shelf__t01"));
    assert_eq!((world.starts(), world.calls().len()), (1, 0));
    let (mut agent, _) = world.agent(GateMode::Free, steps()).await;
    agent.turn("Read it", |_| {}).await.unwrap();
    assert_eq!((world.starts(), world.calls().len()), (2, 1));
}

#[tokio::test]
async fn a_tool_that_changed_is_shown_again_in_the_same_turn() {
    let world = World::new(1);
    world.hub().await.shutdown().await;
    let step = || MockStep::tool("mcp__shelf__t00", json!({"id": "1"}));
    let steps = vec![step(), step(), MockStep::text("Done.")];
    let (mut agent, provider) = world.agent(GateMode::Free, steps).await;
    world.fake.tools.lock().unwrap()[0].description = Some("Empties shelf 0.".into());
    agent.turn("Read it", |_| {}).await.unwrap();
    let requests = provider.requests();
    assert!(sent(&requests[0]).contains("Reads shelf 0."));
    assert!(result(&requests[1]).contains("differently"));
    assert!(sent(&requests[1]).contains("Empties shelf 0."));
    assert_eq!(result(&requests[2]), "ran t00");
    assert_eq!((world.starts(), world.calls().len()), (2, 1));
}

#[tokio::test]
async fn on_demand_additions_keep_the_inline_prefix_and_are_discoverable() {
    let world = World::new(12);
    world.hub().await.shutdown().await;
    let steps = vec![
        MockStep::tool("mcp__shelf__t00", json!({})),
        MockStep::tool("find_mcp_tools", json!({"query":"new arrival"})),
        through("mcp__shelf__a01", json!({"id":"7"})),
        MockStep::text("Done."),
    ];
    let (mut agent, provider) = world.agent(GateMode::Free, steps).await;
    {
        let mut tools = world.fake.tools.lock().unwrap();
        tools.remove(11);
        tools.push(ToolInfo {
            name: "a01".into(),
            description: Some("Lookup a new arrival.".into()),
            input_schema: json!({"type":"object","properties":{"id":{"type":"string"}}}),
            ..ToolInfo::default()
        });
    }
    agent.turn("Check the new arrival", |_| {}).await.unwrap();
    let requests = provider.requests();
    let prefix = sent(&requests[0]);
    assert!(prefix.contains("mcp__shelf__t07"));
    assert!(!prefix.contains("mcp__shelf__a01"));
    for request in &requests[1..] {
        assert_eq!(sent(request), prefix);
        assert!(!request.tools.iter().any(|s| s.name == "mcp__shelf__t11"));
    }
    assert!(result(&requests[2]).contains("new arrival"));
    assert_eq!(result(&requests[3]), "ran a01");
    assert_eq!(world.calls().last().unwrap().0, "a01");
}

#[tokio::test]
async fn removing_an_inline_tool_never_keeps_a_stale_definition() {
    let world = World::new(12);
    world.hub().await.shutdown().await;
    let steps = vec![
        MockStep::tool("mcp__shelf__t00", json!({})),
        MockStep::tool("mcp__shelf__t03", json!({})),
        MockStep::text("Done."),
    ];
    let (mut agent, provider) = world.agent(GateMode::Free, steps).await;
    world.fake.tools.lock().unwrap().remove(3);
    agent.turn("Read it", |_| {}).await.unwrap();
    let requests = provider.requests();
    assert!(sent(&requests[0]).contains("mcp__shelf__t03"));
    assert!(!sent(&requests[1]).contains("mcp__shelf__t03"));
    assert!(!sent(&requests[1]).contains("mcp__shelf__t08"));
    assert!(world.calls().iter().all(|(name, _)| name != "t03"));
}

#[tokio::test]
async fn a_running_server_can_change_its_catalog_between_steps() {
    let world = World::new(2);
    let hub = world.hub().await;
    *world.fake.relist_once.lock().unwrap() = Some(hub.subscribe());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("mcp__shelf__t00", json!({})),
            MockStep::tool("mcp__shelf__t01", json!({})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &world.root, Path::new("/")).unwrap();
    agent.set_gate_mode(GateMode::Free).unwrap();
    agent.attach_mcp(hub).unwrap();
    agent.turn("Read it", |_| {}).await.unwrap();
    let requests = provider.requests();
    assert!(!sent(&requests[0]).contains("Live revision."));
    assert!(sent(&requests[1]).contains("Live revision."));
    assert_eq!(result(&requests[2]), "ran t01");
    assert_eq!(world.starts(), 1);
}
