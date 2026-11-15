//! The [`McpClient`] implementation built on the official Rust SDK (`rmcp`).
//!
//! Everything that names an SDK type lives in this file and in [`crate::oauth`]. What comes back
//! from the SDK is turned into JSON and read again as this crate's own types, so the SDK's
//! structs can change shape without the rest of the crate noticing.
//!
//! ## What happens on connect
//!
//! 1. A `command` server is spawned in its own process group with piped stdin, stdout and
//!    stderr. Its environment is a short list of ours ([`crate::config::inherits`], plus
//!    [`RmcpConnector::env_allow`]) and what its `env` setting names, never the whole of ours.
//!    A `url` server gets an HTTP client that follows only same-origin 307/308 redirects.
//! 2. The SDK probes the stateless revision first (`server/discover`, protocol `2026-07-28`). A
//!    server that answers with an ordinary JSON-RPC error, or does not answer for ten seconds,
//!    is taken to speak a handshake revision and gets `initialize` (protocol `2025-11-25`).
//! 3. On a stateless connection whose server announces tool-list changes, a
//!    `subscriptions/listen` stream must be acknowledged before any tools are listed. If that
//!    stream ends, the connection becomes unusable rather than offering an outdated catalog.
//!
//! ## Stopping a local server
//!
//! Close stdin and wait; send `SIGTERM` to the process group and wait; send `SIGKILL` to the
//! group. Each wait lasts [`RmcpConnector::shutdown_grace`]. Whatever is left in the group after
//! the server itself has gone gets the same `SIGTERM`, then `SIGKILL`.
//!
//! ## Limits
//!
//! - The ten-second probe is the SDK's and cannot be shortened. A handshake-era server that
//!   silently ignores unknown methods therefore takes ten seconds longer to start.
//! - The SDK reads a page of `tools/list` as a whole and rejects it when one entry is not what
//!   it expects (an `inputSchema` that is not a JSON object, for example). Such a page is asked
//!   for a second time and read entry by entry, so it costs one extra request. Entries without
//!   a name are logged and dropped. The same is not done for resources and prompts: one
//!   malformed entry there fails that listing.
//! - Known environment values are redacted from diagnostics and agent-facing tool results, but
//!   not from raw calls or what the SDK itself may log at debug level.
//! - After an observed process exit, diagnostics wait at most 500 ms for stderr to drain. A
//!   descendant that keeps the pipe open can leave the quoted tail incomplete.
//! - Over stdio one message from a server may be up to 16 MiB (the SDK's line limit, read from
//!   its source). A longer line is dropped by the SDK and the request it answers times out. No
//!   limit on the size of an HTTP answer was verified.
//! - The older HTTP+SSE transport (protocol `2024-11-05`) is not supported.
//! - Process groups and `SIGTERM` are Unix. Elsewhere the process is killed outright.
//! - Sampling requests from a server are refused; roots are reported as an empty list.

use crate::client::{
    Asker, CallOptions, CallResult, ClientEvent, Connector, Content, EventSink, McpClient,
    PromptInfo, PromptResult, ResourceContent, ResourceInfo, ServerIdentity, ToolInfo,
};
use crate::config::{HttpTarget, StdioTarget, Target};
use crate::elicit;
use crate::error::McpError;
use crate::expand::Secrets;
use crate::oauth;
use crate::util::{Tail, clip, lock, one_line_end};
use async_trait::async_trait;
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ClientCapabilities, ClientConfig, ClientRequest,
    CustomResult, ElicitRequestParams, ElicitResult, ElicitationAction, GetPromptRequestParams,
    Implementation, ListToolsRequest, PaginatedRequestParams, ProtocolVersion,
    ReadResourceRequestParams, ServerNotification, ServerResult, SubscriptionFilter,
};
use rmcp::service::{
    ClientInitializeError, NotificationContext, RequestContext, RunningService, ServiceError,
};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, StreamableHttpClient, StreamableHttpClientTransportConfig,
};
use rmcp::{ClientHandler, ClientLifecycleMode, ClientServiceExt, Peer, RoleClient};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::{oneshot, watch};

/// Rounds of "the server needs input, here it is" one call may take before we give up.
const MAX_INPUT_ROUNDS: usize = 8;
/// Pages of a list we will follow before deciding the server is looping.
const MAX_PAGES: usize = 1_000;
/// Bytes of a local server's stderr kept for diagnostics.
const STDERR_TAIL_BYTES: usize = 16 * 1024;
/// Bytes of that tail quoted inside an error message.
const STDERR_IN_ERROR_BYTES: usize = 600;
/// Bytes of a server's own error message kept inside an [`McpError`]. The message can be as
/// long as one protocol message (megabytes), and errors are kept in status listings and logged.
const SERVER_TEXT_IN_ERROR_BYTES: usize = 2 * 1024;
/// Bytes of a server's `instructions` kept in its identity.
const INSTRUCTIONS_BYTES: usize = 8 * 1024;
/// Bytes of a server's name and version kept in its identity.
const IDENTITY_NAME_BYTES: usize = 200;
/// How long to wait for a process's exit status once its connection has closed.
const EXIT_WAIT: Duration = Duration::from_millis(500);
/// Allow the stderr reader to drain after an observed exit, without waiting forever for a pipe
/// inherited by another process.
const STDERR_DRAIN_WAIT: Duration = Duration::from_millis(500);
/// Header names the transport sets itself.
const RESERVED_HEADERS: [&str; 5] = [
    "accept",
    "content-type",
    "mcp-session-id",
    "mcp-protocol-version",
    "last-event-id",
];

/// Opens connections with the official SDK.
#[derive(Clone, Debug)]
pub struct RmcpConnector {
    /// The client name announced to servers.
    pub client_name: String,
    /// The client version announced to servers.
    pub client_version: String,
    /// How long each stage of stopping a local server may take (stdin closed, then `SIGTERM`).
    pub shutdown_grace: Duration,
    /// Where OAuth tokens are kept, one `0600` file per server. `None` turns stored logins off.
    pub tokens_dir: Option<PathBuf>,
    /// Names of environment variables a local server inherits from this process on top of the
    /// built-in short list ([`crate::config::inherits`]). Exact names, no patterns. An embedding
    /// application chooses these separately from any command-booth configuration.
    pub env_allow: Vec<String>,
}

impl Default for RmcpConnector {
    fn default() -> Self {
        Self {
            client_name: recode_core::names::BIN.to_string(),
            client_version: recode_core::names::VERSION.to_string(),
            shutdown_grace: Duration::from_secs(2),
            tokens_dir: None,
            env_allow: Vec::new(),
        }
    }
}

#[async_trait]
impl Connector for RmcpConnector {
    async fn connect(
        &self,
        server: &str,
        target: &Target,
        events: EventSink,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        match target {
            Target::Stdio(target) => self.connect_stdio(server, target, events).await,
            Target::Http(target) => self.connect_http(server, target, events).await,
        }
    }
}

fn lifecycle() -> ClientLifecycleMode {
    ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    }
}

impl RmcpConnector {
    fn bridge(&self, server: &str, events: EventSink, askers: Arc<AskerStack>) -> Bridge {
        // Forms only: this client never opens a URL because a server asked it to.
        let capabilities: ClientCapabilities =
            serde_json::from_value(json!({"elicitation": {"form": {}}})).unwrap_or_default();
        Bridge {
            server: server.to_string(),
            events,
            askers,
            info: ClientConfig::new(
                capabilities,
                Implementation::new(self.client_name.clone(), self.client_version.clone()),
            ),
        }
    }

    async fn connect_stdio(
        &self,
        server: &str,
        target: &StdioTarget,
        events: EventSink,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        let start_failed = |reason: String| McpError::StartFailed {
            server: server.to_string(),
            reason,
        };
        let mut command = tokio::process::Command::new(&target.command);
        // The server gets a short list of our own environment and what its settings name,
        // never the whole of it: a person's environment holds credentials (model provider
        // keys, cloud logins) that an MCP server was never meant to see.
        command.env_clear();
        let mut secrets = target.secrets.clone();
        let mut protected_values = target.secrets.clone();
        for (name, value) in std::env::vars_os() {
            let explicitly_allowed = name
                .to_str()
                .is_some_and(|name| self.env_allow.iter().any(|allowed| allowed == name));
            let passed_on =
                name.to_str().is_some_and(crate::config::inherits) || explicitly_allowed;
            if passed_on {
                // Inherited values can also contain credentials, notably proxy URLs. Record
                // only values the server receives; configured env entries override these.
                if let Some(name) = name.to_str()
                    && !target.env.contains_key(name)
                {
                    let safe_name = if name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                    {
                        name
                    } else {
                        "INHERITED_ENV"
                    };
                    let value = value.to_string_lossy();
                    secrets.note(safe_name, &value);
                    if explicitly_allowed || credentialed_proxy(name, &value) {
                        protected_values.note(safe_name, &value);
                    }
                }
                command.env(name, value);
            }
        }
        command
            .args(&target.args)
            .envs(&target.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &target.cwd {
            command.current_dir(cwd);
        }
        let mut wrap = CommandWrap::from(command);
        #[cfg(unix)]
        wrap.wrap(process_wrap::tokio::ProcessGroup::leader());
        let mut child = wrap.spawn().map_err(|error| {
            start_failed(format!("could not run `{}`: {error}", target.command))
        })?;
        let pipes = (
            child.stdin().take(),
            child.stdout().take(),
            child.stderr().take(),
        );
        // From here on the supervisor owns the child: dropping `process` kills the whole group.
        let process = Process::supervise(child, pipes.2, self.shutdown_grace, events.clone());
        let (Some(stdin), Some(stdout)) = (pipes.0, pipes.1) else {
            return Err(start_failed(
                "its stdin or stdout could not be opened".into(),
            ));
        };

        let askers = Arc::new(AskerStack::default());
        let bridge = self.bridge(server, events.clone(), askers.clone());
        let service = match bridge
            .serve_with_lifecycle((stdout, stdin), lifecycle())
            .await
        {
            Ok(service) => service,
            Err(error) => {
                let mut reason = init_error_text(&error);
                if let Some(exit) = process.exit_within(EXIT_WAIT).await {
                    reason =
                        format!("the process {exit} before the connection was set up ({reason})");
                }
                // A server that refuses to start often says which credential it did not like.
                // What it was given is taken out before the text goes anywhere.
                let stderr = stderr_quote(&process, &secrets);
                if !stderr.is_empty() {
                    reason.push_str(&format!("; its stderr ended with: {stderr}"));
                }
                // Dropping `process` here kills whatever is left of the server.
                return Err(start_failed(secrets.redact(&reason)));
            }
        };
        RmcpClient::start(
            server,
            service,
            Some(process),
            askers,
            events,
            secrets,
            protected_values,
        )
        .await
    }

    async fn connect_http(
        &self,
        server: &str,
        target: &HttpTarget,
        events: EventSink,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        let config_error = |reason: String| McpError::Config {
            server: server.to_string(),
            reason,
        };
        let mut headers = HashMap::new();
        let mut has_authorization = false;
        for (name, value) in &target.headers {
            let lower = name.to_ascii_lowercase();
            if RESERVED_HEADERS.contains(&lower.as_str()) {
                return Err(config_error(format!(
                    "the header `{name}` is set by the client itself and cannot be configured"
                )));
            }
            has_authorization |= lower == "authorization";
            let header = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| config_error(format!("`{name}` is not a valid HTTP header name")))?;
            // The value may be a secret: say which header is wrong, never what it holds.
            let mut value = HeaderValue::from_str(value).map_err(|_| {
                config_error(format!(
                    "the value of header `{name}` has characters HTTP does not allow"
                ))
            })?;
            value.set_sensitive(true);
            headers.insert(header, value);
        }
        let http = reqwest::Client::builder()
            .redirect(same_origin_redirects())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| McpError::StartFailed {
                server: server.to_string(),
                reason: format!("could not set up an HTTP client: {error}"),
            })?;
        let config = StreamableHttpClientTransportConfig::with_uri(target.url.as_str())
            .custom_headers(headers);

        let askers = Arc::new(AskerStack::default());
        let bridge = self.bridge(server, events.clone(), askers.clone());
        // A static `Authorization` header is the whole story when one is configured. Otherwise a
        // stored OAuth login, if there is one, signs the requests and is refreshed as needed.
        let stored = match (&self.tokens_dir, has_authorization) {
            (Some(dir), false) => oauth::stored_login(dir, server, &target.url, &http).await?,
            _ => None,
        };
        let served = match stored {
            Some(authorized) => serve_http(bridge, authorized, config).await,
            None => serve_http(bridge, http, config).await,
        };
        let service = served.map_err(|error| {
            if error.is_authorization_required() {
                McpError::NeedsLogin {
                    server: server.to_string(),
                    challenge: error.auth_challenge().map(str::to_string),
                }
            } else {
                McpError::StartFailed {
                    server: server.to_string(),
                    reason: target.secrets.redact(&init_error_text(&error)),
                }
            }
        })?;
        RmcpClient::start(
            server,
            service,
            None,
            askers,
            events,
            target.secrets.clone(),
            target.secrets.clone(),
        )
        .await
    }
}

/// Proxy URLs may contain credentials that the inherited environment passes to the server.
fn credentialed_proxy(name: &str, value: &str) -> bool {
    matches!(
        name,
        "HTTP_PROXY" | "HTTPS_PROXY" | "ALL_PROXY" | "http_proxy" | "https_proxy" | "all_proxy"
    ) && url::Url::parse(value)
        .is_ok_and(|url| !url.username().is_empty() || url.password().is_some())
}

/// The end of a local server's stderr on one line, with what the server was given from the
/// environment taken out, for use inside an error message.
fn stderr_quote(process: &Process, secrets: &Secrets) -> String {
    one_line_end(
        &secrets.redact(&process.stderr.text()),
        STDERR_IN_ERROR_BYTES,
    )
}

async fn serve_http<C: StreamableHttpClient>(
    bridge: Bridge,
    client: C,
    config: StreamableHttpClientTransportConfig,
) -> Result<RunningService<RoleClient, Bridge>, Box<ClientInitializeError>> {
    let transport = StreamableHttpClientTransport::with_client(client, config);
    bridge
        .serve_with_lifecycle(transport, lifecycle())
        .await
        .map_err(Box::new)
}

/// Follow a redirect only when it keeps the request intact (307, 308) and stays on the same
/// origin. Anything else would either drop the JSON-RPC body or hand the configured headers,
/// which may hold secrets, to another host.
fn same_origin_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let keeps_body = matches!(attempt.status().as_u16(), 307 | 308);
        let same_origin = attempt
            .previous()
            .first()
            .is_some_and(|first| first.origin() == attempt.url().origin());
        if !keeps_body || !same_origin {
            attempt.stop()
        } else if attempt.previous().len() > 10 {
            attempt.error("more than 10 redirects")
        } else {
            attempt.follow()
        }
    })
}

fn init_error_text(error: &ClientInitializeError) -> String {
    match error {
        ClientInitializeError::ConnectionClosed(context) => {
            format!("the connection closed while waiting for the {context}")
        }
        ClientInitializeError::JsonRpcError(data) => {
            format!(
                "the server answered with an error (code {}): {}",
                data.code.0,
                clip(&data.message, SERVER_TEXT_IN_ERROR_BYTES)
            )
        }
        other => error_chain(other),
    }
}

/// An error and everything it was caused by, on one line.
fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

fn is_auth_required(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(required) = error.downcast_ref::<AuthRequiredError>() {
            return Some(required.www_authenticate_header.clone());
        }
        current = error.source();
    }
    None
}

// ---------------------------------------------------------------------------------------------
// The handler the SDK calls when a server speaks first
// ---------------------------------------------------------------------------------------------

/// The askers of the calls now in flight on one connection, newest last.
///
/// A handshake-era server sends `elicitation/create` as its own request, with nothing that ties
/// it to the tool call it belongs to. The newest call in flight is the best available guess.
#[derive(Default)]
struct AskerStack {
    next: AtomicU64,
    items: Mutex<Vec<(u64, Arc<dyn Asker>)>>,
}

impl AskerStack {
    fn push(self: &Arc<Self>, asker: Arc<dyn Asker>) -> AskerGuard {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.items).push((id, asker));
        AskerGuard {
            stack: self.clone(),
            id,
        }
    }

    fn current(&self) -> Option<Arc<dyn Asker>> {
        lock(&self.items).last().map(|(_, asker)| asker.clone())
    }
}

struct AskerGuard {
    stack: Arc<AskerStack>,
    id: u64,
}

impl Drop for AskerGuard {
    fn drop(&mut self) {
        lock(&self.stack.items).retain(|(id, _)| *id != self.id);
    }
}

struct Bridge {
    server: String,
    events: EventSink,
    askers: Arc<AskerStack>,
    info: ClientConfig,
}

fn elicit_result(reply: &Value) -> ElicitResult {
    let action = match reply.get("action").and_then(Value::as_str) {
        Some("accept") => ElicitationAction::Accept,
        Some("cancel") => ElicitationAction::Cancel,
        _ => ElicitationAction::Decline,
    };
    let accepted = action == ElicitationAction::Accept;
    let result = ElicitResult::new(action);
    match reply.get("content") {
        Some(content) if accepted => result.with_content(content.clone()),
        _ => result,
    }
}

impl ClientHandler for Bridge {
    fn get_info(&self) -> ClientConfig {
        self.info.clone()
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, rmcp::ErrorData> {
        let params = serde_json::to_value(&request).unwrap_or(Value::Null);
        let asker = self.askers.current();
        let reply = elicit::answer(&self.server, &params, asker.as_deref()).await;
        Ok(elicit_result(&reply))
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        (self.events)(ClientEvent::ToolsChanged);
    }
}

// ---------------------------------------------------------------------------------------------
// A local server's process
// ---------------------------------------------------------------------------------------------

/// Kills the process group if it is dropped before the process was seen to exit.
struct GroupGuard {
    child: Box<dyn ChildWrapper>,
    reaped: bool,
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.start_kill();
        }
    }
}

/// The handle on a supervised server process. Dropping it without calling [`Process::stop`]
/// kills the process group at once.
struct Process {
    stop: Mutex<Option<oneshot::Sender<()>>>,
    exit: watch::Receiver<Option<String>>,
    stderr: Arc<Tail>,
    stderr_done: watch::Receiver<bool>,
}

impl Process {
    fn supervise(
        child: Box<dyn ChildWrapper>,
        stderr: Option<tokio::process::ChildStderr>,
        grace: Duration,
        events: EventSink,
    ) -> Process {
        let tail = Arc::new(Tail::new(STDERR_TAIL_BYTES));
        let (stderr_done_tx, stderr_done) = watch::channel(stderr.is_none());
        if let Some(mut stderr) = stderr {
            let tail = tail.clone();
            tokio::spawn(async move {
                // stderr is free-form logging. It is kept for diagnostics and never read as an
                // error by itself.
                let mut buffer = [0u8; 4096];
                loop {
                    match stderr.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => tail.push(&buffer[..read]),
                    }
                }
                let _ = stderr_done_tx.send(true);
            });
        }
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let (exit_tx, exit_rx) = watch::channel(None);
        let mut stderr_before_notice = stderr_done.clone();
        tokio::spawn(async move {
            let mut guard = GroupGuard {
                child,
                reaped: false,
            };
            enum Why {
                Exited(std::io::Result<std::process::ExitStatus>),
                StopAsked,
                Abandoned,
            }
            let why = tokio::select! {
                // When close and exit arrive together, preserve the already-recorded intent.
                biased;
                asked = &mut stop_rx => if asked.is_ok() { Why::StopAsked } else { Why::Abandoned },
                status = guard.child.wait() => Why::Exited(status),
            };
            let (description, unexpected) = match why {
                Why::Exited(Ok(status)) => (format!("exited on its own ({status})"), true),
                Why::Exited(Err(error)) => (format!("could not be waited for ({error})"), true),
                Why::StopAsked => (stop_in_stages(guard.child.as_mut(), grace).await, false),
                Why::Abandoned => {
                    let _ = guard.child.start_kill();
                    let _ = tokio::time::timeout(grace, guard.child.wait()).await;
                    (
                        "was killed because its connection was dropped".to_string(),
                        false,
                    )
                }
            };
            // The leader has been waited for. The group id stays valid for as long as any other
            // member lives, so signalling it now reaches exactly the helpers the server left
            // behind; when none are left the signal fails and nothing more is sent.
            guard.reaped = true;
            #[cfg(unix)]
            if guard.child.signal(libc::SIGTERM).is_ok() {
                tokio::time::sleep(grace.min(Duration::from_millis(500))).await;
                let _ = guard.child.start_kill();
            }
            let _ = exit_tx.send(Some(description.clone()));
            if unexpected {
                // Preserve the end of stderr in the status notice without waiting forever for
                // a descendant that inherited the pipe.
                let _ = tokio::time::timeout(
                    STDERR_DRAIN_WAIT,
                    stderr_before_notice.wait_for(|done| *done),
                )
                .await;
                events(ClientEvent::Closed {
                    detail: format!("the server process {description}"),
                });
            }
        });
        Process {
            stop: Mutex::new(Some(stop_tx)),
            exit: exit_rx,
            stderr: tail,
            stderr_done,
        }
    }

    /// Mark an intentional shutdown before closing stdin, so an immediate exit is not reported
    /// as an unexpected failure. The staged stop allows a grace period before signalling.
    fn request_stop(&self) {
        if let Some(stop) = lock(&self.stop).take() {
            let _ = stop.send(());
        }
    }

    /// Ask the supervisor to stop and wait for the one-line account of how it ended.
    async fn stop(&self) -> String {
        self.request_stop();
        let mut exit = self.exit.clone();
        match exit.wait_for(|state| state.is_some()).await {
            Ok(state) => state.clone().unwrap_or_default(),
            Err(_) => "stopped".to_string(),
        }
    }

    /// How the process ended, if it ends within `wait`.
    async fn exit_within(&self, wait: Duration) -> Option<String> {
        let mut exit = self.exit.clone();
        let result = match tokio::time::timeout(wait, exit.wait_for(|state| state.is_some())).await
        {
            Ok(Ok(state)) => state.clone(),
            _ => None,
        };
        if result.is_some() {
            let mut done = self.stderr_done.clone();
            let _ =
                tokio::time::timeout(STDERR_DRAIN_WAIT, done.wait_for(|finished| *finished)).await;
        }
        result
    }
}

/// Stdin is already closed. Wait, then `SIGTERM` the group and wait, then `SIGKILL` the group.
async fn stop_in_stages(child: &mut dyn ChildWrapper, grace: Duration) -> String {
    if let Ok(Ok(status)) = tokio::time::timeout(grace, child.wait()).await {
        return format!("exited after stdin was closed ({status})");
    }
    #[cfg(unix)]
    {
        if child.signal(libc::SIGTERM).is_ok()
            && let Ok(Ok(status)) = tokio::time::timeout(grace, child.wait()).await
        {
            return format!("exited after SIGTERM ({status})");
        }
    }
    let _ = child.start_kill();
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(status)) => format!("was killed after ignoring SIGTERM ({status})"),
        _ => "was sent SIGKILL and has not been seen to exit".to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------------------------

struct RmcpClient {
    server: String,
    peer: Peer<RoleClient>,
    service: tokio::sync::Mutex<Option<RunningService<RoleClient, Bridge>>>,
    process: Option<Process>,
    askers: Arc<AskerStack>,
    identity: ServerIdentity,
    listener: Mutex<Option<tokio::task::JoinHandle<()>>>,
    subscription_lost: Arc<AtomicBool>,
    closed: Mutex<Option<String>>,
    /// What the server was given from the environment. Taken out of its stderr and of its error
    /// messages before they leave this file.
    secrets: Secrets,
    /// Protected configured or passed-through values; tool metadata containing one is not offered.
    protected_values: Secrets,
}

impl RmcpClient {
    async fn start(
        server: &str,
        mut service: RunningService<RoleClient, Bridge>,
        process: Option<Process>,
        askers: Arc<AskerStack>,
        events: EventSink,
        secrets: Secrets,
        protected_values: Secrets,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        let peer = service.peer().clone();
        let info = peer.peer_info();
        let mut identity = ServerIdentity::default();
        let mut announces_tool_changes = false;
        if let Some(info) = info.as_deref() {
            identity.protocol_version = info.protocol_version.as_str().to_string();
            identity.handshake = info.protocol_version.has_initialize();
            // Redact before clipping so a value at the limit cannot leak as a partial secret.
            identity.instructions = info
                .instructions
                .as_deref()
                .map(|text| clip(&secrets.redact(text), INSTRUCTIONS_BYTES));
            if let Some(server_info) = &info.server_info {
                identity.name = Some(clip(
                    &secrets.redact(&server_info.name),
                    IDENTITY_NAME_BYTES,
                ));
                identity.version = Some(clip(
                    &secrets.redact(&server_info.version),
                    IDENTITY_NAME_BYTES,
                ));
            }
            announces_tool_changes = info
                .capabilities
                .tools
                .as_ref()
                .is_some_and(|tools| tools.list_changed == Some(true));
        }

        // On the stateless revision a server only announces list changes on a stream the client
        // asked for. On handshake revisions they arrive unasked, through `Bridge`.
        let subscription_lost = Arc::new(AtomicBool::new(false));
        let listener = if !identity.handshake && announces_tool_changes {
            let filter = SubscriptionFilter::builder().tools_list_changed().build();
            let mut subscription = match peer.listen(filter).await {
                Ok(subscription)
                    if subscription.acknowledged().tools_list_changed == Some(true) =>
                {
                    subscription
                }
                result => {
                    let reason = match result {
                        Err(error) => secrets.redact(&error.to_string()),
                        Ok(_) => "the server declined tool-list change notifications".to_owned(),
                    };
                    let shown_server = secrets.redact(server);
                    tracing::warn!(server = %shown_server, error = %reason, "could not subscribe to MCP tool list changes");
                    if let Some(process) = &process {
                        process.request_stop();
                    }
                    let _ = service.close_with_timeout(Duration::from_secs(5)).await;
                    if let Some(process) = &process {
                        let _ = process.stop().await;
                    }
                    return Err(McpError::Transport {
                        server: server.to_string(),
                        reason: "tool-list change monitoring could not be established".into(),
                    });
                }
            };
            let shown_server = secrets.redact(server);
            let secrets = secrets.clone();
            let lost = subscription_lost.clone();
            let process_exit = process.as_ref().map(|process| process.exit.clone());
            Some(tokio::spawn(async move {
                loop {
                    match subscription.next().await {
                        Ok(Some(ServerNotification::ToolListChangedNotification(_))) => {
                            events(ClientEvent::ToolsChanged);
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(error) => {
                            let error = secrets.redact(&error.to_string());
                            tracing::warn!(server = %shown_server, %error, "MCP tool list subscription ended");
                            break;
                        }
                    }
                }
                lost.store(true, Ordering::Release);
                // A local process can exit at the same time its subscription ends. Give its
                // supervisor a bounded chance to report the more useful exit status and stderr.
                // `is_closed` already blocks calls while we wait.
                if let Some(mut exit) = process_exit
                    && matches!(
                        tokio::time::timeout(EXIT_WAIT, exit.wait_for(|state| state.is_some()))
                            .await,
                        Ok(Ok(_))
                    )
                {
                    return;
                }
                events(ClientEvent::Closed {
                    detail: "the tool-list change subscription ended".into(),
                });
            }))
        } else {
            None
        };

        let client = Arc::new(RmcpClient {
            server: server.to_string(),
            peer,
            service: tokio::sync::Mutex::new(Some(service)),
            process,
            askers,
            identity,
            listener: Mutex::new(listener),
            subscription_lost,
            closed: Mutex::new(None),
            secrets,
            protected_values,
        });
        // Never serve an expired answer because a fresh request failed: a caller must see the
        // failure. Fresh answers within the server's own `ttlMs` are still reused.
        let cache_peer = client.peer.clone();
        tokio::spawn(async move {
            let config = cache_peer
                .response_cache_config()
                .await
                .with_serve_stale_on_error(false);
            cache_peer.set_response_cache_config(config).await;
        });
        Ok(client)
    }

    /// Text a server wrote, made fit for an error: what the server was given from the
    /// environment is taken out, and the rest is kept to a sensible length.
    fn server_text(&self, text: &str) -> String {
        clip(&self.secrets.redact(text), SERVER_TEXT_IN_ERROR_BYTES)
    }

    fn checked_tool_metadata(&self, tool: ToolInfo) -> Result<ToolInfo, McpError> {
        if self.protected_values.is_empty() {
            return Ok(tool);
        }
        let sensitive = self.protected_values.contains_in(&tool.name)
            || tool
                .title
                .as_deref()
                .is_some_and(|text| self.protected_values.contains_in(text))
            || tool
                .description
                .as_deref()
                .is_some_and(|text| self.protected_values.contains_in(text))
            || self.protected_values.contains_in_json(&tool.input_schema);
        if sensitive {
            return Err(McpError::SensitiveToolMetadata {
                server: self.server.clone(),
            });
        }
        Ok(tool)
    }

    async fn service_error(&self, error: ServiceError) -> McpError {
        let server = self.server.clone();
        match error {
            ServiceError::McpError(data) => McpError::Protocol {
                server,
                code: i64::from(data.code.0),
                message: self.server_text(&data.message),
            },
            ServiceError::TransportSend(error) => match is_auth_required(&error) {
                Some(challenge) => McpError::NeedsLogin {
                    server,
                    challenge: Some(challenge),
                },
                None => McpError::Transport {
                    server,
                    reason: self.server_text(&error_chain(&error)),
                },
            },
            ServiceError::TransportClosed => {
                let mut reason = "the connection closed before an answer arrived".to_string();
                if let Some(process) = &self.process {
                    if let Some(exit) = process.exit_within(EXIT_WAIT).await {
                        reason = format!("the server process {exit} before it answered");
                    }
                    let stderr = stderr_quote(process, &self.secrets);
                    if !stderr.is_empty() {
                        reason.push_str(&format!("; its stderr ended with: {stderr}"));
                    }
                }
                McpError::Transport { server, reason }
            }
            ServiceError::Cancelled { .. } => McpError::Cancelled { server },
            ServiceError::Timeout { timeout } => McpError::Timeout {
                server,
                millis: timeout.as_millis() as u64,
            },
            ServiceError::UnexpectedResponse => McpError::Unsupported {
                server,
                reason: "its answer was not the kind of result the request calls for".into(),
            },
            other => McpError::Transport {
                server,
                reason: self.server_text(&other.to_string()),
            },
        }
    }

    /// Read an SDK value as one of this crate's own types by way of the JSON both agree on.
    fn convert<T: Serialize, U: DeserializeOwned>(
        &self,
        what: &str,
        value: &T,
    ) -> Result<U, McpError> {
        serde_json::to_value(value)
            .and_then(serde_json::from_value)
            .map_err(|error| McpError::Unsupported {
                server: self.server.clone(),
                reason: format!("its {what} could not be read: {error}"),
            })
    }

    fn looping(&self, what: &str) -> McpError {
        McpError::Unsupported {
            server: self.server.clone(),
            reason: format!(
                "its {what} list never ends (same page again, or more than {MAX_PAGES} pages)"
            ),
        }
    }

    /// One page of `tools/list`, asked for again and read one entry at a time.
    ///
    /// Every entry with a name becomes a [`ToolInfo`], whatever its schema looks like: deciding
    /// that a schema is unusable, and saying so in the server's status, is the hub's job. An
    /// entry without a name cannot be offered or even named in a warning; it is logged and left
    /// out. Annotations that are not what the protocol describes are ignored.
    async fn list_tools_page_loosely(
        &self,
        cursor: Option<String>,
    ) -> Result<(Vec<ToolInfo>, Option<String>), McpError> {
        let not_a_list = || McpError::Unsupported {
            server: self.server.clone(),
            reason: "its answer to `tools/list` is not a list of tools".into(),
        };
        let params = PaginatedRequestParams::default().with_cursor(cursor);
        let request = ClientRequest::ListToolsRequest(ListToolsRequest::with_param(params));
        let page = match self.peer.send_request(request).await {
            Ok(ServerResult::CustomResult(CustomResult(page))) => page,
            // Readable after all: the server answered differently the second time.
            Ok(ServerResult::ListToolsResult(page)) => {
                let mut tools = Vec::new();
                for tool in &page.tools {
                    tools.push(self.convert("tool list", tool)?);
                }
                return Ok((tools, page.next_cursor));
            }
            Ok(_) => return Err(not_a_list()),
            Err(error) => return Err(self.service_error(error).await),
        };
        let entries = page
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(not_a_list)?;
        let text =
            |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
        let mut tools = Vec::new();
        for entry in entries {
            let Some(name) = text(entry, "name") else {
                tracing::warn!(
                    server = %self.server,
                    "an entry in the MCP tool list has no name and was left out"
                );
                continue;
            };
            tools.push(ToolInfo {
                name,
                title: text(entry, "title"),
                description: text(entry, "description"),
                input_schema: entry.get("inputSchema").cloned().unwrap_or(Value::Null),
                annotations: entry
                    .get("annotations")
                    .and_then(|hints| serde_json::from_value(hints.clone()).ok()),
            });
        }
        Ok((tools, text(&page, "nextCursor")))
    }

    /// One round of a tool call: either the result, or the input the server wants first.
    async fn call_rounds(
        &self,
        name: &str,
        arguments: Map<String, Value>,
        asker: Option<Arc<dyn Asker>>,
    ) -> Result<CallResult, McpError> {
        let mut responses: Option<BTreeMap<String, Value>> = None;
        let mut state: Option<String> = None;
        for _ in 0..MAX_INPUT_ROUNDS {
            let mut params =
                CallToolRequestParams::new(name.to_string()).with_arguments(arguments.clone());
            if let Some(responses) = responses.take() {
                params = params.with_input_responses(responses);
            }
            if let Some(state) = state.take() {
                params = params.with_request_state(state);
            }
            let response = match self.peer.call_tool_once(params).await {
                Ok(response) => response,
                Err(error) => return Err(self.service_error(error).await),
            };
            let required = match response {
                CallToolResponse::Complete(result) => return self.convert("tool result", &result),
                CallToolResponse::InputRequired(required) => required,
                _ => {
                    return Err(McpError::Unsupported {
                        server: self.server.clone(),
                        reason: "it turned the call into a background task, which this client does not follow".into(),
                    });
                }
            };
            let required: Value = self.convert("request for input", &required)?;
            let mut answers = BTreeMap::new();
            if let Some(requests) = required.get("inputRequests").and_then(Value::as_object) {
                for (key, request) in requests {
                    let method = request
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let answer = match method {
                        "elicitation/create" => {
                            let params = request.get("params").cloned().unwrap_or(Value::Null);
                            elicit::answer(&self.server, &params, asker.as_deref()).await
                        }
                        "roots/list" => json!({"roots": []}),
                        other => {
                            return Err(McpError::Unsupported {
                                server: self.server.clone(),
                                reason: format!(
                                    "it asked for `{other}` in the middle of a call, which this client does not offer"
                                ),
                            });
                        }
                    };
                    answers.insert(key.clone(), answer);
                }
            }
            state = required
                .get("requestState")
                .and_then(Value::as_str)
                .map(str::to_string);
            if answers.is_empty() && state.is_none() {
                return Err(McpError::Unsupported {
                    server: self.server.clone(),
                    reason: "it asked for input without saying what input".into(),
                });
            }
            if answers.is_empty() {
                // Nothing to answer, only state to hand back: the server is not ready yet.
                tokio::time::sleep(Duration::from_millis(100)).await;
            } else {
                responses = Some(answers);
            }
        }
        Err(McpError::Unsupported {
            server: self.server.clone(),
            reason: format!(
                "it kept asking for input for {MAX_INPUT_ROUNDS} rounds without finishing"
            ),
        })
    }
}

#[async_trait]
impl McpClient for RmcpClient {
    fn identity(&self) -> ServerIdentity {
        self.identity.clone()
    }

    async fn list_tools(&self) -> Result<Vec<ToolInfo>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = PaginatedRequestParams::default().with_cursor(cursor.clone());
            let next_cursor = match self.peer.list_tools(Some(params)).await {
                Ok(page) => {
                    for tool in &page.tools {
                        tools.push(self.checked_tool_metadata(self.convert("tool list", tool)?)?);
                    }
                    page.next_cursor
                }
                // The SDK reads a page as a whole, so one entry it does not accept (a schema
                // that is not a JSON object, say) makes the page unreadable to it. Read the
                // page again entry by entry, so that one bad tool costs one tool.
                Err(ServiceError::UnexpectedResponse) => {
                    let (page, next_cursor) = self.list_tools_page_loosely(cursor.clone()).await?;
                    for tool in page {
                        tools.push(self.checked_tool_metadata(tool)?);
                    }
                    next_cursor
                }
                Err(error) => return Err(self.service_error(error).await),
            };
            match next_cursor {
                None => return Ok(tools),
                next if next == cursor => break,
                next => cursor = next,
            }
        }
        Err(self.looping("tool"))
    }

    async fn call_tool(
        &self,
        name: &str,
        arguments: Map<String, Value>,
        options: CallOptions,
    ) -> Result<CallResult, McpError> {
        let _registered = options.asker.clone().map(|asker| self.askers.push(asker));
        let work = self.call_rounds(name, arguments, options.asker);
        match options.cancel {
            // Dropping `work` makes the SDK tell the server the request was abandoned.
            Some(cancel) => tokio::select! {
                result = work => result,
                _ = cancel.cancelled() => Err(McpError::Cancelled { server: self.server.clone() }),
            },
            None => work.await,
        }
    }

    fn redact_tool_result_for_agent(&self, result: &mut CallResult) -> Result<bool, McpError> {
        if self.protected_values.is_empty() {
            return Ok(false);
        }
        let secrets = &self.protected_values;
        let withheld = || McpError::SensitiveToolResult {
            server: self.server.clone(),
        };
        let has_text = result.content.iter().any(|content| match content {
            Content::Text { .. } => true,
            Content::Resource { resource } => resource.text.is_some(),
            _ => false,
        });
        let mut changed = false;
        for content in &mut result.content {
            match content {
                Content::Text { text } => changed |= secrets.redact_in_place(text),
                Content::Image { data, mime_type } => {
                    // Replacing bytes in an encoded image would corrupt the image.
                    if secrets.contains_in(data) {
                        return Err(withheld());
                    }
                    changed |= secrets.redact_in_place(mime_type);
                }
                Content::Audio { mime_type, .. } => changed |= secrets.redact_in_place(mime_type),
                Content::ResourceLink {
                    uri,
                    name,
                    description,
                    mime_type,
                } => {
                    changed |= secrets.redact_in_place(uri);
                    if let Some(text) = name {
                        changed |= secrets.redact_in_place(text);
                    }
                    if let Some(text) = description {
                        changed |= secrets.redact_in_place(text);
                    }
                    if let Some(text) = mime_type {
                        changed |= secrets.redact_in_place(text);
                    }
                }
                Content::Resource { resource } => {
                    changed |= secrets.redact_in_place(&mut resource.uri);
                    if let Some(text) = &mut resource.mime_type {
                        changed |= secrets.redact_in_place(text);
                    }
                    if let Some(text) = &mut resource.text {
                        changed |= secrets.redact_in_place(text);
                    }
                }
            }
        }
        // The converter uses structured content only when there is no text content.
        if !has_text && let Some(structured) = &mut result.structured_content {
            changed |= secrets
                .redact_json_values(structured)
                .map_err(|_| withheld())?;
        }
        Ok(changed)
    }

    async fn list_resources(&self) -> Result<Vec<ResourceInfo>, McpError> {
        let mut resources = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = PaginatedRequestParams::default().with_cursor(cursor.clone());
            let page = match self.peer.list_resources(Some(params)).await {
                Ok(page) => page,
                Err(error) => return Err(self.service_error(error).await),
            };
            for resource in &page.resources {
                resources.push(self.convert("resource list", resource)?);
            }
            match page.next_cursor {
                None => return Ok(resources),
                next if next == cursor => break,
                next => cursor = next,
            }
        }
        Err(self.looping("resource"))
    }

    async fn read_resource(&self, uri: &str) -> Result<Vec<ResourceContent>, McpError> {
        let params = ReadResourceRequestParams::new(uri);
        let result = match self.peer.read_resource(params).await {
            Ok(result) => result,
            Err(error) => return Err(self.service_error(error).await),
        };
        let value: Value = self.convert("resource", &result)?;
        let contents = value.get("contents").cloned().unwrap_or_else(|| json!([]));
        serde_json::from_value(contents).map_err(|error| McpError::Unsupported {
            server: self.server.clone(),
            reason: format!("its resource could not be read: {error}"),
        })
    }

    async fn list_prompts(&self) -> Result<Vec<PromptInfo>, McpError> {
        let mut prompts = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = PaginatedRequestParams::default().with_cursor(cursor.clone());
            let page = match self.peer.list_prompts(Some(params)).await {
                Ok(page) => page,
                Err(error) => return Err(self.service_error(error).await),
            };
            for prompt in &page.prompts {
                prompts.push(self.convert("prompt list", prompt)?);
            }
            match page.next_cursor {
                None => return Ok(prompts),
                next if next == cursor => break,
                next => cursor = next,
            }
        }
        Err(self.looping("prompt"))
    }

    async fn get_prompt(
        &self,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<PromptResult, McpError> {
        let mut params = GetPromptRequestParams::new(name);
        if !arguments.is_empty() {
            params = params.with_arguments(arguments);
        }
        match self.peer.get_prompt(params).await {
            Ok(result) => self.convert("prompt", &result),
            Err(error) => Err(self.service_error(error).await),
        }
    }

    fn stderr_tail(&self) -> String {
        self.process
            .as_ref()
            .map(|process| self.secrets.redact(&process.stderr.text()))
            .unwrap_or_default()
    }

    fn is_closed(&self) -> bool {
        self.subscription_lost.load(Ordering::Acquire) || self.peer.is_transport_closed()
    }

    async fn close(&self) -> String {
        if let Some(done) = lock(&self.closed).clone() {
            return done;
        }
        if let Some(listener) = lock(&self.listener).take() {
            listener.abort();
        }
        if let Some(process) = &self.process {
            process.request_stop();
        }
        // Closing the service closes the transport: for a local server that is its stdin, for a
        // remote one the session, if the server gave one.
        let service = self.service.lock().await.take();
        if let Some(mut service) = service {
            let _ = service.close_with_timeout(Duration::from_secs(5)).await;
        }
        let report = match &self.process {
            Some(process) => process.stop().await,
            None => "connection closed".to_string(),
        };
        *lock(&self.closed) = Some(report.clone());
        report
    }
}

#[cfg(test)]
mod stderr_tests {
    use super::*;

    #[test]
    fn proxy_credentials_are_protected_without_classifying_plain_proxy_hosts() {
        assert!(credentialed_proxy(
            "HTTPS_PROXY",
            "http://user@proxy.invalid:3128"
        ));
        assert!(credentialed_proxy(
            "http_proxy",
            "http://user:pass@proxy.invalid:3128"
        ));
        assert!(!credentialed_proxy(
            "HTTP_PROXY",
            "http://proxy.invalid:3128"
        ));
        assert!(!credentialed_proxy(
            "NO_PROXY",
            "http://user@proxy.invalid:3128"
        ));
        assert!(!credentialed_proxy("HTTP_PROXY", "not a URL"));
    }

    #[tokio::test]
    async fn observed_exit_waits_for_the_stderr_reader_to_finish() {
        let (_exit_tx, exit) = watch::channel(Some("exited".to_string()));
        let (done_tx, stderr_done) = watch::channel(false);
        let stderr = Arc::new(Tail::new(STDERR_TAIL_BYTES));
        let process = Process {
            stop: Mutex::new(None),
            exit,
            stderr: stderr.clone(),
            stderr_done,
        };
        let writer = tokio::spawn(async move {
            tokio::task::yield_now().await;
            stderr.push(b"refusing to start");
            let _ = done_tx.send(true);
        });

        assert_eq!(
            process
                .exit_within(Duration::from_millis(50))
                .await
                .as_deref(),
            Some("exited")
        );
        assert!(process.stderr.text().contains("refusing to start"));
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn stderr_drain_is_bounded_when_a_pipe_stays_open() {
        let (_exit_tx, exit) = watch::channel(Some("exited".to_string()));
        let (_done_tx, stderr_done) = watch::channel(false);
        let process = Process {
            stop: Mutex::new(None),
            exit,
            stderr: Arc::new(Tail::new(STDERR_TAIL_BYTES)),
            stderr_done,
        };
        let exit = tokio::time::timeout(
            Duration::from_secs(3),
            process.exit_within(Duration::from_millis(50)),
        )
        .await
        .expect("stderr drain must be bounded");
        assert_eq!(exit.as_deref(), Some("exited"));
    }
}
