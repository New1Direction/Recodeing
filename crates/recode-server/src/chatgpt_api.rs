//! "Continue with ChatGPT" for the Models panel: start a sign-in, report how it is going, cancel
//! it, and list the plan's models. The sign-in rules themselves live in `recode_llm::chatgpt`.
//!
//! | Route | What it does |
//! | --- | --- |
//! | `POST /api/providers/chatgpt/start` | Opens the loopback listener and returns the address to open in the browser |
//! | `GET /api/providers/chatgpt/status` | `idle`, `waiting`, `connected` or `failed` |
//! | `POST /api/providers/chatgpt/cancel` | Stops a waiting sign-in |
//!
//! The browser comes back to a second socket on `127.0.0.1`: see `recode_llm::chatgpt::callback`,
//! which `recode setup` uses too.
//!
//! # Limits
//!
//! - One sign-in at a time. Starting a second one cancels the first.
//! - The first sign-in needs port 1455 free; when it is not, `start` answers `409 port_busy`.
//! - The browser must be on this machine. There is no device-code flow.
//! - The model list is read once per sign-in and kept in memory. A failed read is not tried
//!   again for thirty seconds.
//! - The user's own settings file is read once, at the first use, for a
//!   `routing.connections.chatgpt.base_url`; a change needs a restart. A project's settings
//!   file is never asked.

use crate::{Shared, api_authenticated, json_response, model_lists_api, status_response};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_core::Coded;
use recode_ext::settings;
use recode_llm::HttpOptions;
use recode_llm::chatgpt::callback::{SIGN_IN_TIMEOUT, plain_message, wait_for_browser};
use recode_llm::chatgpt::{
    Attempt, CALLBACK_PATH, CALLBACK_PORT, CONNECTION, ChatGptAuth, ChatGptError, Endpoints,
    PlanModel, Revocation,
};
use recode_llm::connect::Choice;
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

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

    /// Counts the changes of the signed-in account, for a list that is asked for meanwhile.
    pub(crate) fn account_now(&self) -> u64 {
        self.models_cache().epoch
    }

    /// Keeps the list that was asked for while `account` was signed in. `false` when that changed since.
    pub(crate) fn keep_models(&self, account: u64, models: &[PlanModel]) -> bool {
        let mut cache = self.models_cache();
        let same = cache.epoch == account;
        if same {
            cache.models = Some(models.to_vec());
            cache.failed = None;
        }
        same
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

    /// Ends the sign-in `generation`. `ask` starts the question for the new account's models: before the
    /// page is told that the sign-in is over, so its next look finds that question running.
    fn finish(&self, generation: u64, result: Result<(), String>, ask: impl FnOnce()) {
        let mut sign_in = self.sign_in();
        if sign_in.generation != generation {
            return;
        }
        self.forget_models();
        if result.is_ok() {
            ask();
        }
        sign_in.task = None;
        sign_in.phase = match result {
            Ok(()) => Phase::Idle,
            Err(message) => Phase::Failed(message),
        };
    }

    async fn listen(
        self: Arc<Self>,
        generation: u64,
        listener: TcpListener,
        attempt: Attempt,
        auth: ChatGptAuth,
        dashboard: Weak<Shared>,
    ) {
        let result = wait_for_browser(listener, &attempt, &auth, self.sign_in_timeout)
            .await
            .unwrap_or_else(|| {
                Err("The sign-in timed out after ten minutes. Start it again.".into())
            });
        self.finish(generation, result, || {
            if let Some(state) = dashboard.upgrade() {
                model_lists_api::ask_about(&state, Choice::Chatgpt);
            }
        });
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
        sign_in.task = Some(tokio::spawn(manager.clone().listen(
            generation,
            listener,
            attempt,
            auth,
            Arc::downgrade(&state),
        )));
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
