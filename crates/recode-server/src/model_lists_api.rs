//! Keeping the models of every connected account current: when they are asked for, and what the page
//! is told about it. What is asked and how is in `recode_llm::live_models`.
//!
//! | When | What is asked |
//! | --- | --- |
//! | the dashboard has started | every connected account |
//! | `GET /api/providers`, when the last round is ten minutes old | the same; the answer does not wait for it |
//! | a key was saved or a plan was connected | that account |
//! | `POST /api/models/refresh` | every connected account; the answer waits for it |
//!
//! # Limits
//!
//! - Only a live dashboard asks, never one with `--demo` or `--mock`. `RECODE_NO_MODEL_CHECK=1` turns
//!   off all but the last row.
//! - An account is asked by one question at a time. Who asks for a refresh meanwhile waits for that one.
//!   An account that was changed meanwhile is asked again, and the answer about the one before is not told.
//! - `POST /api/models/refresh` answers after [`LONGEST_WAIT`] with what is known, also when a plan's
//!   program has not answered by then. That one is still `asking`.

use crate::providers_api::providers_response;
use crate::{Shared, api_authenticated, project_settings, status_response};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::{Coded, LlmError};
use recode_llm::chatgpt::ChatGptAuth;
use recode_llm::connect::{Choice, Lookups};
use recode_llm::live_models::{
    ASK_TIMEOUT, AskError, Question, background_is_off, is_due, questions, save_chatgpt_plan,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// The longest `POST /api/models/refresh` waits.
const LONGEST_WAIT: Duration = Duration::from_secs(35);

/// What the page is told about one account's list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct ListStatus {
    /// When it was last asked, in seconds since 1970. `None` when it was not since the start.
    pub(crate) asked_at: Option<u64>,
    /// When it last answered.
    pub(crate) answered_at: Option<u64>,
    pub(crate) asking: bool,
    /// Why the last ask failed.
    pub(crate) problem: Option<Problem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Problem {
    code: &'static str,
    message: String,
}

/// The asks of one dashboard.
pub(crate) struct ModelLists {
    /// Whether anything is asked at all.
    live: bool,
    asks: Mutex<Asks>,
    /// Counts the asks that ended.
    ended: watch::Sender<u64>,
}

#[derive(Default)]
struct Asks {
    last_round: Option<SystemTime>,
    /// Rounds that still look up who is connected.
    starting: usize,
    of: BTreeMap<&'static str, ListStatus>,
    /// Accounts that were changed while they were asked. The answer will be about the one before.
    changed: BTreeSet<&'static str>,
}

impl ListStatus {
    /// Keeps the result of an ask that ended now.
    fn tell(&mut self, result: Result<(), Problem>) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.ok().map(|since| since.as_secs());
        self.asked_at = now;
        if result.is_ok() {
            self.answered_at = now;
        }
        self.problem = result.err();
    }
}

/// What is known about every account's ask at one moment. Take it before the models it is shown with: an
/// ask that ends in between is then told as running, and the page reads again. The other way round the
/// page would be told that nothing is running, and keep the old models.
pub(crate) struct AsksNow {
    starting: bool,
    of: BTreeMap<&'static str, ListStatus>,
}

impl AsksNow {
    fn status(&self, id: &str) -> ListStatus {
        let mut known = self.of.get(id).cloned().unwrap_or_default();
        known.asking |= self.starting;
        known
    }

    /// Adds what is known about the asks of `id` to `list`, which says when the saved list is from.
    pub(crate) fn add_to(&self, id: &str, list: &mut ListStatus) {
        let saved = list.answered_at;
        *list = self.status(id);
        list.answered_at = list.answered_at.or(saved);
    }
}

/// How one account is asked.
enum Asked {
    /// With the dashboard's own sign-in, which refreshes the token and keeps the list in memory.
    ChatGpt(ChatGptAuth),
    Other(Box<Question>),
}

/// Which accounts a round asks.
#[derive(Clone, Copy)]
enum Who {
    Everyone,
    Only(Choice),
}

impl ModelLists {
    /// For a dashboard in `mode`. Only a live one has accounts to ask.
    pub(crate) fn for_mode(mode: &str) -> Self {
        Self {
            live: mode == "live",
            asks: Mutex::default(),
            ended: watch::Sender::new(0),
        }
    }

    fn asks(&self) -> MutexGuard<'_, Asks> {
        self.asks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn now(&self) -> AsksNow {
        let asks = self.asks();
        AsksNow {
            starting: asks.starting > 0,
            of: asks.of.clone(),
        }
    }

    /// Takes the ask of `connection`, unless one is running. When that one began before the account was
    /// `changed`, the account is asked again after it.
    fn begin(&self, connection: Choice, changed: bool) -> bool {
        let mut asks = self.asks();
        let status = asks.of.entry(connection.as_str()).or_default();
        let free = !std::mem::replace(&mut status.asking, true);
        if !free && changed {
            asks.changed.insert(connection.as_str());
        }
        free
    }

    /// Ends the ask of `connection`. `true` when the account was changed meanwhile: the result is not
    /// told then, and the caller has to `look` again, which is counted already.
    #[must_use]
    fn end(&self, connection: Choice, result: Result<(), Problem>) -> bool {
        let mut asks = self.asks();
        let again = asks.changed.remove(connection.as_str());
        asks.starting += usize::from(again);
        let status = asks.of.entry(connection.as_str()).or_default();
        status.asking = false;
        if !again {
            status.tell(result);
        }
        drop(asks);
        self.ended.send_modify(|count| *count += 1);
        again
    }

    /// The account `connection` was just connected, by a question of its own that was answered.
    pub(crate) fn was_answered(&self, connection: Choice) {
        let mut asks = self.asks();
        let status = asks.of.entry(connection.as_str()).or_default();
        status.tell(Ok(()));
    }

    /// The account `connection` was disconnected. What an ask that is still running brings is not told.
    pub(crate) fn forget(&self, connection: Choice) {
        let mut asks = self.asks();
        if let Some(known) = asks.of.remove(connection.as_str())
            && known.asking
        {
            asks.changed.insert(connection.as_str());
            let running = ListStatus {
                asking: true,
                ..ListStatus::default()
            };
            asks.of.insert(connection.as_str(), running);
        }
    }

    /// Waits until no ask is running.
    async fn all_ended(&self) {
        let mut ended = self.ended.subscribe();
        loop {
            {
                let asks = self.asks();
                if asks.starting == 0 && !asks.of.values().any(|status| status.asking) {
                    return;
                }
            }
            if ended.changed().await.is_err() {
                return;
            }
        }
    }
}

/// Asks every connected account in the background when the last round is old enough. Returns at once.
pub(crate) fn ask_when_due(state: &Arc<Shared>) {
    let last = state.model_lists.asks().last_round;
    if !background_is_off() && is_due(last, SystemTime::now()) {
        start(state, Who::Everyone);
    }
}

/// Asks the account that was just connected, in the background.
pub(crate) fn ask_about(state: &Arc<Shared>, connection: Choice) {
    if !background_is_off() {
        start(state, Who::Only(connection));
    }
}

/// Asks in the background, one question for each account that has none running.
fn start(state: &Arc<Shared>, who: Who) {
    let lists = &state.model_lists;
    if !lists.live {
        return;
    }
    {
        let mut asks = lists.asks();
        asks.starting += 1;
        if matches!(who, Who::Everyone) {
            asks.last_round = Some(SystemTime::now());
        }
    }
    look(state, who);
}

/// Looks up who is connected and asks them. The caller has counted it as `starting`.
fn look(state: &Arc<Shared>, who: Who) {
    let state = Arc::clone(state);
    tokio::spawn(async move {
        let looking = Arc::clone(&state);
        let found = tokio::task::spawn_blocking(move || accounts(&looking, who)).await;
        let lists = &state.model_lists;
        for (connection, question) in found.unwrap_or_default() {
            if lists.begin(connection, matches!(who, Who::Only(_))) {
                tokio::spawn(ask(Arc::clone(&state), connection, question));
            }
        }
        lists.asks().starting -= 1;
        lists.ended.send_modify(|count| *count += 1);
    });
}

async fn ask(state: Arc<Shared>, connection: Choice, how: Result<Asked, AskError>) {
    let result = match how {
        Ok(Asked::Other(question)) => question.ask_and_save().await.map(|_| ()),
        Ok(Asked::ChatGpt(auth)) => ask_chatgpt(&state, &auth).await,
        Err(error) => Err(error),
    };
    let result = result.map_err(|error| Problem {
        code: error.code(),
        message: match &error {
            AskError::ChatGpt(error) => recode_llm::chatgpt::callback::plain_message(error),
            error => error.to_string(),
        },
    });
    if state.model_lists.end(connection, result) {
        look(&state, Who::Only(connection));
    }
}

async fn ask_chatgpt(state: &Shared, auth: &ChatGptAuth) -> Result<(), AskError> {
    let account = state.chatgpt.account_now();
    let answer = tokio::time::timeout(ASK_TIMEOUT, auth.models()).await;
    let models = answer.map_err(|_| LlmError::Timeout {
        connection: Choice::Chatgpt.as_str().to_owned(),
        idle_ms: u64::try_from(ASK_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
    })??;
    if state.chatgpt.keep_models(account, &models)
        && let Some(dirs) = state.resolve_dirs()
    {
        let named = models
            .iter()
            .map(|m| (m.slug.as_str(), m.display_name.as_str()));
        save_chatgpt_plan(&dirs, &auth.endpoints().api_base_url, named)?;
    }
    Ok(())
}

/// The connected accounts, each with how it is asked. Reads the saved keys and the settings.
fn accounts(state: &Shared, who: Who) -> Vec<(Choice, Result<Asked, AskError>)> {
    let Some(dirs) = state.resolve_dirs() else {
        return Vec::new();
    };
    let project = state.current_project();
    // The person's settings, and a project's only when they trust it: it could send a key elsewhere.
    let settings = project_settings::applied(Some(&dirs), &project)
        .map(|applied| applied.settings)
        .unwrap_or_default();
    let credential = |name: &str| recode_ext::secrets::resolve(Some(&dirs), name);
    let expand_headers = |headers: &BTreeMap<String, String>| {
        recode_ext::settings::expand_env_map(headers, &|name| std::env::var(name).ok())
            .map_err(|error| error.to_string())
    };
    let lookups = Lookups {
        credential: &credential,
        expand_headers: &expand_headers,
        dirs: Some(&dirs),
        cwd: Some(project),
        codex: state.codex,
        dashboard: true,
    };
    let asked = |connection: &Choice| match who {
        Who::Everyone => true,
        Who::Only(one) => one == *connection,
    };
    let program = |connection| match connection {
        Choice::ClaudeAgent => state.claude_agent.program(),
        Choice::GeminiAgent => state.gemini_agent.program(),
        _ => None,
    };
    questions(&settings, &lookups, &dirs)
        .into_iter()
        .filter(|(connection, _)| asked(connection))
        .map(|(connection, question)| {
            let how = match (connection, program(connection)) {
                (Choice::Chatgpt, _) => state.chatgpt.auth(state).map(Asked::ChatGpt),
                (_, Some(program)) => {
                    return (
                        connection,
                        question.map(|q| Asked::Other(Box::new(q.to_program(program)))),
                    );
                }
                (_, None) => return (connection, question.map(|q| Asked::Other(Box::new(q)))),
            };
            (connection, how.map_err(AskError::from))
        })
        .collect()
}

/// `POST /api/models/refresh`: asks every connected account now and answers like `GET /api/providers`
/// when all have answered.
pub(crate) async fn post_refresh(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    start(&state, Who::Everyone);
    // What has not ended by then is told as still running.
    let _ = tokio::time::timeout(LONGEST_WAIT, state.model_lists.all_ended()).await;
    providers_response(&state, &headers, None).await
}

#[cfg(test)]
#[path = "model_lists_tests.rs"]
mod tests;
