//! Shared by the integration tests: a scripted host, hub options that stay inside a temp
//! directory, and helpers for the fake stdio server.

#![allow(dead_code)]

#[path = "../../fake-server/protocol.rs"]
pub mod protocol;

pub mod http_fake;

use async_trait::async_trait;
use recode_core::config::{McpServer, McpSettings, Settings};
use recode_core::paths::Dirs;
use recode_core::{
    Answer, Block, CancellationToken, Channel, Host, HostError, OverdubReport, OverdubRequest,
    Part, Question, RunId, TakeId, TakeOp, ToolCx, ToolOutput, ToolProgress,
};
use recode_mcp::{EnvReader, Hub, HubOptions, RmcpConnector, ServerState};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Run one test in a clean process with a private home and writable scratch space.
#[cfg(unix)]
pub fn isolated_test(home: &Path, name: &str) -> std::process::Command {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("TMPDIR", home)
        .args(["--exact", name, "--nocapture"]);
    child
}

/// The fake stdio server built from `fake-server/main.rs`.
pub fn fake_bin() -> String {
    env!("CARGO_BIN_EXE_recode-mcp-fake-server").to_string()
}

/// A host that answers questions from a script and remembers what it was asked.
pub struct TestHost {
    answers: Mutex<VecDeque<Answer>>,
    pub asked: Mutex<Vec<Question>>,
}

impl TestHost {
    pub fn new(answers: Vec<Answer>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into()),
            asked: Mutex::new(Vec::new()),
        })
    }

    pub fn silent() -> Arc<Self> {
        Self::new(Vec::new())
    }

    pub fn choosing(values: &[&str]) -> Arc<Self> {
        Self::new(
            values
                .iter()
                .map(|value| Answer::Chose {
                    value: value.to_string(),
                })
                .collect(),
        )
    }
}

#[async_trait]
impl Host for TestHost {
    fn progress(&self, _call_id: &str, _update: ToolProgress) {}

    fn settings(&self) -> Arc<Settings> {
        Arc::new(Settings::default())
    }

    async fn ask(&self, question: Question) -> Answer {
        self.asked.lock().unwrap().push(question);
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Answer::Unavailable)
    }

    async fn overdub(&self, _request: OverdubRequest) -> Result<OverdubReport, HostError> {
        Err(HostError::Unsupported(
            "the test host has no overdubs".into(),
        ))
    }

    async fn take_op(&self, _op: TakeOp) -> Result<Value, HostError> {
        Err(HostError::Unsupported("the test host has no takes".into()))
    }

    async fn complete(
        &self,
        _channel: Channel,
        _system: &str,
        _parts: Vec<Block>,
        _max_output_tokens: u32,
    ) -> Result<String, HostError> {
        Err(HostError::Unsupported("the test host has no model".into()))
    }
}

/// A tool context with the given host and a fresh cancellation token.
pub fn cx_with(host: Arc<TestHost>) -> ToolCx {
    ToolCx {
        take: TakeId::new(),
        run: RunId::new(),
        call_id: "call-1".to_string(),
        cwd: std::env::temp_dir(),
        roots: vec![std::env::temp_dir()],
        cancel: CancellationToken::new(),
        host,
        depth: 0,
    }
}

/// A tool context with nobody watching.
pub fn cx() -> ToolCx {
    cx_with(TestHost::silent())
}

/// Everything a test hub needs that lives on disk, inside one temp directory.
pub struct Sandbox {
    pub dir: tempfile::TempDir,
}

impl Sandbox {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("temp dir"),
        }
    }

    pub fn dirs(&self) -> Dirs {
        let home = self.dir.path().join("home").to_string_lossy().into_owned();
        Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).expect("dirs")
    }

    pub fn project(&self) -> PathBuf {
        let project = self.dir.path().join("project");
        std::fs::create_dir_all(&project).expect("project dir");
        project
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Hub options that touch nothing outside this sandbox: an environment read from `env`,
    /// short deadlines, and quick shutdown stages.
    pub fn options(&self, servers: Vec<(&str, McpServer)>, env: &[(&str, &str)]) -> HubOptions {
        let settings = McpSettings {
            servers: servers
                .into_iter()
                .map(|(name, def)| (name.to_string(), def))
                .collect::<BTreeMap<_, _>>(),
            ..McpSettings::default()
        };
        let dirs = self.dirs();
        let mut options = HubOptions::new(settings, &dirs, self.project())
            .with_env(env_reader(env))
            .with_startup_timeout(Duration::from_secs(20))
            .with_call_timeout(Duration::from_secs(20));
        options.connector = Arc::new(RmcpConnector {
            shutdown_grace: Duration::from_millis(400),
            tokens_dir: options.tokens_dir.clone(),
            ..RmcpConnector::default()
        });
        options
    }
}

pub fn env_reader(pairs: &[(&str, &str)]) -> EnvReader {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Arc::new(move |name| map.get(name).cloned())
}

/// The fake stdio server in the given era, with extra flags.
pub fn fake(era: &str, flags: &[&str]) -> McpServer {
    let mut args = vec!["--era".to_string(), era.to_string()];
    args.extend(flags.iter().map(|flag| flag.to_string()));
    McpServer {
        command: Some(fake_bin()),
        args,
        ..McpServer::default()
    }
}

/// A started hub with one fake stdio server named `fake`.
pub async fn hub_with_fake(sandbox: &Sandbox, era: &str) -> Hub {
    let hub = Hub::new(sandbox.options(vec![("fake", fake(era, &[]))], &[]));
    hub.start().await;
    assert_ready(&hub, "fake");
    hub
}

pub fn assert_ready(hub: &Hub, server: &str) {
    let status = hub.server_status(server).expect("server exists");
    assert_eq!(
        status.state,
        ServerState::Ready,
        "server `{server}` is not ready: {:?}; stderr: {}",
        status.error,
        status.stderr_tail
    );
}

/// The text parts of an output joined with newlines.
pub fn text(output: &ToolOutput) -> String {
    output.text()
}

pub fn images(output: &ToolOutput) -> usize {
    output
        .parts
        .iter()
        .filter(|part| matches!(part, Part::Image { .. }))
        .count()
}

/// Call a fake tool by the server's own name for it.
pub async fn call(hub: &Hub, server: &str, tool: &str, input: Value) -> ToolOutput {
    hub.call_tool(server, tool, input, &cx()).await
}

/// What the fake says it has seen so far.
pub async fn fake_log(hub: &Hub, server: &str) -> Value {
    let output = call(hub, server, "log", Value::Null).await;
    assert!(!output.is_error, "{}", output.text());
    serde_json::from_str(&output.text()).expect("the log tool returns JSON")
}

/// Poll until `check` holds or `limit` passes. Returns whether it held.
pub async fn eventually(limit: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if check() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Whether a process with this pid exists (Unix: `kill -0`).
pub fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}
