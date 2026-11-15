//! A fake streamable-HTTP MCP server on 127.0.0.1, with an optional fake OAuth authorization
//! server on the same origin. Driven by the same `protocol.rs` as the stdio fake.

use super::protocol::{Action, Era, Fake};
use axum::body::{Body, Bytes};
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, Response, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

/// How the server answers a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// One `application/json` body.
    Json,
    /// A `text/event-stream` body carrying the messages, then the end of the stream.
    Sse,
}

/// What a request must carry to be let in.
#[derive(Clone, Debug)]
pub enum Guard {
    Open,
    /// This header with exactly this value. A miss is a bare `401`.
    Header {
        name: String,
        value: String,
    },
    /// `Authorization: Bearer <the token the fake authorization server issues>`. A miss is a
    /// `401` with a `WWW-Authenticate` challenge pointing at the resource metadata.
    OAuth,
}

pub const ACCESS_TOKEN: &str = "access-token-1";
pub const REFRESH_TOKEN: &str = "refresh-token-1";
pub const AUTH_CODE: &str = "auth-code-1";

/// One request the MCP endpoint received.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub headers: HashMap<String, String>,
}

pub struct App {
    fake: Fake,
    reply: Reply,
    guard: Guard,
    base: OnceLock<String>,
    pub seen: Mutex<Vec<Seen>>,
    pub rejected: AtomicUsize,
    pub registrations: AtomicUsize,
    pub token_requests: Mutex<Vec<HashMap<String, String>>>,
    /// Optional fixture text inserted into tool metadata before sending a list response.
    pub tool_description: Mutex<Option<String>>,
    /// Optional text substituted into a tool result.
    pub tool_result: Mutex<Option<String>>,
    /// Optional text substituted into the server identity.
    pub identity: Mutex<Option<String>>,
    subscription_stop: watch::Sender<bool>,
}

impl App {
    fn base(&self) -> &str {
        self.base.get().map(String::as_str).unwrap_or_default()
    }
}

pub struct HttpFake {
    /// The MCP endpoint.
    pub url: String,
    /// The origin, without a trailing slash.
    pub base: String,
    pub app: Arc<App>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for HttpFake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HttpFake {
    pub async fn start(era: Era, reply: Reply, guard: Guard) -> HttpFake {
        let (subscription_stop, _) = watch::channel(false);
        let app = Arc::new(App {
            fake: Fake::new(era),
            reply,
            guard,
            base: OnceLock::new(),
            seen: Mutex::new(Vec::new()),
            rejected: AtomicUsize::new(0),
            registrations: AtomicUsize::new(0),
            token_requests: Mutex::new(Vec::new()),
            tool_description: Mutex::new(None),
            tool_result: Mutex::new(None),
            identity: Mutex::new(None),
            subscription_stop,
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        app.base.set(base.clone()).expect("base set once");
        let router = Router::new()
            .route("/mcp", post(mcp_post).get(not_allowed).delete(not_allowed))
            .route("/moved", post(moved))
            .route(
                "/.well-known/oauth-protected-resource",
                get(resource_metadata),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(resource_metadata),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(server_metadata),
            )
            .route("/register", post(register))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .with_state(app.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        HttpFake {
            url: format!("{base}/mcp"),
            base,
            app,
            task,
        }
    }

    /// The headers of every request whose JSON-RPC method was `method`.
    pub fn headers_of(&self, method: &str) -> Vec<HashMap<String, String>> {
        self.app
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| seen.method == method)
            .map(|seen| seen.headers.clone())
            .collect()
    }

    pub fn methods(&self) -> Vec<String> {
        self.app
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|seen| seen.method.clone())
            .collect()
    }

    /// Close the long-lived notification stream, simulating a lost subscription.
    pub fn stop_subscription(&self) {
        self.app.subscription_stop.send_replace(true);
    }
}

fn respond(status: StatusCode, content_type: &str, body: String) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", content_type)
        .body(Body::from(body))
        .expect("a valid response")
}

async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

/// The endpoint moved, on this same origin: a `307` that keeps method and body.
async fn moved() -> Response<Body> {
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header("location", "/mcp")
        .body(Body::empty())
        .expect("a valid response")
}

async fn mcp_post(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Response<Body> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    match &app.guard {
        Guard::Open => {}
        Guard::Header { name, value } => {
            if header(name).as_deref() != Some(value.as_str()) {
                app.rejected.fetch_add(1, Ordering::SeqCst);
                return respond(StatusCode::UNAUTHORIZED, "text/plain", "wrong key".into());
            }
        }
        Guard::OAuth => {
            if header("authorization").as_deref() != Some(&format!("Bearer {ACCESS_TOKEN}")) {
                app.rejected.fetch_add(1, Ordering::SeqCst);
                return Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .header(
                        "www-authenticate",
                        format!(
                            "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
                            app.base()
                        ),
                    )
                    .body(Body::empty())
                    .expect("a valid response");
            }
        }
    }
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return respond(StatusCode::BAD_REQUEST, "text/plain", "not json".into());
    };
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("(response)")
        .to_string();
    app.seen.lock().unwrap().push(Seen {
        method: method.clone(),
        headers: headers
            .iter()
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_string())))
            .collect(),
    });
    let request_id = message.get("id").cloned();
    let is_request = message.get("method").is_some() && request_id.is_some();
    let mut messages = Vec::new();
    for action in app.fake.handle(&message) {
        match action {
            Action::Send(message) => messages.push(message),
            Action::SendLater {
                delay_ms, message, ..
            } => {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                messages.push(message);
            }
            Action::Stderr(_) | Action::Exit(_) => {}
        }
    }
    if !is_request {
        return Response::builder()
            .status(StatusCode::ACCEPTED)
            .body(Body::empty())
            .expect("a valid response");
    }
    let mut answer = messages
        .iter()
        .find(|candidate| {
            candidate.get("id") == request_id.as_ref() && candidate.get("method").is_none()
        })
        .cloned();
    if method == "tools/list"
        && let Some(description) = app.tool_description.lock().unwrap().clone()
        && let Some(tool) = answer
            .as_mut()
            .and_then(|value| value.pointer_mut("/result/tools/0"))
    {
        tool["description"] = json!(description);
    }
    if method == "tools/call"
        && let Some(text) = app.tool_result.lock().unwrap().clone()
        && let Some(result) = answer
            .as_mut()
            .and_then(|value| value.pointer_mut("/result"))
    {
        result["content"] = json!([{"type":"text", "text":text}]);
    }
    if matches!(method.as_str(), "initialize" | "server/discover")
        && let Some(identity) = app.identity.lock().unwrap().clone()
        && let Some(result) = answer.as_mut().and_then(|value| value.get_mut("result"))
    {
        result["instructions"] = json!(identity);
        let server = if method == "initialize" {
            &mut result["serverInfo"]
        } else {
            &mut result["_meta"]["io.modelcontextprotocol/serverInfo"]
        };
        server["name"] = json!(identity);
        server["version"] = json!(identity);
    }
    match (app.reply, answer) {
        (Reply::Json, Some(answer)) => {
            respond(StatusCode::OK, "application/json", answer.to_string())
        }
        // No single answer to give (a subscription), or the test asked for a stream.
        (_, answer) => {
            let mut body = String::from(": fake stream\n\n");
            for message in &messages {
                body.push_str(&format!("event: message\ndata: {message}\n\n"));
            }
            if method == "subscriptions/listen" && answer.is_none() {
                // A subscription acknowledgement is only the first part of a long-lived
                // stream. Keep it open until the test explicitly ends the subscription.
                let stop = app.subscription_stop.subscribe();
                let first = stream::once(async move { Ok::<Bytes, Infallible>(Bytes::from(body)) });
                let rest = stream::unfold(stop, |mut stop| async move {
                    if !*stop.borrow() {
                        let _ = stop.changed().await;
                    }
                    None::<(Result<Bytes, Infallible>, watch::Receiver<bool>)>
                });
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(first.chain(rest)))
                    .expect("a valid response")
            } else {
                respond(StatusCode::OK, "text/event-stream", body)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The fake authorization server
// ---------------------------------------------------------------------------------------------

async fn resource_metadata(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({
        "resource": format!("{}/mcp", app.base()),
        "authorization_servers": [app.base()],
        "scopes_supported": ["mcp"]
    }))
}

async fn server_metadata(State(app): State<Arc<App>>) -> Json<Value> {
    let base = app.base();
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["mcp"]
    }))
}

async fn register(State(app): State<Arc<App>>, Json(body): Json<Value>) -> Response<Body> {
    app.registrations.fetch_add(1, Ordering::SeqCst);
    let answer = json!({
        "client_id": "client-from-registration",
        "client_name": body.get("client_name").cloned().unwrap_or(Value::Null),
        "redirect_uris": body.get("redirect_uris").cloned().unwrap_or_else(|| json!([])),
        "token_endpoint_auth_method": "none"
    });
    respond(StatusCode::CREATED, "application/json", answer.to_string())
}

/// The "browser" step: a real server would show a consent page. This one consents at once and
/// redirects back with a code, provided the request carries a PKCE challenge.
async fn authorize(Query(query): Query<HashMap<String, String>>) -> Response<Body> {
    let (Some(redirect), Some(state)) = (query.get("redirect_uri"), query.get("state")) else {
        return respond(
            StatusCode::BAD_REQUEST,
            "text/plain",
            "missing redirect_uri or state".into(),
        );
    };
    if query.get("code_challenge_method").map(String::as_str) != Some("S256")
        || query
            .get("code_challenge")
            .is_none_or(|challenge| challenge.is_empty())
    {
        return respond(
            StatusCode::BAD_REQUEST,
            "text/plain",
            "PKCE is required".into(),
        );
    }
    let state: String = url::form_urlencoded::byte_serialize(state.as_bytes()).collect();
    Response::builder()
        .status(StatusCode::FOUND)
        .header(
            "location",
            format!("{redirect}?code={AUTH_CODE}&state={state}"),
        )
        .body(Body::empty())
        .expect("a valid response")
}

async fn token(
    State(app): State<Arc<App>>,
    Form(form): Form<HashMap<String, String>>,
) -> Response<Body> {
    app.token_requests.lock().unwrap().push(form.clone());
    let grant = form.get("grant_type").map(String::as_str);
    let ok = match grant {
        Some("authorization_code") => {
            form.get("code").map(String::as_str) == Some(AUTH_CODE)
                && form
                    .get("code_verifier")
                    .is_some_and(|verifier| verifier.len() >= 43)
        }
        Some("refresh_token") => {
            form.get("refresh_token").map(String::as_str) == Some(REFRESH_TOKEN)
        }
        _ => false,
    };
    if !ok {
        return respond(
            StatusCode::BAD_REQUEST,
            "application/json",
            json!({"error": "invalid_grant"}).to_string(),
        );
    }
    respond(
        StatusCode::OK,
        "application/json",
        json!({
            "access_token": ACCESS_TOKEN,
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": REFRESH_TOKEN,
            "scope": "mcp"
        })
        .to_string(),
    )
}
