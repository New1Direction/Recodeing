//! A loopback-only, single-use browser client for one live `recode-line@v1` session.
//!
//! This is not a remote control service or a sandbox. See `docs/DASHBOARD.md` for its limits.

use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::StreamExt;
use recode_core::Coded;
use recode_line::{InBlock, InMessage};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    process::Command,
};
use tokio_util::codec::{FramedRead, LinesCodec};

const MAX_INPUT_LINE: usize = 16 * 1024;
const MAX_INPUT_TOTAL: usize = 256 * 1024;
const MAX_OUTPUT_LINE: usize = 1024 * 1024;
const MAX_EVENTS: usize = 10_000;
const CUT_LINE: &[u8] = b"{\"type\":\"cut\"}\n";
const INPUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const SOCKET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const HTML: &str = include_str!("../ui/index.html");
const CSS: &str = include_str!("../ui/dashboard.css");
const JS: &str = include_str!("../ui/dashboard.js");

/// Startup settings selected by the local operator, not by the browser.
pub struct DashboardConfig {
    /// The `recode` binary to run.
    pub executable: PathBuf,
    /// The project directory used by the agent.
    pub project: PathBuf,
    /// Fixed arguments for the child process.
    pub child_args: Vec<OsString>,
    /// Port on 127.0.0.1, or zero for an available port.
    pub port: u16,
}

/// Errors starting or serving the local dashboard.
#[derive(Debug, thiserror::Error)]
pub enum DashboardError {
    /// The operating system could not supply a session secret.
    #[error("could not create a dashboard access secret")]
    Random,
    /// The local listener could not be started or served.
    #[error("dashboard listener failed: {0}")]
    Listener(#[source] std::io::Error),
}

impl Coded for DashboardError {
    fn code(&self) -> &'static str {
        match self {
            Self::Random => "dashboard_random_unavailable",
            Self::Listener(_) => "dashboard_listener_failed",
        }
    }
}

struct Shared {
    host: String,
    origin: String,
    protocol: String,
    config: DashboardConfig,
    claimed: AtomicBool,
}

/// A bound dashboard, before its serving loop begins.
pub struct Dashboard {
    listener: TcpListener,
    state: Arc<Shared>,
    token: String,
}

impl Dashboard {
    /// Bind only to IPv4 loopback and create a fresh, unpredictable single-session secret.
    pub async fn bind(config: DashboardConfig) -> Result<Self, DashboardError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port))
            .await
            .map_err(DashboardError::Listener)?;
        let address = listener.local_addr().map_err(DashboardError::Listener)?;
        let mut secret = [0_u8; 32];
        getrandom::fill(&mut secret).map_err(|_| DashboardError::Random)?;
        let token = hex::encode(secret);
        let host = format!("127.0.0.1:{}", address.port());
        let state = Arc::new(Shared {
            origin: format!("http://{host}"),
            host,
            protocol: format!("recode-v1.{token}"),
            config,
            claimed: AtomicBool::new(false),
        });
        Ok(Self {
            listener,
            state,
            token,
        })
    }

    /// The private link. The fragment is kept out of ordinary HTTP requests.
    pub fn url(&self) -> String {
        format!("{}/#{}", self.state.origin, self.token)
    }

    /// Serve until interrupted. A successful WebSocket connection consumes this instance.
    pub async fn serve(self) -> Result<(), DashboardError> {
        let app = router(self.state);
        axum::serve(self.listener, app)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(DashboardError::Listener)
    }

    /// Bound loopback address, useful to local hosts embedding this service.
    pub fn local_addr(&self) -> Result<SocketAddr, DashboardError> {
        self.listener.local_addr().map_err(DashboardError::Listener)
    }
}

fn router(state: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/dashboard.css", get(css))
        .route("/dashboard.js", get(js))
        .route("/session", get(upgrade))
        .with_state(state)
}

fn host_matches(headers: &HeaderMap, state: &Shared) -> bool {
    headers.get(header::HOST).and_then(|v| v.to_str().ok()) == Some(state.host.as_str())
}

fn authenticated(headers: &HeaderMap, state: &Shared) -> bool {
    host_matches(headers, state)
        && headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(state.origin.as_str())
        && headers
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|protocols| protocols.split(',').any(|p| p.trim() == state.protocol))
}

fn asset(
    headers: &HeaderMap,
    state: &Shared,
    content_type: &'static str,
    body: &'static str,
) -> Response {
    if !host_matches(headers, state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self' ws://{}; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        state.host
    );
    let mut response = (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
        .into_response();
    if let Ok(value) = csp.parse() {
        response
            .headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, value);
    }
    response
}

async fn index(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset(&headers, &state, "text/html; charset=utf-8", HTML)
}
async fn css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset(&headers, &state, "text/css; charset=utf-8", CSS)
}
async fn js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset(&headers, &state, "text/javascript; charset=utf-8", JS)
}

async fn upgrade(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !authenticated(&headers, &state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if state
        .claimed
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return StatusCode::CONFLICT.into_response();
    }
    ws.max_message_size(MAX_INPUT_LINE)
        .max_frame_size(MAX_INPUT_LINE)
        .protocols([state.protocol.clone()])
        .on_upgrade(move |socket| session(socket, state))
}

fn valid_input(line: &str, first_sent: bool) -> bool {
    let Ok(Some(input)) = recode_line::parse_in_line(line, 1) else {
        return false;
    };
    match input {
        InMessage::User { content, .. } => {
            matches!(content.as_slice(), [InBlock::Text { text }] if !text.trim().is_empty())
        }
        InMessage::Answer { .. }
        | InMessage::Cut
        | InMessage::Unsend { .. }
        | InMessage::ShutdownAfterTurn
        | InMessage::Shutdown => first_sent,
        InMessage::Bounce => false,
    }
}

fn fits_input_budget(sent: usize, next: usize, is_cut: bool) -> bool {
    let reserve = if is_cut { 0 } else { CUT_LINE.len() };
    sent.checked_add(next)
        .and_then(|size| size.checked_add(reserve))
        .is_some_and(|size| size <= MAX_INPUT_TOTAL)
}

struct StreamCheck {
    started: bool,
    session_id: Value,
    result: bool,
    events: usize,
}

impl StreamCheck {
    fn new() -> Self {
        Self {
            started: false,
            session_id: Value::Null,
            result: false,
            events: 0,
        }
    }

    fn accept(&mut self, line: &str) -> bool {
        self.events += 1;
        if self.events > MAX_EVENTS || self.result {
            return false;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        let Some(object) = value.as_object() else {
            return false;
        };
        let Some(kind) = object.get("type").and_then(Value::as_str) else {
            return false;
        };
        if !self.started {
            if kind != "system"
                || object.get("subtype").and_then(Value::as_str) != Some("init")
                || object.get("protocol").and_then(Value::as_str) != Some("recode-line@v1")
            {
                return false;
            }
            let Some(session_id) = object.get("session_id") else {
                return false;
            };
            if !session_id.is_null() && !session_id.is_string() {
                return false;
            }
            self.session_id = session_id.clone();
            self.started = true;
            return true;
        }
        if object.get("session_id") != Some(&self.session_id)
            || object
                .get("parent_tool_use_id")
                .is_some_and(|v| !v.is_null())
            || (kind == "system" && object.get("subtype").and_then(Value::as_str) == Some("init"))
        {
            return false;
        }
        if kind == "result" {
            self.result = true;
        }
        true
    }
}

async fn notice(socket: &mut WebSocket, subtype: &str, message: &str) {
    let value = json!({"type":"dashboard", "format":"recode-dashboard@v1", "subtype":subtype, "message":message});
    let _ = tokio::time::timeout(
        SOCKET_TIMEOUT,
        socket.send(Message::Text(value.to_string().into())),
    )
    .await;
}

async fn write_input<W: AsyncWrite + Unpin>(
    input: &mut W,
    line: &[u8],
    timeout: std::time::Duration,
) -> bool {
    matches!(
        tokio::time::timeout(timeout, async {
            input.write_all(line).await?;
            input.write_all(b"\n").await?;
            input.flush().await
        })
        .await,
        Ok(Ok(()))
    )
}

async fn session(mut socket: WebSocket, state: Arc<Shared>) {
    let mut child = match Command::new(&state.config.executable)
        .args(&state.config.child_args)
        .current_dir(&state.config.project)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            notice(
                &mut socket,
                "error",
                "Could not start Recode. Check the launching terminal.",
            )
            .await;
            return;
        }
    };
    let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        notice(&mut socket, "error", "Could not open the agent session.").await;
        return;
    };
    let mut output = FramedRead::new(output, LinesCodec::new_with_max_length(MAX_OUTPUT_LINE));
    let mut check = StreamCheck::new();
    let mut first_sent = false;
    let mut sent_bytes = 0_usize;
    let mut disconnected = false;
    let mut uncertain_input = false;
    loop {
        tokio::select! {
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(line))) => {
                    let size = line.len().saturating_add(1);
                    let is_cut = matches!(recode_line::parse_in_line(&line, 1), Ok(Some(InMessage::Cut)));
                    if size > MAX_INPUT_LINE || !fits_input_budget(sent_bytes, size, is_cut)
                        || !valid_input(&line, first_sent) {
                        notice(&mut socket, "input_rejected", "Input is unsupported or exceeds the session limit. Stop the turn or close the session, then inspect the project.").await;
                        continue;
                    }
                    if !write_input(&mut input, line.as_bytes(), INPUT_TIMEOUT).await {
                        uncertain_input = true;
                        notice(&mut socket, "error", "The agent's input outcome is unknown; inspect the project before retrying.").await;
                        break;
                    }
                    sent_bytes += size;
                    first_sent = true;
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Binary(_))) => notice(&mut socket, "input_rejected", "Only text messages are supported.").await,
                _ => { disconnected = true; break; }
            },
            line = output.next() => match line {
                Some(Ok(line)) if check.accept(&line) => {
                    if !matches!(tokio::time::timeout(SOCKET_TIMEOUT, socket.send(Message::Text(line.into()))).await, Ok(Ok(()))) { disconnected = true; break; }
                }
                Some(_) => {
                    notice(&mut socket, "error", "The agent returned an invalid or oversized event; inspect the project before retrying.").await;
                    break;
                }
                None => {
                    if !check.result {
                        notice(&mut socket, "error", "The agent ended without a result. Check the launching terminal and inspect the project before retrying.").await;
                    } else {
                        notice(&mut socket, "closed", "Session ended. Start a new dashboard for another session.").await;
                    }
                    break;
                }
            }
        }
    }
    if disconnected || !check.result {
        if first_sent && !uncertain_input && fits_input_budget(sent_bytes, CUT_LINE.len(), true) {
            let _ = write_input(&mut input, &CUT_LINE[..CUT_LINE.len() - 1], INPUT_TIMEOUT).await;
        }
        eprintln!(
            "Dashboard session interrupted; inspect the project and any running work before retrying."
        );
    }
    drop(input);
    if tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Shared {
        Shared {
            host: "127.0.0.1:1234".into(),
            origin: "http://127.0.0.1:1234".into(),
            protocol: "recode-v1.secret".into(),
            config: DashboardConfig {
                executable: PathBuf::new(),
                project: PathBuf::new(),
                child_args: vec![],
                port: 0,
            },
            claimed: AtomicBool::new(false),
        }
    }

    #[test]
    fn session_requires_exact_host_origin_and_secret() {
        let state = state();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            "recode-v1.secret".parse().unwrap(),
        );
        assert!(authenticated(&headers, &state));
        headers.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!authenticated(&headers, &state));
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        headers.insert(header::HOST, "evil.example:1234".parse().unwrap());
        assert!(!authenticated(&headers, &state));
        headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            "recode-v1.secret-extra".parse().unwrap(),
        );
        assert!(!authenticated(&headers, &state));
    }

    #[test]
    fn only_supported_bounded_text_inputs_can_reach_child() {
        let user = r#"{"type":"user","message":{"content":"hello"}}"#;
        assert!(valid_input(user, false));
        assert!(!valid_input(r#"{"type":"cut"}"#, false));
        assert!(valid_input(r#"{"type":"cut"}"#, true));
        assert!(!valid_input(r#"{"type":"bounce"}"#, true));
        assert!(!valid_input(r#"{"type":"cut","type":"user"}"#, true));
        assert!(!valid_input(
            r#"{"type":"user","message":{"content":" "}}"#,
            false
        ));
    }

    #[test]
    fn input_budget_keeps_room_for_one_cut() {
        let sent = MAX_INPUT_TOTAL - CUT_LINE.len();
        assert!(!fits_input_budget(sent, 1, false));
        assert!(fits_input_budget(sent, CUT_LINE.len(), true));
        assert!(!fits_input_budget(MAX_INPUT_TOTAL, CUT_LINE.len(), true));
        assert!(!fits_input_budget(usize::MAX, 1, false));
    }

    #[tokio::test]
    async fn stalled_child_input_has_a_bounded_wait() {
        let (mut writer, _unread) = tokio::io::duplex(1);
        assert!(
            !write_input(
                &mut writer,
                b"longer than the pipe",
                std::time::Duration::from_millis(20)
            )
            .await
        );
    }

    #[test]
    fn output_requires_init_and_consistent_session() {
        let mut stream = StreamCheck::new();
        assert!(!stream.accept(r#"{"type":"assistant","session_id":null}"#));
        assert!(stream.accept(
            r#"{"type":"system","subtype":"init","protocol":"recode-line@v1","session_id":null}"#
        ));
        assert!(!stream.accept(r#"{"type":"assistant","session_id":"other"}"#));
        assert!(stream.accept(r#"{"type":"result","session_id":null}"#));
        assert!(!stream.accept(r#"{"type":"assistant","session_id":null}"#));
    }
}
