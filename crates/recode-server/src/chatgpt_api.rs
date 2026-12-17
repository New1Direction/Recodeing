//! "Continue with ChatGPT" for the Models panel: start a sign-in, report how it is going, cancel
//! it, and list the plan's models. The sign-in rules themselves live in `recode_llm::chatgpt`.
//!
//! | Route | What it does |
//! | --- | --- |
//! | `POST /api/providers/chatgpt/start` | Opens the loopback listener and returns the address to open in the browser |
//! | `GET /api/providers/chatgpt/status` | `idle`, `waiting`, `connected` or `failed` |
//! | `POST /api/providers/chatgpt/cancel` | Stops a waiting sign-in |
//!
//! [`sign_in_from_terminal`] is the same sign-in for `recode setup`: it opens the same listener,
//! answers the browser with the same pages, and saves to the same file.
//!
//! The listener is a second socket on `127.0.0.1`, open only while a sign-in is waiting. It
//! answers `GET /auth/callback` and nothing else. A request whose `state` is not the one this
//! sign-in made is refused and changes nothing, so another page on the machine can neither
//! finish nor fail the sign-in. After one finished attempt, or ten minutes, it closes.
//!
//! # Limits
//!
//! - One sign-in at a time. Starting a second one cancels the first.
//! - The first sign-in needs port 1455 free; when it is not, `start` answers `409 port_busy`.
//! - The browser must be on this machine. There is no device-code flow. This holds for the
//!   terminal sign-in too.
//! - The model list is read once per sign-in and kept in memory. A failed read is not tried
//!   again for thirty seconds.
//! - The user's own settings file is read once, at the first use, for a
//!   `routing.connections.chatgpt.base_url`; a change needs a restart. A project's settings
//!   file is never asked.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::Coded;
use recode_ext::settings;
use recode_llm::HttpOptions;
use recode_llm::chatgpt::{
    Attempt, CALLBACK_PATH, CALLBACK_PORT, CONNECTION, CallbackParams, ChatGptAuth, ChatGptError,
    Endpoints, PlanModel, Revocation,
};
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// How long a sign-in may wait for the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
/// Longest wait for one browser request to arrive.
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest wait for OpenAI while finishing a sign-in.
const COMPLETE_TIMEOUT: Duration = Duration::from_secs(90);
/// Largest browser request that is read.
const MAX_REQUEST_BYTES: usize = 16 * 1024;
/// Longest that `GET /api/providers` waits for the model list.
const MODELS_WAIT: Duration = Duration::from_secs(3);
/// How long a failed model-list read is remembered before the next try.
const MODELS_RETRY_AFTER: Duration = Duration::from_secs(30);

enum Phase {
    Idle,
    Waiting,
    Failed(String),
}

struct SignIn {
    phase: Phase,
    /// Counts sign-ins, so a listener that was replaced cannot report into the new one.
    generation: u64,
    task: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct ModelsCache {
    /// Counts sign-ins and disconnects, so a slow read cannot fill in another account's list.
    epoch: u64,
    models: Option<Vec<PlanModel>>,
    failed: Option<(Instant, String)>,
    loading: bool,
}

/// The dashboard's side of the ChatGPT sign-in.
pub(crate) struct ChatGptManager {
    endpoints: Endpoints,
    callback_port: u16,
    sign_in_timeout: Duration,
    auth: OnceLock<ChatGptAuth>,
    sign_in: Mutex<SignIn>,
    models: Mutex<ModelsCache>,
    models_ready: tokio::sync::Notify,
}

impl Default for ChatGptManager {
    fn default() -> Self {
        Self::with(Endpoints::openai(), CALLBACK_PORT, SIGN_IN_TIMEOUT)
    }
}

/// Plain words for the person, for each way a sign-in or a model-list read can fail.
pub(crate) fn plain_message(error: &ChatGptError) -> String {
    match error {
        ChatGptError::Declined { code } if code == "access_denied" => {
            "The sign-in was declined in ChatGPT. Nothing was connected.".into()
        }
        ChatGptError::Declined { code } => {
            format!("ChatGPT did not finish the sign-in ({code}). Nothing was connected.")
        }
        ChatGptError::ScopeMissing => "ChatGPT signed you in but did not allow plan usage for this app. The plan may not be eligible, or plan usage was not approved.".into(),
        ChatGptError::AccountMismatch => "A different ChatGPT account signed in. Disconnect the current account first, then sign in again.".into(),
        ChatGptError::IdToken(_) => "OpenAI's sign-in reply failed a security check, so it was not used. Try again.".into(),
        ChatGptError::Network { .. } => "Could not reach OpenAI. Check the connection and try again.".into(),
        ChatGptError::SignInEnded { .. } => "The ChatGPT sign-in has ended. Sign in again.".into(),
        ChatGptError::NotSignedIn => "Not signed in to ChatGPT.".into(),
        ChatGptError::StateMismatch => "This sign-in link does not belong to the sign-in that Recodeing started.".into(),
        ChatGptError::Client { .. }
        | ChatGptError::Protocol(_)
        | ChatGptError::Http { .. }
        | ChatGptError::Store { .. }
        | ChatGptError::Settings(_)
        | ChatGptError::Random => {
            let text = error.to_string();
            let mut chars = text.chars();
            match chars.next() {
                Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
                None => "The sign-in failed.".into(),
            }
        }
    }
}

fn escape_html(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            other => other.to_string(),
        })
        .collect()
}

/// The small page the browser tab shows. It holds a heading and one sentence, and nothing from
/// the sign-in itself.
fn page(heading: &str, message: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Recodeing</title><style>body{{font:16px/1.5 system-ui,sans-serif;margin:0;min-height:100vh;\
display:grid;place-items:center;background:#111;color:#eee}}main{{max-width:28rem;padding:2rem}}\
h1{{font-size:1.25rem;margin:0 0 .5rem}}p{{margin:0;color:#bbb}}</style></head><body><main>\
<h1>{}</h1><p>{} You can close this tab.</p></main></body></html>",
        escape_html(heading),
        escape_html(message)
    )
}

async fn write_page(socket: &mut TcpStream, status: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\n\
cache-control: no-store\r\nreferrer-policy: no-referrer\r\nx-content-type-options: nosniff\r\n\
content-security-policy: default-src 'none'; style-src 'unsafe-inline'\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(body.as_bytes()).await;
    let _ = socket.shutdown().await;
}

/// The request line's target when the request is `GET <target> HTTP/1.x`, read with a size and
/// a time limit.
async fn read_get_target(socket: &mut TcpStream) -> Option<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 2048];
    let read = async {
        loop {
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                return Some(());
            }
            if buffer.len() > MAX_REQUEST_BYTES {
                return None;
            }
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return None,
                Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            }
        }
    };
    tokio::time::timeout(REQUEST_READ_TIMEOUT, read)
        .await
        .ok()??;
    let head = String::from_utf8_lossy(&buffer);
    let mut parts = head.lines().next()?.split(' ');
    match (parts.next()?, parts.next()?, parts.next()?) {
        ("GET", target, version) if version.starts_with("HTTP/1.") => Some(target.to_string()),
        _ => None,
    }
}

fn callback_params(query: &str) -> CallbackParams {
    let mut params = CallbackParams::default();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let value = Some(value.into_owned());
        match name.as_ref() {
            "state" => params.state = value,
            "code" => params.code = value,
            "error" => params.error = value,
            "client_id" => params.client_id = value,
            _ => {}
        }
    }
    params
}

/// What one browser request meant for the sign-in.
enum Outcome {
    /// Not the callback, or not this sign-in's. It was answered and the wait goes on.
    Ignored,
    /// The sign-in is over: connected, or failed with these words.
    Finished(Result<(), String>),
}

async fn handle_callback(socket: &mut TcpStream, attempt: &Attempt, auth: &ChatGptAuth) -> Outcome {
    let target = read_get_target(socket).await;
    let query = target.as_deref().and_then(|target| {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        (path == CALLBACK_PATH).then_some(query)
    });
    let Some(query) = query else {
        write_page(
            socket,
            "404 Not Found",
            &page(
                "Nothing here",
                "This address only finishes a ChatGPT sign-in.",
            ),
        )
        .await;
        return Outcome::Ignored;
    };
    let params = callback_params(query);
    let result = tokio::time::timeout(COMPLETE_TIMEOUT, auth.complete_sign_in(attempt, &params))
        .await
        .unwrap_or_else(|_| {
            Err(ChatGptError::Network {
                action: "finish the sign-in".into(),
                message: "no answer in time".into(),
            })
        });
    match result {
        Ok(_) => {
            write_page(
                socket,
                "200 OK",
                &page(
                    "Signed in",
                    "Recodeing is now connected to your ChatGPT plan.",
                ),
            )
            .await;
            Outcome::Finished(Ok(()))
        }
        Err(ChatGptError::StateMismatch) => {
            write_page(
                socket,
                "400 Bad Request",
                &page(
                    "Sign-in not finished",
                    &plain_message(&ChatGptError::StateMismatch),
                ),
            )
            .await;
            Outcome::Ignored
        }
        Err(error) => {
            let message = plain_message(&error);
            write_page(socket, "200 OK", &page("Sign-in not finished", &message)).await;
            Outcome::Finished(Err(message))
        }
    }
}

/// What a sign-in from a terminal ended with: the account's email when OpenAI named one, and
/// the plan's models in the server's order (empty when the list could not be read).
#[derive(Debug)]
pub struct TerminalSignIn {
    pub account: Option<String>,
    pub models: Vec<String>,
}

/// "Continue with ChatGPT" from a terminal (`recode setup`), through the same loopback callback
/// as the dashboard. `show` gets the address to open in the browser. Waits up to ten minutes.
/// The sign-in is saved to `store`, the file the ChatGPT connection reads.
pub async fn sign_in_from_terminal(
    store: std::path::PathBuf,
    api_base_url: Option<&str>,
    show: impl FnOnce(&str),
) -> Result<TerminalSignIn, String> {
    let endpoints = match api_base_url {
        Some(url) => Endpoints::openai()
            .with_api_base_url(url)
            .map_err(|error| plain_message(&error))?,
        None => Endpoints::openai(),
    };
    terminal_sign_in(endpoints, CALLBACK_PORT, SIGN_IN_TIMEOUT, store, show).await
}

async fn terminal_sign_in(
    endpoints: Endpoints,
    port: u16,
    timeout: Duration,
    store: std::path::PathBuf,
    show: impl FnOnce(&str),
) -> Result<TerminalSignIn, String> {
    let auth = ChatGptAuth::new(endpoints, store, &HttpOptions::default())
        .map_err(|error| plain_message(&error))?;
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(format!(
                "Port {port} on this computer is in use, and the ChatGPT sign-in needs it. Close the program that is using it, then try again."
            ));
        }
        Err(_) => {
            return Err(
                "Could not open the local address that the ChatGPT sign-in comes back to.".into(),
            );
        }
    };
    let address = listener.local_addr().map_err(|_| {
        "Could not read the local address that the ChatGPT sign-in comes back to.".to_string()
    })?;
    // 127.0.0.1, never `localhost`: OpenAI accepts only the literal address.
    let redirect_uri = format!("http://127.0.0.1:{}{CALLBACK_PATH}", address.port());
    let (attempt, authorize_url) = auth
        .begin_sign_in(&redirect_uri)
        .await
        .map_err(|error| plain_message(&error))?;
    show(&authorize_url);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => {
                return Err("The sign-in timed out after ten minutes. Run `recode setup` to try again.".into());
            }
            accepted = listener.accept() => {
                let Ok((mut socket, peer)) = accepted else { continue };
                if !peer.ip().is_loopback() {
                    continue;
                }
                if let Outcome::Finished(result) = handle_callback(&mut socket, &attempt, &auth).await {
                    result?;
                    break;
                }
            }
        }
    }
    drop(listener);
    let account = auth.account().ok().flatten();
    let models = tokio::time::timeout(COMPLETE_TIMEOUT, auth.models())
        .await
        .ok()
        .and_then(Result::ok)
        .map(|models| models.into_iter().map(|model| model.slug).collect())
        .unwrap_or_default();
    Ok(TerminalSignIn { account, models })
}

impl ChatGptManager {
    /// A manager for other addresses, another callback port (0 picks a free one) and another
    /// wait. Production uses [`Default`]; this is the seam for tests.
    pub(crate) fn with(
        endpoints: Endpoints,
        callback_port: u16,
        sign_in_timeout: Duration,
    ) -> Self {
        Self {
            endpoints,
            callback_port,
            sign_in_timeout,
            auth: OnceLock::new(),
            sign_in: Mutex::new(SignIn {
                phase: Phase::Idle,
                generation: 0,
                task: None,
            }),
            models: Mutex::new(ModelsCache::default()),
            models_ready: tokio::sync::Notify::new(),
        }
    }

    /// The stored sign-in for this dashboard. Built once; the file lives in the user's data
    /// directory, never in the project.
    pub(crate) fn auth(&self, state: &Shared) -> Result<ChatGptAuth, ChatGptError> {
        if let Some(auth) = self.auth.get() {
            return Ok(auth.clone());
        }
        let dirs = state.resolve_dirs().ok_or_else(|| ChatGptError::Store {
            action: "find".into(),
            message: "the user directories are unavailable".into(),
        })?;
        // Only settings the project had no say in may move the API address.
        let user_base_url = settings::load(&dirs, Some(&state.current_project()), None)
            .ok()
            .and_then(|loaded| loaded.without_project_authority().ok())
            .and_then(|(trusted, _)| {
                trusted
                    .routing
                    .connections
                    .get(CONNECTION)
                    .and_then(|connection| connection.base_url.clone())
            })
            .filter(|url| !url.trim().is_empty());
        let endpoints = match user_base_url {
            Some(url) => self.endpoints.clone().with_api_base_url(&url)?,
            None => self.endpoints.clone(),
        };
        let auth = ChatGptAuth::new(endpoints, dirs.chatgpt_auth_file(), &HttpOptions::default())?;
        Ok(self.auth.get_or_init(|| auth).clone())
    }

    fn sign_in(&self) -> std::sync::MutexGuard<'_, SignIn> {
        self.sign_in
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn models_cache(&self) -> std::sync::MutexGuard<'_, ModelsCache> {
        self.models
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Forget the model list. Called whenever the signed-in account may have changed.
    pub(crate) fn forget_models(&self) {
        let mut cache = self.models_cache();
        cache.epoch += 1;
        cache.models = None;
        cache.failed = None;
        cache.loading = false;
    }

    /// Stop a waiting sign-in and wait until its listener has let go of the port.
    async fn stop_waiting(&self) {
        let task = {
            let mut sign_in = self.sign_in();
            sign_in.generation += 1;
            sign_in.phase = Phase::Idle;
            sign_in.task.take()
        };
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    fn finish(&self, generation: u64, result: Result<(), String>) {
        let mut sign_in = self.sign_in();
        if sign_in.generation != generation {
            return;
        }
        sign_in.task = None;
        sign_in.phase = match result {
            Ok(()) => Phase::Idle,
            Err(message) => Phase::Failed(message),
        };
        drop(sign_in);
        self.forget_models();
    }

    async fn listen(
        self: Arc<Self>,
        generation: u64,
        listener: TcpListener,
        attempt: Attempt,
        auth: ChatGptAuth,
    ) {
        let deadline = tokio::time::sleep(self.sign_in_timeout);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                () = &mut deadline => {
                    self.finish(
                        generation,
                        Err("The sign-in timed out after ten minutes. Start it again.".into()),
                    );
                    return;
                }
                accepted = listener.accept() => {
                    let Ok((mut socket, peer)) = accepted else { continue };
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    if let Outcome::Finished(result) =
                        handle_callback(&mut socket, &attempt, &auth).await
                    {
                        self.finish(generation, result);
                        return;
                    }
                }
            }
        }
    }

    /// `{"state", "message", "account"}` as the status route returns it.
    pub(crate) fn status(&self, state: &Shared) -> Value {
        let stored = self.auth(state).and_then(|auth| auth.account());
        let account = stored.clone().ok().flatten();
        let sign_in = self.sign_in();
        match (&sign_in.phase, stored) {
            (Phase::Waiting, _) => json!({"state": "waiting", "message": null, "account": null}),
            (Phase::Failed(message), _) => {
                json!({"state": "failed", "message": message, "account": account})
            }
            (Phase::Idle, Ok(_)) => {
                json!({"state": "connected", "message": null, "account": account})
            }
            (Phase::Idle, Err(ChatGptError::NotSignedIn | ChatGptError::ScopeMissing)) => {
                json!({"state": "idle", "message": null, "account": null})
            }
            (Phase::Idle, Err(error)) => {
                json!({"state": "failed", "message": plain_message(&error), "account": null})
            }
        }
    }

    /// Remove the stored tokens. Returns a sentence for the person when OpenAI did not confirm
    /// that the sign-in is revoked.
    pub(crate) async fn disconnect(&self, state: &Shared) -> Result<Option<String>, ChatGptError> {
        self.stop_waiting().await;
        let outcome = self.auth(state)?.disconnect().await;
        self.forget_models();
        Ok(match outcome? {
            Revocation::NothingStored | Revocation::Confirmed => None,
            Revocation::Unconfirmed(_) => Some(
                "The sign-in was removed from this computer, but OpenAI did not confirm that it is revoked. To be sure, disconnect Recodeing in ChatGPT settings.".into(),
            ),
        })
    }

    /// The plan's models, from memory when they were read before. Waits at most three seconds;
    /// a slower read carries on by itself and is there on the next call.
    pub(crate) async fn plan_models(
        self: &Arc<Self>,
        auth: ChatGptAuth,
    ) -> Result<Vec<PlanModel>, String> {
        let ready = self.models_ready.notified();
        tokio::pin!(ready);
        ready.as_mut().enable();
        let epoch = {
            let mut cache = self.models_cache();
            if let Some(models) = &cache.models {
                return Ok(models.clone());
            }
            if let Some((at, message)) = &cache.failed
                && at.elapsed() < MODELS_RETRY_AFTER
            {
                return Err(message.clone());
            }
            let start = !cache.loading;
            cache.loading = true;
            start.then_some(cache.epoch)
        };
        if let Some(epoch) = epoch {
            let manager = self.clone();
            tokio::spawn(async move {
                let result = auth.models().await;
                let mut cache = manager.models_cache();
                if cache.epoch == epoch {
                    cache.loading = false;
                    match result {
                        Ok(models) => cache.models = Some(models),
                        Err(error) => {
                            cache.failed = Some((Instant::now(), plain_message(&error)));
                        }
                    }
                }
                drop(cache);
                manager.models_ready.notify_waiters();
            });
        }
        let _ = tokio::time::timeout(MODELS_WAIT, ready).await;
        let cache = self.models_cache();
        match (&cache.models, &cache.failed) {
            (Some(models), _) => Ok(models.clone()),
            (None, Some((_, message))) => Err(message.clone()),
            (None, None) => Err(
                "The plan's model list is still loading. It will appear when this panel is opened again.".into(),
            ),
        }
    }
}

fn error_response(state: &Shared, status: StatusCode, error: &ChatGptError) -> Response {
    json_response(
        state,
        status,
        json!({ "error": error.code(), "message": plain_message(error) }),
    )
}

/// `POST /api/providers/chatgpt/start`: open the loopback listener, then return the address to
/// open in the browser.
pub(crate) async fn start(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let manager = state.chatgpt.clone();
    let auth = match manager.auth(&state) {
        Ok(auth) => auth,
        Err(error) => return error_response(&state, StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    manager.stop_waiting().await;
    let bound = TcpListener::bind((Ipv4Addr::LOCALHOST, manager.callback_port)).await;
    let listener = match bound {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            return json_response(
                &state,
                StatusCode::CONFLICT,
                json!({
                    "error": "port_busy",
                    "message": format!(
                        "Port {} on this computer is in use, and the ChatGPT sign-in needs it. Close the program that is using it, then try again.",
                        manager.callback_port
                    ),
                }),
            );
        }
        Err(_) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "listener_failed",
                    "message": "Could not open the local address that the ChatGPT sign-in comes back to.",
                }),
            );
        }
    };
    let Ok(address) = listener.local_addr() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "listener_failed",
                "message": "Could not read the local address that the ChatGPT sign-in comes back to.",
            }),
        );
    };
    // 127.0.0.1, never `localhost`: OpenAI accepts only the literal address.
    let redirect_uri = format!("http://127.0.0.1:{}{CALLBACK_PATH}", address.port());
    let (attempt, authorize_url) = match auth.begin_sign_in(&redirect_uri).await {
        Ok(started) => started,
        Err(error) => return error_response(&state, StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    {
        let mut sign_in = manager.sign_in();
        sign_in.generation += 1;
        sign_in.phase = Phase::Waiting;
        let generation = sign_in.generation;
        sign_in.task = Some(tokio::spawn(
            manager.clone().listen(generation, listener, attempt, auth),
        ));
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({ "authorize_url": authorize_url }),
    )
}

/// `GET /api/providers/chatgpt/status`.
pub(crate) async fn status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let body = state.chatgpt.status(&state);
    json_response(&state, StatusCode::OK, body)
}

/// `POST /api/providers/chatgpt/cancel`: stop a waiting sign-in and clear a reported failure.
pub(crate) async fn cancel(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    state.chatgpt.stop_waiting().await;
    let body = state.chatgpt.status(&state);
    json_response(&state, StatusCode::OK, body)
}

#[cfg(test)]
#[path = "chatgpt_api_tests.rs"]
mod tests;
