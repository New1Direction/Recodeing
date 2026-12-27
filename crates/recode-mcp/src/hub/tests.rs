//! The hub against a scripted connector: no process, no socket. The tests against real
//! servers are in `tests/`.

use super::{Hub, HubOptions};
use crate::client::{
    CallOptions, CallResult, Connector, Content, EventSink, McpClient, PromptInfo, PromptResult,
    ResourceContent, ResourceInfo, ServerIdentity, ToolInfo,
};
use crate::config::Target;
use crate::error::McpError;
use crate::util::lock;
use async_trait::async_trait;
use recode_core::Question;
use recode_core::config::{McpServer, McpSettings};
use recode_core::paths::Dirs;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

mod connecting;
mod project_servers;
mod tool_lists;

fn tool(name: &str, schema: Value) -> ToolInfo {
    ToolInfo {
        name: name.to_string(),
        input_schema: schema,
        ..ToolInfo::default()
    }
}

fn object() -> Value {
    json!({"type": "object"})
}

struct ScriptedClient {
    server: String,
    tools: Mutex<Vec<ToolInfo>>,
    list_fails: AtomicBool,
    closed: AtomicBool,
    /// How many times the tools were listed.
    lists: AtomicUsize,
    calls: AtomicUsize,
    resource_requests: AtomicUsize,
    /// How long one listing takes.
    list_delay_ms: AtomicU64,
}

#[async_trait]
impl McpClient for ScriptedClient {
    fn identity(&self) -> ServerIdentity {
        ServerIdentity {
            protocol_version: "scripted".into(),
            ..ServerIdentity::default()
        }
    }

    async fn list_tools(&self) -> Result<Vec<ToolInfo>, McpError> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        // Like a real server: the answer is what the list was when the request arrived.
        let answer = lock(&self.tools).clone();
        let delay = self.list_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if self.list_fails.load(Ordering::SeqCst) {
            return Err(McpError::Transport {
                server: self.server.clone(),
                reason: "scripted failure".into(),
            });
        }
        Ok(answer)
    }

    async fn call_tool(
        &self,
        name: &str,
        _arguments: Map<String, Value>,
        options: CallOptions,
    ) -> Result<CallResult, McpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let text = match name {
            "slow" => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "finished".to_string()
            }
            "ask" => {
                let question = Question {
                    kind: recode_core::QuestionKind::Choice,
                    title: "Continue?".into(),
                    detail: None,
                    options: vec![],
                    allow_other: false,
                };
                match options.asker {
                    Some(asker) => format!("{:?}", asker.ask(question).await),
                    None => "nobody to ask".to_string(),
                }
            }
            other => format!("{}:{other}", self.server),
        };
        Ok(CallResult {
            content: vec![Content::Text { text }],
            ..CallResult::default()
        })
    }

    async fn list_resources(&self) -> Result<Vec<ResourceInfo>, McpError> {
        self.resource_requests.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }

    async fn read_resource(&self, _uri: &str) -> Result<Vec<ResourceContent>, McpError> {
        self.resource_requests.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }

    async fn list_prompts(&self) -> Result<Vec<PromptInfo>, McpError> {
        self.resource_requests.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }

    async fn get_prompt(
        &self,
        _name: &str,
        _arguments: Map<String, Value>,
    ) -> Result<PromptResult, McpError> {
        self.resource_requests.fetch_add(1, Ordering::SeqCst);
        Ok(PromptResult::default())
    }

    async fn close(&self) -> String {
        self.closed.store(true, Ordering::SeqCst);
        "scripted close".to_string()
    }
}

#[derive(Default)]
struct Scripted {
    /// What each server lists.
    tools: Mutex<HashMap<String, Vec<ToolInfo>>>,
    /// Servers whose connect never finishes.
    hangs: Mutex<BTreeSet<String>>,
    /// Servers whose next connect waits until the gate opens. Only that one connect waits.
    gates: Mutex<HashMap<String, watch::Receiver<bool>>>,
    /// How long every listing of a new connection takes, the first one included.
    list_delay_ms: AtomicU64,
    abandoned: Arc<AtomicUsize>,
    clients: Mutex<HashMap<String, Vec<Arc<ScriptedClient>>>>,
    sinks: Mutex<HashMap<String, Vec<EventSink>>>,
}

struct CountDrop(Arc<AtomicUsize>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Connector for Scripted {
    async fn connect(
        &self,
        server: &str,
        _target: &Target,
        events: EventSink,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        if lock(&self.hangs).contains(server) {
            let _abandoned = CountDrop(self.abandoned.clone());
            std::future::pending::<()>().await;
        }
        // What this connection will list is fixed when the connect begins, like a process
        // started from the definition of that moment.
        let tools = lock(&self.tools).get(server).cloned().unwrap_or_default();
        let gate = lock(&self.gates).remove(server);
        if let Some(mut gate) = gate {
            let _ = gate.wait_for(|open| *open).await;
        }
        let client = Arc::new(ScriptedClient {
            server: server.to_string(),
            tools: Mutex::new(tools),
            list_fails: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            lists: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            resource_requests: AtomicUsize::new(0),
            list_delay_ms: AtomicU64::new(self.list_delay_ms.load(Ordering::SeqCst)),
        });
        lock(&self.clients)
            .entry(server.to_string())
            .or_default()
            .push(client.clone());
        lock(&self.sinks)
            .entry(server.to_string())
            .or_default()
            .push(events);
        Ok(client)
    }
}

impl Scripted {
    fn with(servers: &[(&str, Vec<ToolInfo>)]) -> Arc<Self> {
        let scripted = Scripted::default();
        for (name, tools) in servers {
            lock(&scripted.tools).insert(name.to_string(), tools.clone());
        }
        Arc::new(scripted)
    }

    fn client(&self, server: &str) -> Arc<ScriptedClient> {
        lock(&self.clients)[server]
            .last()
            .cloned()
            .expect("a client")
    }

    fn sink(&self, server: &str, index: usize) -> EventSink {
        lock(&self.sinks)[server][index].clone()
    }
}

fn test_dirs(dir: &tempfile::TempDir) -> Dirs {
    let home = dir.path().to_string_lossy().into_owned();
    Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap()
}

/// One `command` server per name the script knows.
fn settings_for(scripted: &Scripted) -> McpSettings {
    let mut settings = McpSettings::default();
    let mut names: Vec<String> = lock(&scripted.tools).keys().cloned().collect();
    names.extend(lock(&scripted.hangs).iter().cloned());
    for name in names {
        settings.servers.insert(
            name,
            McpServer {
                command: Some("scripted".into()),
                ..McpServer::default()
            },
        );
    }
    settings
}

fn options(scripted: &Arc<Scripted>, dir: &tempfile::TempDir) -> HubOptions {
    HubOptions::new(settings_for(scripted), &test_dirs(dir), dir.path())
        .with_env(Arc::new(|_| None))
        .with_connector(scripted.clone())
        .with_startup_timeout(Duration::from_millis(300))
        .with_call_timeout(Duration::from_millis(200))
}

fn hub(scripted: &Arc<Scripted>, dir: &tempfile::TempDir) -> Hub {
    Hub::new(options(scripted, dir))
}

async fn until(check: impl Fn() -> bool) -> bool {
    for _ in 0..200 {
        if check() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn names(hub: &Hub) -> Vec<String> {
    hub.specs().into_iter().map(|spec| spec.name).collect()
}

/// How many connections the script has opened for `server`.
fn connections(scripted: &Scripted, server: &str) -> usize {
    lock(&scripted.clients).get(server).map_or(0, Vec::len)
}
