//! A local fake of OpenAI's sign-in host and API host, for tests only. It is compiled for this
//! crate's own tests and behind the `testkit` feature for the dashboard's tests; it is never part
//! of a normal build. Being test support, it panics on its own mistakes instead of returning
//! errors.
//!
//! One listener on `127.0.0.1` plays both hosts:
//!
//! | Request | What the fake does |
//! | --- | --- |
//! | `GET /api/accounts/authorize` | Records the query and redirects to `redirect_uri`, as the browser would be |
//! | `POST /api/accounts/oauth/token` | Checks the code and the PKCE verifier, or rotates the refresh token |
//! | `GET /.well-known/jwks.json` | The key that signs the fake's ID tokens |
//! | `GET /.well-known/openid-configuration` | Names the revocation address |
//! | `POST /oauth/revoke` | Records the token |
//! | `GET /v1/models`, `POST /v1/responses` | Check the bearer, record the request, answer from the script |
//!
//! # Limits
//!
//! It shows that this program follows the flow as OpenAI documents it. It cannot show that the
//! real service behaves as documented.

use super::{Endpoints, SCOPES, oauth};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// One request to the fake API host.
#[derive(Clone, Debug)]
pub struct ApiRequest {
    pub method: String,
    pub path: String,
    /// Header names are lowercased.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl ApiRequest {
    /// The body as JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("the request body is JSON")
    }
}

/// What the fake does and what it has seen. Tests change the first group and read the second.
pub struct FakeState {
    /// The client id handed out at first registration.
    pub issued_client_id: String,
    pub subject: String,
    pub email: Option<String>,
    /// The scopes the fake grants.
    pub granted_scope: String,
    /// Answer the authorize request with `error=access_denied`.
    pub deny: bool,
    /// Leave the issued client id off the redirect.
    pub omit_client_id: bool,
    pub expires_in: u64,
    pub earliest_refresh_at: Option<u64>,
    /// Put this nonce in the ID token instead of the one that was asked for.
    pub nonce_override: Option<String>,
    /// Break the ID token's signature.
    pub bad_signature: bool,
    /// Answer every refresh with this status and OAuth error code.
    pub refresh_error: Option<(u16, String)>,
    /// Wait this long before answering a refresh.
    pub refresh_delay: Duration,
    /// Wait this long before answering the exchange of a code.
    pub code_delay: Duration,
    /// Status, content type and body for `POST /v1/responses`.
    pub responses: (u16, String, Vec<u8>),
    /// Status and body for `GET /v1/models`.
    pub models: (u16, String),
    /// Status for `POST /oauth/revoke`.
    pub revoke_status: u16,

    pub authorize_requests: Vec<BTreeMap<String, String>>,
    pub code_exchanges: Vec<BTreeMap<String, String>>,
    pub refresh_requests: Vec<BTreeMap<String, String>>,
    pub revoked: Vec<BTreeMap<String, String>>,
    pub api_requests: Vec<ApiRequest>,

    codes: BTreeMap<String, PendingCode>,
    counter: u64,
    /// The access token that is valid now.
    pub access_token: Option<String>,
    /// The refresh token that is valid now.
    pub refresh_token: Option<String>,
}

struct PendingCode {
    challenge: String,
    nonce: String,
    redirect_uri: String,
    client_id: String,
}

/// The running fake. Dropping it stops the listener.
pub struct FakeOpenAi {
    addr: SocketAddr,
    state: Arc<Mutex<FakeState>>,
    task: JoinHandle<()>,
}

impl Drop for FakeOpenAi {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Signer {
    key: KeyPair,
    n: Vec<u8>,
    e: Vec<u8>,
}

/// One DER element: its tag, its content, and what follows it.
fn der_element(input: &[u8]) -> (u8, &[u8], &[u8]) {
    let tag = input[0];
    let (len, header) = if input[1] < 0x80 {
        (usize::from(input[1]), 2)
    } else {
        let count = usize::from(input[1] & 0x7f);
        let len = input[2..2 + count]
            .iter()
            .fold(0_usize, |len, byte| (len << 8) | usize::from(*byte));
        (len, 2 + count)
    };
    (tag, &input[header..header + len], &input[header + len..])
}

fn der_unsigned(content: &[u8]) -> Vec<u8> {
    let start = content.iter().position(|byte| *byte != 0).unwrap_or(0);
    content[start..].to_vec()
}

impl Signer {
    fn new() -> Self {
        let key = KeyPair::generate(KeySize::Rsa2048).expect("an RSA key can be generated");
        // The public key is a DER `RSAPublicKey`: SEQUENCE { INTEGER n, INTEGER e }.
        let (_, sequence, _) = der_element(key.public_key().as_ref());
        let (_, n, rest) = der_element(sequence);
        let (_, e, _) = der_element(rest);
        let (n, e) = (der_unsigned(n), der_unsigned(e));
        Self { key, n, e }
    }

    fn jwks(&self) -> Value {
        json!({"keys": [{
            "kty": "RSA", "use": "sig", "alg": "RS256", "kid": "fake-key",
            "n": URL_SAFE_NO_PAD.encode(&self.n), "e": URL_SAFE_NO_PAD.encode(&self.e),
        }]})
    }

    fn sign(&self, claims: &Value, break_signature: bool) -> String {
        let head = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"fake-key","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signed = format!("{head}.{payload}");
        let mut signature = vec![0_u8; self.key.public_modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signed.as_bytes(),
                &mut signature,
            )
            .expect("the token can be signed");
        if break_signature {
            signature[10] ^= 0xff;
        }
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

/// SSE bytes for a list of events: each is sent as `event: <type>` and `data: <json>`.
pub fn sse(events: &[Value]) -> Vec<u8> {
    let mut out = String::new();
    for event in events {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("message");
        out.push_str(&format!("event: {kind}\ndata: {event}\n\n"));
    }
    out.into_bytes()
}

/// A complete, successful Responses stream that says `text`.
pub fn completed_stream(model: &str, text: &str) -> Vec<u8> {
    let item =
        json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]});
    sse(&[
        json!({"type":"response.created","response":{"model":model}}),
        json!({"type":"response.output_text.delta","output_index":0,"delta":text}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{
            "status":"completed","model":model,"output":[item],
            "usage":{"input_tokens":7,"output_tokens":3}
        }}),
    ])
}

/// Do what the browser does first: ask the authorize address and return where it redirects to.
/// The caller then requests that address, which is the loopback callback.
pub async fn follow_authorize(authorize_url: &str) -> String {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .expect("a client can be built");
    let response = client
        .get(authorize_url)
        .send()
        .await
        .expect("the fake answers the authorize request");
    assert_eq!(response.status().as_u16(), 302);
    response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("the fake redirects")
        .to_string()
}

fn form(body: &[u8]) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body)
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

struct Reply {
    status: u16,
    content_type: String,
    location: Option<String>,
    body: Vec<u8>,
}

impl Reply {
    fn json(status: u16, value: Value) -> Self {
        Self {
            status,
            content_type: "application/json".into(),
            location: None,
            body: value.to_string().into_bytes(),
        }
    }

    fn oauth_error(status: u16, code: &str) -> Self {
        Self::json(
            status,
            json!({"error": code, "error_description": "scripted"}),
        )
    }
}

impl FakeOpenAi {
    /// Start the fake on a free loopback port.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback port is free");
        let addr = listener.local_addr().expect("the listener has an address");
        let state = Arc::new(Mutex::new(FakeState {
            issued_client_id: "oaiapp_fake_client".into(),
            subject: "user-123".into(),
            email: Some("person@example.com".into()),
            granted_scope: SCOPES.into(),
            deny: false,
            omit_client_id: false,
            expires_in: 3600,
            earliest_refresh_at: None,
            nonce_override: None,
            bad_signature: false,
            refresh_error: None,
            refresh_delay: Duration::ZERO,
            code_delay: Duration::ZERO,
            responses: (
                200,
                "text/event-stream".into(),
                completed_stream("gpt-6.1-sol", "Hello from the plan."),
            ),
            models: (
                200,
                json!({"models": [
                    {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list"},
                    {"slug": "internal-only", "display_name": "Hidden", "visibility": "hide"},
                    {"slug": "gpt-6.1-sol", "display_name": "GPT-6.1 Sol", "visibility": "list"},
                ]})
                .to_string(),
            ),
            revoke_status: 200,
            authorize_requests: Vec::new(),
            code_exchanges: Vec::new(),
            refresh_requests: Vec::new(),
            revoked: Vec::new(),
            api_requests: Vec::new(),
            codes: BTreeMap::new(),
            counter: 0,
            access_token: None,
            refresh_token: None,
        }));
        let signer = Arc::new(Signer::new());
        let shared = state.clone();
        let issuer = format!("http://{addr}");
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    break;
                };
                let (state, signer, issuer) = (shared.clone(), signer.clone(), issuer.clone());
                tokio::spawn(async move {
                    serve(socket, state, signer, issuer).await;
                });
            }
        });
        Self { addr, state, task }
    }

    /// `http://127.0.0.1:<port>`.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Endpoints that point every address at this fake.
    pub fn endpoints(&self) -> Endpoints {
        Endpoints::at(&self.base_url(), &self.base_url())
    }

    /// Read or change the fake's state.
    pub fn with<T>(&self, action: impl FnOnce(&mut FakeState) -> T) -> T {
        let mut state = self.state.lock().expect("the fake's state is not poisoned");
        action(&mut state)
    }

    /// Every request the API host received.
    pub fn api_requests(&self) -> Vec<ApiRequest> {
        self.with(|state| state.api_requests.clone())
    }
}

async fn read_request(socket: &mut TcpStream) -> Option<ApiRequest> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        if buffer.len() > 1024 * 1024 {
            return None;
        }
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_string();
    let path = request_line.next()?.to_string();
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[head_end..].to_vec();
    while body.len() < length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(ApiRequest {
        method,
        path,
        headers,
        body,
    })
}

async fn serve(
    mut socket: TcpStream,
    state: Arc<Mutex<FakeState>>,
    signer: Arc<Signer>,
    issuer: String,
) {
    let Some(request) = read_request(&mut socket).await else {
        return;
    };
    let delay = {
        let state = state.lock().expect("the fake's state is not poisoned");
        let grant = form(&request.body).get("grant_type").cloned();
        match grant.as_deref() {
            _ if request.path != "/api/accounts/oauth/token" => Duration::ZERO,
            Some("refresh_token") => state.refresh_delay,
            Some("authorization_code") => state.code_delay,
            _ => Duration::ZERO,
        }
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let reply = {
        let mut state = state.lock().expect("the fake's state is not poisoned");
        answer(&mut state, &signer, &issuer, &request)
    };
    let reason = if reply.status == 200 { "OK" } else { "Status" };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n",
        reply.status,
        reply.content_type,
        reply.body.len()
    );
    if let Some(location) = &reply.location {
        head.push_str(&format!("location: {location}\r\n"));
    }
    head.push_str("\r\n");
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(&reply.body).await;
    let _ = socket.shutdown().await;
}

fn answer(state: &mut FakeState, signer: &Signer, issuer: &str, request: &ApiRequest) -> Reply {
    let (path, query) = request
        .path
        .split_once('?')
        .unwrap_or((request.path.as_str(), ""));
    match (request.method.as_str(), path) {
        ("GET", "/api/accounts/authorize") => authorize(state, form(query.as_bytes())),
        ("POST", "/api/accounts/oauth/token") => token(state, signer, issuer, form(&request.body)),
        ("GET", "/.well-known/jwks.json") => Reply::json(200, signer.jwks()),
        ("GET", "/.well-known/openid-configuration") => Reply::json(
            200,
            json!({
                "issuer": issuer,
                "jwks_uri": format!("{issuer}/.well-known/jwks.json"),
                "revocation_endpoint": format!("{issuer}/oauth/revoke"),
            }),
        ),
        ("POST", "/oauth/revoke") => {
            state.revoked.push(form(&request.body));
            Reply {
                status: state.revoke_status,
                content_type: "text/plain".into(),
                location: None,
                body: Vec::new(),
            }
        }
        ("GET", "/v1/models") | ("POST", "/v1/responses") => {
            state.api_requests.push(request.clone());
            let expected = state.access_token.as_ref().map(|t| format!("Bearer {t}"));
            if expected.is_none() || request.headers.get("authorization") != expected.as_ref() {
                return Reply::json(
                    401,
                    json!({"detail": "the bearer token is not the current one"}),
                );
            }
            if path == "/v1/models" {
                Reply {
                    status: state.models.0,
                    content_type: "application/json".into(),
                    location: None,
                    body: state.models.1.clone().into_bytes(),
                }
            } else {
                Reply {
                    status: state.responses.0,
                    content_type: state.responses.1.clone(),
                    location: None,
                    body: state.responses.2.clone(),
                }
            }
        }
        _ => Reply::json(404, json!({"detail": "the fake has no such route"})),
    }
}

fn authorize(state: &mut FakeState, query: BTreeMap<String, String>) -> Reply {
    state.authorize_requests.push(query.clone());
    let get = |name: &str| query.get(name).cloned().unwrap_or_default();
    let redirect_uri = get("redirect_uri");
    let mut location = url::Url::parse(&redirect_uri).expect("redirect_uri is a URL");
    if state.deny {
        location
            .query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair("state", &get("state"));
    } else {
        state.counter += 1;
        let code = format!("code-{}", state.counter);
        let first = get("client_id") == super::FIRST_CLIENT_ID;
        let client_id = if first {
            state.issued_client_id.clone()
        } else {
            get("client_id")
        };
        state.codes.insert(
            code.clone(),
            PendingCode {
                challenge: get("code_challenge"),
                nonce: get("nonce"),
                redirect_uri: redirect_uri.clone(),
                client_id: client_id.clone(),
            },
        );
        let mut pairs = location.query_pairs_mut();
        pairs
            .append_pair("code", &code)
            .append_pair("scope", &state.granted_scope)
            .append_pair("state", &get("state"));
        if first && !state.omit_client_id {
            pairs.append_pair("client_id", &client_id);
        }
    }
    Reply {
        status: 302,
        content_type: "text/plain".into(),
        location: Some(location.to_string()),
        body: Vec::new(),
    }
}

fn token(
    state: &mut FakeState,
    signer: &Signer,
    issuer: &str,
    fields: BTreeMap<String, String>,
) -> Reply {
    let get = |name: &str| fields.get(name).cloned().unwrap_or_default();
    let mut id_token = None;
    match get("grant_type").as_str() {
        "authorization_code" => {
            state.code_exchanges.push(fields.clone());
            let Some(pending) = state.codes.remove(&get("code")) else {
                return Reply::oauth_error(400, "invalid_grant");
            };
            if oauth::code_challenge(&get("code_verifier")) != pending.challenge
                || get("redirect_uri") != pending.redirect_uri
                || get("client_id") != pending.client_id
                || get("resource") != super::RESOURCE
            {
                return Reply::oauth_error(400, "invalid_grant");
            }
            let nonce = state.nonce_override.clone().unwrap_or(pending.nonce);
            let claims = json!({
                "iss": issuer, "aud": pending.client_id, "sub": state.subject,
                "email": state.email, "nonce": nonce,
                "iat": super::now_secs(), "exp": super::now_secs() + 600,
            });
            id_token = Some(signer.sign(&claims, state.bad_signature));
        }
        "refresh_token" => {
            state.refresh_requests.push(fields.clone());
            if let Some((status, code)) = state.refresh_error.clone() {
                return Reply::oauth_error(status, &code);
            }
            if Some(get("refresh_token")) != state.refresh_token {
                return Reply::json(400, json!({"error": {"code": "refresh_token_reused"}}));
            }
        }
        _ => return Reply::oauth_error(400, "unsupported_grant_type"),
    }
    state.counter += 1;
    let access = format!("access-{}-SECRET", state.counter);
    let refresh = format!("refresh-{}-SECRET", state.counter);
    state.access_token = Some(access.clone());
    state.refresh_token = Some(refresh.clone());
    let mut reply = json!({
        "access_token": access, "refresh_token": refresh, "token_type": "Bearer",
        "expires_in": state.expires_in, "scope": state.granted_scope,
    });
    if let Some(id_token) = id_token {
        reply["id_token"] = json!(id_token);
    }
    if let Some(at) = state.earliest_refresh_at {
        reply["earliest_refresh_at"] = json!(at);
    }
    Reply::json(200, reply)
}
