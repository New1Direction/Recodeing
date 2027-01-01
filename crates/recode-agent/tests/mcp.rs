use async_trait::async_trait;
use recode_agent::{Agent, AgentError, TurnObservation};
use recode_core::config::{GateMode, McpServer, McpSettings};
use recode_core::paths::Dirs;
use recode_core::{Answer, Block, CancellationToken, Coded, Effect};
use recode_llm::{MockProvider, MockStep};
use recode_mcp::{
    Approvals, CallOptions, CallResult, Connector, Content, EventSink, Hub, HubOptions, McpClient,
    McpError, ProjectTrust, PromptInfo, PromptResult, ResourceContent, ResourceInfo,
    ServerIdentity, Target, ToolHints, ToolInfo,
};
use recode_store::{RunState, Store};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

struct Fake {
    calls: AtomicUsize,
    fail: AtomicBool,
    /// What the person presses while a call runs.
    stop: Mutex<Option<CancellationToken>>,
    info: Mutex<Vec<ToolInfo>>,
    result: String,
}

#[async_trait]
impl McpClient for Fake {
    fn identity(&self) -> ServerIdentity {
        ServerIdentity::default()
    }

    async fn list_tools(&self) -> Result<Vec<ToolInfo>, McpError> {
        Ok(self.info.lock().unwrap().clone())
    }

    async fn call_tool(
        &self,
        _name: &str,
        _input: Map<String, Value>,
        _options: CallOptions,
    ) -> Result<CallResult, McpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(stop) = self.stop.lock().unwrap().take() {
            stop.cancel();
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(McpError::Transport {
                server: "local".into(),
                reason: "connection lost".into(),
            });
        }
        Ok(CallResult {
            content: vec![Content::Text {
                text: self.result.clone(),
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

async fn setup(
    root: &Path,
    project: bool,
    deferred: bool,
    description: &str,
    result: &str,
) -> (Hub, Arc<Fake>, Approvals) {
    let canonical = root.canonicalize().unwrap();
    setup_with_root(&canonical, project, deferred, description, result, None).await
}

async fn setup_with_root(
    root: &Path,
    project: bool,
    deferred: bool,
    description: &str,
    result: &str,
    project_trust: Option<ProjectTrust>,
) -> (Hub, Arc<Fake>, Approvals) {
    let fake = Arc::new(Fake {
        calls: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
        stop: Mutex::new(None),
        info: Mutex::new(vec![ToolInfo {
            name: "inspect".into(),
            description: Some(description.into()),
            input_schema: json!({"type": "object", "properties": {"query": {"type":"string"}}}),
            annotations: Some(ToolHints {
                read_only_hint: Some(true),
                ..ToolHints::default()
            }),
            ..ToolInfo::default()
        }]),
        result: result.into(),
    });
    let mut settings = McpSettings::default();
    settings.servers.insert(
        "local".into(),
        McpServer {
            command: Some("fake".into()),
            deferred,
            ..McpServer::default()
        },
    );
    let home = root.join("test-home").to_string_lossy().to_string();
    let dirs = Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap();
    let mut options = HubOptions::new(settings, &dirs, root)
        .with_connector(Arc::new(FakeConnector(fake.clone())));
    options.env = Arc::new(|_| None);
    if project {
        options.project_servers.insert("local".into());
    }
    options.project_trust = project_trust;
    let approvals = options.approvals.clone();
    let hub = Hub::new(options);
    if project {
        hub.approve("local").await.unwrap();
    }
    hub.start().await;
    assert_eq!(hub.tools().len(), 1);
    (hub, fake, approvals)
}

fn provider() -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("mcp__local__inspect", json!({"query":"test"})),
            MockStep::text("Done."),
        ],
    ))
}

#[tokio::test]
async fn attached_mcp_tool_is_offered_called_and_journaled() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(
        dir.path(),
        true,
        false,
        "Inspect a local fixture",
        "fixture evidence",
    )
    .await;
    let provider = provider();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    let mut observed = String::new();
    agent
        .turn_asking_observed_with_cancel(
            "Inspect",
            |_| {},
            |event| {
                if let TurnObservation::ToolFinished { output, .. } = event {
                    observed = output.text();
                }
            },
            false,
            |_| Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    assert_eq!(observed, "fixture evidence");
    let requests = provider.requests();
    let spec = requests[0]
        .tools
        .iter()
        .find(|spec| spec.name == "mcp__local__inspect")
        .unwrap();
    assert_eq!(spec.effect, Effect::NonIdempotentEffect);
    assert!(matches!(
        &requests[1].messages.last().unwrap().blocks[0],
        Block::ToolResult {
            is_error: false,
            ..
        }
    ));
    let runs = store.runs(&take).unwrap();
    assert_eq!(runs[0].state, RunState::Finished);
    let calls = store.tool_calls(&runs[0].id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].effect, Effect::NonIdempotentEffect);
    assert!(store.open_tool_calls(Some(&take)).unwrap().is_empty());
    hub.shutdown().await;
}

#[tokio::test]
async fn workspace_gate_blocks_unattended_external_calls_and_accepts_explicit_approval() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    let first = provider();
    let mut agent = Agent::new(first.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    agent.turn("Inspect", |_| {}).await.unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert!(matches!(
        &first.requests()[1].messages.last().unwrap().blocks[0],
        Block::ToolResult { is_error: true, .. }
    ));

    let mut agent = Agent::new(provider(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    let mut questions = 0;
    agent
        .turn_asking(
            "Inspect",
            |_| {},
            true,
            |_| {
                questions += 1;
                Answer::Chose {
                    value: recode_gate::OPTION_ALLOW_ONCE.into(),
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(questions, 1);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    hub.shutdown().await;
}

#[tokio::test]
async fn project_approval_revoked_during_gate_prompt_prevents_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, approvals) = setup(dir.path(), true, false, "Inspect", "ok").await;
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    let project_root = hub.project_root().to_path_buf();
    agent
        .turn_asking(
            "Inspect",
            |_| {},
            true,
            |_| {
                assert!(approvals.revoke(&project_root, "local").unwrap());
                Answer::Chose {
                    value: recode_gate::OPTION_ALLOW_ONCE.into(),
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert!(format!("{:?}", provider.requests()[1].messages.last()).contains("awaiting-approval"));
    hub.shutdown().await;
}

#[tokio::test]
async fn project_approval_revoked_during_live_gate_prompt_prevents_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, approvals) = setup(dir.path(), true, false, "Inspect", "ok").await;
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    let project_root = hub.project_root().to_path_buf();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (sender, mut receiver) = mpsc::channel(1);
    let turn = agent.turn_observed_with_interactions(
        "Inspect",
        |_| {},
        |_| {},
        choices,
        Some(sender),
        CancellationToken::new(),
    );
    let answer = async {
        let request = receiver.recv().await.unwrap();
        assert!(approvals.revoke(&project_root, "local").unwrap());
        request
            .answer(Answer::Chose {
                value: recode_gate::OPTION_ALLOW_ONCE.into(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert!(format!("{:?}", provider.requests()[1].messages.last()).contains("awaiting-approval"));
    hub.shutdown().await;
}

/// Nobody knows what the call did when the person stopped the turn. The conversation says so and goes on, here and
/// from its saved copy.
#[tokio::test]
async fn a_stopped_external_call_is_answered_with_an_unknown_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (hub, fake, _) = setup(&root, false, false, "Inspect", "ok").await;
    let session = CancellationToken::new();
    let stop = session.child_token();
    fake.fail.store(true, Ordering::SeqCst);
    *fake.stop.lock().unwrap() = Some(stop.clone());
    let provider = provider();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
    agent.goes_on_after_a_stop(session);
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    agent
        .turn_asking_with_cancel("Inspect", |_| {}, false, |_| Answer::Unavailable, stop)
        .await
        .unwrap();
    assert!(agent.was_stopped());
    assert_eq!(store.open_tool_calls(Some(&take)).unwrap().len(), 1);
    recode_agent::check_reopen(&store, &root, take.as_str()).unwrap();
    agent.turn("Go on", |_| {}).await.unwrap();
    let sent = format!("{:?}", provider.requests()[1].messages);
    assert!(sent.contains("Its outcome is unknown"), "{sent}");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    store.compaction_snapshot(&take).unwrap();
    hub.shutdown().await;
}

#[tokio::test]
async fn uncertain_external_outcome_stops_the_turn_without_retrying() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    fake.fail.store(true, Ordering::SeqCst);
    let provider = provider();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    let error = agent.turn("Inspect", |_| {}).await.err().unwrap();
    let message = error.to_string();
    assert!(message.contains("outcome is unknown"));
    assert!(message.contains("mcp__local__inspect"), "{message}");
    assert!(message.contains("mcp_transport_error"), "{message}");
    assert!(message.contains("server connection failed"), "{message}");
    assert!(!message.contains("connection lost"), "{message}");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.request_count(), 1);
    assert_eq!(store.runs(&take).unwrap()[0].state, RunState::Failed);
    assert_eq!(store.open_tool_calls(Some(&take)).unwrap().len(), 1);

    // The person writes on. The model learns that nobody knows, and the call is not made again for it.
    agent.turn("Go on", |_| {}).await.unwrap();
    let sent = &provider.requests()[1].messages;
    assert_eq!(sent.len(), 4, "{sent:?}");
    assert!(
        format!("{:?}", sent[2]).contains("Its outcome is unknown"),
        "{sent:?}"
    );
    assert_eq!(sent[3].text(), "Go on");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    // That nobody knows holds nothing up from then on.
    store.compaction_snapshot(&take).unwrap();
    hub.shutdown().await;
}

#[tokio::test]
async fn external_text_is_redacted_before_observation_and_storage() {
    let dir = tempfile::tempdir().unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", &secret).await;
    let provider = provider();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    let mut observed = String::new();
    agent
        .turn_asking_observed_with_cancel(
            "Inspect",
            |_| {},
            |event| {
                if let TurnObservation::ToolFinished { output, .. } = event {
                    observed = output.text();
                }
            },
            false,
            |_| Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    assert!(!observed.contains(&secret));
    assert!(observed.contains("[REDACTED:"));
    assert!(!format!("{:?}", provider.requests()).contains(&secret));
    assert!(!format!("{:?}", store.messages(&take).unwrap()).contains(&secret));
    hub.shutdown().await;
}

#[tokio::test]
async fn simple_sensitive_field_declarations_can_be_offered_without_changing_the_schema() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    let schema = json!({"type":"object", "properties": {
        "api_key":{"type":"string", "description":"Credential reference", "writeOnly":true},
        "nested":{"type":"object", "properties":{"access_token":{"type":"string"}}}
    }, "allOf":[{"properties":{"password":{"type":"string", "format":"password"}}}]});
    fake.info.lock().unwrap()[0].input_schema = schema.clone();
    hub.reload("local").await.unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    agent.turn("Inspect", |_| {}).await.unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let spec = requests[0]
        .tools
        .iter()
        .find(|spec| spec.name == "mcp__local__inspect")
        .unwrap();
    assert_eq!(spec.input_schema, schema);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert_eq!(store.model_calls(&take).unwrap().len(), 1);
    hub.shutdown().await;
}

#[tokio::test]
async fn sensitive_field_declarations_with_literal_or_unknown_annotations_are_not_offered() {
    for key in ["default", "const", "enum", "examples", "format"] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
        let mut field = Map::new();
        field.insert("type".into(), json!("string"));
        let value = if matches!(key, "enum" | "examples") {
            json!(["fixture-private-value"])
        } else {
            json!("fixture-private-value")
        };
        field.insert(key.into(), value);
        fake.info.lock().unwrap()[0].input_schema =
            json!({"type":"object", "properties":{"api_key":field}});
        hub.reload("local").await.unwrap();

        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![MockStep::text("Done.")],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
        agent.attach_mcp(hub.clone()).unwrap();
        assert!(matches!(
            agent.turn("Inspect", |_| {}).await,
            Err(AgentError::Redaction)
        ));
        assert_eq!(provider.request_count(), 0);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        hub.shutdown().await;
    }
}

#[tokio::test]
async fn schema_shaped_data_in_a_default_is_not_treated_as_a_declaration() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    fake.info.lock().unwrap()[0].input_schema = json!({"type":"object", "properties": {
        "data":{"type":"object", "default":{"properties": {
            "api_key":{"type":"string", "description":"fixture-private-value"}
        }}}
    }});
    hub.reload("local").await.unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    assert!(matches!(
        agent.turn("Inspect", |_| {}).await,
        Err(AgentError::Redaction)
    ));
    assert_eq!(provider.request_count(), 0);
    hub.shutdown().await;
}

#[tokio::test]
async fn allowing_a_sensitive_field_declaration_does_not_allow_its_value_in_a_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    fake.info.lock().unwrap()[0].input_schema =
        json!({"type":"object", "properties":{"api_key":{"type":"string"}}});
    hub.reload("local").await.unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "mcp__local__inspect",
                json!({"api_key":"fixture-private-value"}),
            );
            3
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    assert!(matches!(
        agent.turn("Inspect", |_| {}).await,
        Err(AgentError::ReplyWithheld(_))
    ));
    assert_eq!(provider.request_count(), 3);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    hub.shutdown().await;
}

#[tokio::test]
async fn credential_like_remote_tool_name_is_never_offered_to_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    let credential = format!("sk-{}", "c".repeat(32));
    *fake.info.lock().unwrap() = vec![ToolInfo {
        name: credential.clone(),
        description: Some("A harmless description".into()),
        input_schema: json!({"type":"object"}),
        ..ToolInfo::default()
    }];
    hub.reload("local").await.unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    assert!(agent.turn("Inspect", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert!(!format!("{:?}", provider.requests()).contains(&credential));
    hub.shutdown().await;
}

#[tokio::test]
async fn credential_like_schema_key_is_never_offered_to_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    let credential = format!("sk-{}", "e".repeat(32));
    let mut properties = Map::new();
    properties.insert(credential.clone(), json!({"type":"string"}));
    *fake.info.lock().unwrap() = vec![ToolInfo {
        name: "inspect".into(),
        input_schema: json!({"type":"object", "allOf":[{"properties": properties}]}),
        ..ToolInfo::default()
    }];
    hub.reload("local").await.unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    assert!(agent.turn("Inspect", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert!(!format!("{:?}", provider.requests()).contains(&credential));
    hub.shutdown().await;
}

#[tokio::test]
async fn credential_crossing_description_limit_is_never_offered_to_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    let credential = format!("sk-{}", "h".repeat(32));
    fake.info.lock().unwrap()[0].description = Some(format!("{} {}", "x".repeat(4088), credential));
    hub.reload("local").await.unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    assert!(agent.turn("Inspect", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    hub.shutdown().await;
}

#[tokio::test]
async fn secret_tool_metadata_and_deferred_catalogs_stop_before_the_model_request() {
    for (description, deferred) in [
        (
            format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789"),
            false,
        ),
        ("Inspect".into(), true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, fake, _) = setup(dir.path(), false, deferred, "Inspect", "ok").await;
        if !deferred {
            fake.info.lock().unwrap()[0].description = Some(description);
            hub.reload("local").await.unwrap();
        }
        let provider = provider();
        let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
        agent.attach_mcp(hub.clone()).unwrap();
        let error = agent.turn("Inspect", |_| {}).await.err().unwrap();
        if deferred {
            assert!(error.to_string().contains("deferred MCP tools"));
        } else {
            assert!(matches!(error, AgentError::Session(_)));
            assert_eq!(
                hub.server_status("local").unwrap().error.unwrap().code(),
                "mcp_sensitive_metadata"
            );
        }
        assert_eq!(provider.request_count(), 0);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        hub.shutdown().await;
    }
}

#[tokio::test]
async fn refuses_a_hub_from_another_project() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (hub, _, _) = setup(first.path(), false, false, "Inspect", "ok").await;
    let mut agent = Agent::new(provider(), "mock", second.path(), second.path()).unwrap();
    assert!(agent.attach_mcp(hub.clone()).is_err());
    assert!(
        !agent
            .offered_tool_names()
            .unwrap()
            .iter()
            .any(|name| name.starts_with("mcp__"))
    );
    hub.shutdown().await;

    // Approval keys use the exact path spelling, so an alias to the same directory is unsafe.
    let alias = first.path().canonicalize().unwrap().join(".");
    let (hub, _, _) = setup_with_root(&alias, false, false, "Inspect", "ok", None).await;
    let mut agent = Agent::new(provider(), "mock", first.path(), first.path()).unwrap();
    assert!(agent.attach_mcp(hub.clone()).is_err());
    hub.shutdown().await;
}

#[tokio::test]
async fn oversized_catalogs_are_rejected_before_contacting_the_model() {
    for (count, description_bytes) in [(65, 0), (9, 120_000)] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
        *fake.info.lock().unwrap() = (0..count)
            .map(|number| ToolInfo {
                name: format!("tool_{number}"),
                input_schema: json!({"type":"object", "description":"x".repeat(description_bytes)}),
                ..ToolInfo::default()
            })
            .collect();
        hub.reload("local").await.unwrap();
        assert_eq!(hub.tools().len(), count);
        let provider = provider();
        let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
        agent.attach_mcp(hub.clone()).unwrap();
        let error = agent.turn("Inspect", |_| {}).await.err().unwrap();
        assert!(error.to_string().contains("catalog"));
        assert_eq!(provider.request_count(), 0);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        hub.shutdown().await;
    }
}

#[tokio::test]
async fn stopped_server_does_not_disappear_silently_from_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    hub.shutdown().await;
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub).unwrap();
    assert!(agent.offered_tool_names().is_err());
    let error = agent.turn("Inspect", |_| {}).await.err().unwrap();
    assert!(error.to_string().contains("not ready"));
    assert_eq!(provider.request_count(), 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn revoked_project_access_stops_before_sending_the_tool_catalog_to_the_model() {
    for revoke_trust in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let trust = ProjectTrust::new(dir.path().join("trust.json"));
        trust.grant(&root).unwrap();
        let (hub, fake, approvals) =
            setup_with_root(&root, true, false, "Inspect", "ok", Some(trust.clone())).await;
        let provider = provider();
        let mut agent = Agent::new(provider.clone(), "mock", &root, &root).unwrap();
        agent.attach_mcp(hub.clone()).unwrap();
        if revoke_trust {
            assert!(trust.revoke(&root).unwrap());
        } else {
            assert!(approvals.revoke(&root, "local").unwrap());
        }
        assert!(agent.offered_tool_names().is_err());
        assert!(
            agent
                .offered_tool_names_with_cancel(&CancellationToken::new())
                .await
                .is_err()
        );
        let error = agent.turn("Inspect", |_| {}).await.err().unwrap();
        assert!(error.to_string().contains("not ready"));
        if revoke_trust {
            assert!(error.to_string().contains("project MCP trust"));
        } else {
            assert!(error.to_string().contains("project MCP server approval"));
        }
        assert_eq!(provider.request_count(), 0);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        hub.shutdown().await;
    }
}

#[tokio::test]
async fn cancelled_async_catalog_check_stops_before_discovery() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, _) = setup(dir.path(), false, false, "Inspect", "ok").await;
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.attach_mcp(hub.clone()).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = agent
        .offered_tool_names_with_cancel(&cancel)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("interrupted"));
    assert_eq!(provider.request_count(), 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    hub.shutdown().await;
}
