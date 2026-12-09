//! The model call behind the dashboard's Oracle and Librarian.
//!
//! It is built by the same provider setup as every other request ([`recode_llm::connect`]),
//! with the session's own provider and model, and it is journaled in an overdub take of the
//! open conversation. That way it counts toward the conversation's spend and its spend ceiling:
//! the session reads its overdubs' spend again at the start of every turn.
//!
//! # Limits
//!
//! - Nothing is asked without an open conversation, since its cost would have nowhere to be
//!   counted. The answer is then the local scan alone, and it says why.
//! - The ceiling is checked before sending, against what the conversation has spent so far.
//!   Requests in flight at that moment, in the session or here, are not included, so each of them
//!   can take the total past the ceiling. An answer is capped at 600 output tokens.
//! - The session counts these requests at the start of its next turn, not between the requests
//!   of a turn already running.
//! - With a ceiling set, a model with no price is not asked: its cost could not be counted.
//! - A model that has not finished answering after `limits.dashboard_ask_timeout_ms` (15 s by
//!   default) is abandoned, not asked again. Its request may have been billed, so its cost is
//!   unknown, and under a ceiling that stops the conversation's next request.
//! - The overdub take holds the call, its usage and its cost, not the prompt or the answer.
//! - The session's meter shows these tokens from its next request on. A dashboard session's
//!   meter shows no dollar figure, as before.

use crate::{Shared, project_settings};
use recode_core::config::Settings;
use recode_core::{
    CancellationToken, Channel, Coded, LlmError, Message, ModelRef, ModelRequest, Provider, RunId,
    TakeId,
};
use recode_llm::connect::{Choice, ConnectError, Lookups, connect};
use recode_store::{
    ModelCallDone, ModelCallFailure, ModelCallId, ModelCallStart, NewTake, RunOutcome, Store,
    StoreError, TakeKind,
};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;

/// One request: what to ask, and the model a caller named instead of the session's.
pub(crate) struct Ask {
    /// The overdub take's title: `Oracle` or `Librarian`.
    pub(crate) title: &'static str,
    pub(crate) system: &'static str,
    pub(crate) user: String,
    pub(crate) model: Option<String>,
}

/// The model's answer and the model that gave it.
pub(crate) struct Answer {
    pub(crate) model: String,
    pub(crate) text: String,
}

/// Why no model answered.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AskError {
    #[error("this session has no provider and model to ask")]
    NoModel,
    #[error("no conversation is open, so the request's cost would have nowhere to be counted")]
    NoConversation,
    #[error("cannot load settings")]
    Settings,
    #[error("{0}")]
    Connect(#[from] ConnectError),
    #[error("the conversation has reached its spend ceiling of {}", usd(*limit))]
    SpendLimit { limit: u64 },
    #[error("the conversation's spend cannot be checked against its ceiling: {0}")]
    SpendUnknown(&'static str),
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("{0}")]
    Model(#[from] LlmError),
    #[error("the model's answer had no text")]
    Empty,
    #[error("the request stopped before it finished")]
    Stopped,
    #[error(
        "the model did not answer within {} s (limits.dashboard_ask_timeout_ms), so its answer was abandoned; what it cost is unknown",
        *ms as f64 / 1000.0
    )]
    TimedOut { ms: u64 },
    #[error("the request could not be written down: {0}")]
    Encode(String),
}

impl Coded for AskError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoModel => "no_model",
            Self::NoConversation => "no_conversation",
            Self::Settings => "invalid_settings",
            Self::Connect(error) => error.code(),
            Self::SpendLimit { .. } => "spend_limit",
            Self::SpendUnknown(_) => "spend_unknown",
            Self::Store(error) => error.code(),
            Self::Model(error) => error.code(),
            Self::Empty => "empty_reply",
            Self::Stopped => "stopped",
            Self::TimedOut { .. } => "timeout",
            Self::Encode(_) => "internal",
        }
    }
}

/// The most output tokens an answer may use: what the Oracle and the Librarian always asked for.
const ANSWER_TOKENS: u32 = 600;

/// Micro-dollars as dollars, to the cent, or to the micro-dollar below a cent.
fn usd(micro_usd: u64) -> String {
    let dollars = micro_usd as f64 / 1e6;
    if micro_usd < 10_000 {
        format!("${dollars:.6}")
    } else {
        format!("${dollars:.2}")
    }
}

/// Where the request goes and where it is counted.
struct Target {
    choice: Choice,
    model: String,
    take: TakeId,
    db: PathBuf,
}

/// Ask the session's model, journaled under the open conversation.
///
/// Everything from the first journal write to the last runs in a task of its own, so a page that
/// stops waiting cannot leave a request journaled as sent and never finished.
pub(crate) async fn ask(state: &Arc<Shared>, ask: Ask) -> Result<Answer, AskError> {
    let state = Arc::clone(state);
    tokio::spawn(async move { ask_and_count(&state, ask).await })
        .await
        .map_err(|_| AskError::Stopped)?
}

async fn ask_and_count(state: &Arc<Shared>, ask: Ask) -> Result<Answer, AskError> {
    let target = target(state, ask.model.as_deref()).await?;
    let settings = load_settings(state)?;
    let provider = build_provider(state, target.choice, &settings)?;
    let limit = settings.limits.max_cost_micro_usd;
    if limit.is_some() && provider.caps(&target.model).price.is_none() {
        return Err(AskError::SpendUnknown(
            "the model has no price, so what it costs could not be counted",
        ));
    }
    let request = ModelRequest {
        max_output_tokens: ANSWER_TOKENS,
        ..ModelRequest::simple(
            target.model.clone(),
            Channel::Main,
            ask.system,
            vec![Message::user(ask.user)],
        )
    };
    let model_ref = ModelRef::new(provider.connection(), &target.model);
    let start = ModelCallStart {
        channel: request.channel,
        model: model_ref.clone(),
        request_hash: request_hash(&request)?,
    };
    let (store, (run, call)) = on_store(target.db.clone(), move |store| {
        open_call(store, &target.take, limit, ask.title, model_ref, &start)
    })
    .await?;
    let model = target.model.clone();
    let wait_ms = settings.limits.dashboard_ask_timeout_ms;
    let wait = std::time::Duration::from_millis(wait_ms);
    let connection = provider.connection().to_string();
    let (outcome, timed_out) =
        match tokio::time::timeout(wait, send(provider.as_ref(), request)).await {
            Ok(outcome) => (outcome, false),
            // Abandoned, never sent again: the provider may have done the work.
            Err(_) => (
                Err(LlmError::Timeout {
                    connection,
                    idle_ms: wait_ms,
                }),
                true,
            ),
        };
    let outcome = on_open_store(store, move |store| {
        close_call(store, &run, call, &outcome).map(|()| outcome)
    })
    .await?;
    let (completion, _) = outcome.map_err(|error| match error {
        _ if timed_out => AskError::TimedOut { ms: wait_ms },
        other => AskError::Model(other),
    })?;
    let text = completion.message.text();
    if text.trim().is_empty() {
        return Err(AskError::Empty);
    }
    Ok(Answer { model, text })
}

async fn target(state: &Arc<Shared>, named: Option<&str>) -> Result<Target, AskError> {
    if state.config.intro.mode != "live" {
        return Err(AskError::NoModel);
    }
    let manager = state.live_manager.as_ref().ok_or(AskError::NoModel)?;
    let (provider, model, take) = manager.side_target().await;
    let choice = provider
        .as_deref()
        .and_then(Choice::parse)
        .ok_or(AskError::NoModel)?;
    let model = named
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or(model)
        .ok_or(AskError::NoModel)?;
    let take = take
        .and_then(|id| TakeId::parse(&id).ok())
        .ok_or(AskError::NoConversation)?;
    let db = state
        .config
        .db_path
        .clone()
        .ok_or(AskError::NoConversation)?;
    Ok(Target {
        choice,
        model,
        take,
        db,
    })
}

/// The settings the session acts on: the person's own, with the project's applied as far as it
/// is trusted. No Recodeing folders means no settings files, as in the `recode` binary.
fn load_settings(state: &Shared) -> Result<Settings, AskError> {
    let Some(dirs) = state.resolve_dirs() else {
        return Ok(Settings::default());
    };
    project_settings::load_applied(&dirs, &state.current_project())
        .map(|(_, applied)| applied.settings)
        .ok_or(AskError::Settings)
}

fn build_provider(
    state: &Shared,
    choice: Choice,
    settings: &Settings,
) -> Result<Arc<dyn Provider>, AskError> {
    let dirs = state.resolve_dirs();
    let credential = |name: &str| recode_ext::secrets::resolve(dirs.as_ref(), name);
    let expand_headers = |headers: &std::collections::BTreeMap<String, String>| {
        recode_ext::settings::expand_env_map(headers, &|name| std::env::var(name).ok())
            .map_err(|error| error.to_string())
    };
    let lookups = Lookups {
        credential: &credential,
        expand_headers: &expand_headers,
        dirs: dirs.as_ref(),
        cwd: Some(state.current_project()),
    };
    Ok(connect(choice, settings, &lookups)?)
}

fn request_hash(request: &ModelRequest) -> Result<String, AskError> {
    let encoded =
        serde_json::to_vec(request).map_err(|error| AskError::Encode(error.to_string()))?;
    Ok(hex::encode(Sha256::digest(encoded)))
}

/// Check the ceiling, then journal the request as sent in a new overdub of `take`.
fn open_call(
    store: &Store,
    take: &TakeId,
    limit: Option<u64>,
    title: &str,
    model: ModelRef,
    start: &ModelCallStart,
) -> Result<(RunId, ModelCallId), AskError> {
    let parent = store.take(take)?;
    if let Some(limit) = limit {
        let overdubs = store.overdub_totals(take)?;
        if parent.totals.unpriced_calls > 0 || overdubs.unpriced_calls > 0 {
            return Err(AskError::SpendUnknown(
                "an earlier request's cost is not known",
            ));
        }
        let spent = parent
            .totals
            .known_cost_micro_usd
            .unwrap_or(0)
            .saturating_add(overdubs.known_cost_micro_usd.unwrap_or(0));
        if spent >= limit {
            return Err(AskError::SpendLimit { limit });
        }
    }
    let overdub = store.create_take(
        &NewTake::new(parent.cwd, parent.project_root, parent.gain, model)
            .child_of(TakeKind::Overdub, take.clone(), None)
            .with_title(title),
    )?;
    let run = RunId::new();
    store.start_run(&overdub.id, &run)?;
    match store.model_call_sent(&run, start) {
        Ok(call) => Ok((run, call)),
        Err(error) => {
            let failed = RunOutcome::Failed {
                code: error.code().into(),
                message: "the request could not be journaled".into(),
            };
            store.end_run(&run, &failed)?;
            Err(error.into())
        }
    }
}

/// What came back, priced: the reply and its cost, or the failure.
type Outcome = Result<(recode_core::Completion, Option<u64>), LlmError>;

async fn send(provider: &dyn Provider, request: ModelRequest) -> Outcome {
    let (model, tempo) = (request.model.clone(), request.tempo);
    let stream = provider.stream(request, CancellationToken::new()).await?;
    let completion = recode_llm::drain(stream).await?;
    // Unknown, never zero, when the model has no price or another model answered.
    let cost = match completion.served_by {
        None => recode_llm::caps::request_cost_micro_usd(
            &model,
            provider.caps(&model).price,
            &completion.usage,
            tempo,
        ),
        Some(_) => None,
    };
    Ok((completion, cost))
}

/// Journal how the request ended, adding its usage and cost to the overdub's totals. The run is
/// ended even when writing the call's outcome fails, so it is never left running.
fn close_call(
    store: &Store,
    run: &RunId,
    call: ModelCallId,
    outcome: &Outcome,
) -> Result<(), AskError> {
    let (written, ended) = match outcome {
        Ok((completion, cost)) => {
            let done = ModelCallDone::from_completion(completion, *cost);
            let written = store.model_call_completed(call, &done, None).map(drop);
            let finished = RunOutcome::Finished {
                stop: completion.stop.clone(),
            };
            (written, store.end_run(run, &finished))
        }
        Err(error) => {
            let mut failure = ModelCallFailure::from_error(error);
            failure.message = "model request failed".into();
            let written = store.model_call_failed(call, &failure);
            let failed = RunOutcome::Failed {
                code: error.code().into(),
                message: "model request failed".into(),
            };
            (written, store.end_run(run, &failed))
        }
    };
    written?;
    ended?;
    Ok(())
}

/// Open the store at `db` and run `work` on it off the async threads. The store comes back for
/// the next step.
async fn on_store<T: Send + 'static>(
    db: PathBuf,
    work: impl FnOnce(&Store) -> Result<T, AskError> + Send + 'static,
) -> Result<(Arc<Store>, T), AskError> {
    tokio::task::spawn_blocking(move || {
        let store = Arc::new(Store::open(&db)?);
        let value = work(&store)?;
        Ok((store, value))
    })
    .await
    .map_err(|_| AskError::Stopped)?
}

async fn on_open_store<T: Send + 'static>(
    store: Arc<Store>,
    work: impl FnOnce(&Store) -> Result<T, AskError> + Send + 'static,
) -> Result<T, AskError> {
    tokio::task::spawn_blocking(move || work(&store))
        .await
        .map_err(|_| AskError::Stopped)?
}

#[cfg(test)]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use recode_core::{Gain, ModelRef, TakeId};
    use recode_store::{NewTake, Store, TakeKind};
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const ANSWER: &str = "The parser lives in src/parse.rs.";
    const ORACLE_SYSTEM: &str = "You are Recodeing's read-only Oracle architect. Answer strictly from the provided workspace snippets concisely.";
    const LIBRARIAN_SYSTEM: &str =
        "You are Recodeing's read-only Librarian. Summarize the indexed code matches concisely.";

    /// A chat-completions server on loopback. Every request gets [`ANSWER`], 11 tokens in and 4
    /// out, after `delay`; every request body is kept.
    async fn fake_model_after(delay: std::time::Duration) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let kept = bodies.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut chunk = [0_u8; 8192];
                let body = loop {
                    let read = socket.read(&mut chunk).await.unwrap();
                    raw.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    let Some(end) = text.find("\r\n\r\n") else {
                        continue;
                    };
                    let length = text[..end]
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if raw.len() >= end + 4 + length {
                        break raw[end + 4..end + 4 + length].to_vec();
                    }
                };
                kept.lock()
                    .unwrap()
                    .push(serde_json::from_slice(&body).unwrap());
                tokio::time::sleep(delay).await;
                let stream = format!(
                    "data: {{\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{ANSWER}\"}},\"finish_reason\":\"stop\"}}]}}\n\n\
                     data: {{\"model\":\"m\",\"choices\":[],\"usage\":{{\"prompt_tokens\":11,\"completion_tokens\":4}}}}\n\n\
                     data: [DONE]\n\n"
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{stream}",
                    stream.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.ok();
            }
        });
        (format!("http://{address}/v1"), bodies)
    }

    struct Dashboard {
        base: String,
        token: String,
        db: PathBuf,
        take: TakeId,
        bodies: Arc<Mutex<Vec<Value>>>,
        _temp: tempfile::TempDir,
    }

    /// A live dashboard whose session uses the `local` connection, model `m`, priced at one
    /// micro-dollar a token. `open` says whether a conversation is open.
    async fn dashboard(ceiling: Option<u64>, open: bool) -> Dashboard {
        dashboard_with(ceiling, open, json!({}), std::time::Duration::ZERO).await
    }

    /// [`dashboard`] with more `limits` settings, and a model that answers after `delay`.
    async fn dashboard_with(
        ceiling: Option<u64>,
        open: bool,
        limits: Value,
        delay: std::time::Duration,
    ) -> Dashboard {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/parse.rs"), "pub fn parse_line() {}\n").unwrap();
        let (model_url, bodies) = fake_model_after(delay).await;
        let dirs = temp_dirs(&root.join("recode-home"));
        std::fs::create_dir_all(&dirs.config).unwrap();
        let mut settings = json!({ "routing": { "connections": { "local": {
            "kind": "openai-chat",
            "base_url": model_url,
            "price": { "input": 1_000_000, "output": 1_000_000 }
        } } } });
        settings["limits"] = limits;
        if let Some(limit) = ceiling {
            settings["limits"]["max_cost_micro_usd"] = json!(limit);
        }
        std::fs::write(dirs.settings_file(), settings.to_string()).unwrap();
        let db = root.join("recode.db");
        let folder = project.to_string_lossy().to_string();
        let take = Store::open(&db)
            .unwrap()
            .create_take(&NewTake::new(
                folder.clone(),
                folder,
                Gain::Warm,
                ModelRef::new("local", "m"),
            ))
            .unwrap()
            .id;
        let mut state = Arc::try_unwrap(test_state("live", Some(db.clone())))
            .unwrap_or_else(|_| panic!("unique"));
        state.config.project = project.clone();
        state.project_dir = std::sync::RwLock::new(project);
        state.dirs_override = Some(dirs);
        if open {
            let manager = state.live_manager.as_ref().unwrap();
            manager
                .open_take_for_test("local", "m", take.as_str())
                .await;
        }
        let (base, token, _server) = spawn_test_server(state).await;
        Dashboard {
            base,
            token,
            db,
            take,
            bodies,
            _temp: temp,
        }
    }

    impl Dashboard {
        async fn post(&self, path: &str, body: Value) -> Value {
            let response = reqwest::Client::new()
                .post(format!("{}{path}", self.base))
                .header("Origin", &self.base)
                .bearer_auth(&self.token)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert!(response.status().is_success(), "{}", response.status());
            response.json().await.unwrap()
        }

        fn asked(&self) -> Vec<Value> {
            self.bodies.lock().unwrap().clone()
        }

        fn store(&self) -> Store {
            Store::open(&self.db).unwrap()
        }
    }

    #[tokio::test]
    async fn the_oracle_asks_the_session_model_and_counts_it_in_the_open_conversation() {
        let dashboard = dashboard(None, true).await;

        let reply = dashboard
            .post(
                "/api/agents/oracle",
                json!({ "question": "Where is the parser?" }),
            )
            .await;

        assert_eq!(reply["engine"], "llm", "{reply}");
        assert_eq!(reply["model"], "m");
        assert_eq!(reply["synthesis"], ANSWER);
        let asked = dashboard.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0]["model"], "m");
        assert_eq!(
            asked[0]["max_tokens"], 600,
            "the output cap the Oracle always had"
        );
        let sent = asked[0].to_string();
        assert!(
            sent.contains(ORACLE_SYSTEM),
            "the system prompt is unchanged: {sent}"
        );
        assert!(sent.contains("Question: Where is the parser?"), "{sent}");
        let store = dashboard.store();
        let children = store.children(&dashboard.take).unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].kind, TakeKind::Overdub);
        assert_eq!(children[0].title.as_deref(), Some("Oracle"));
        let counted = store.overdub_totals(&dashboard.take).unwrap();
        assert_eq!(counted.known_cost_micro_usd, Some(15), "11 in and 4 out");
        assert_eq!(counted.usage.input, Some(11));
        assert_eq!(
            store
                .take(&dashboard.take)
                .unwrap()
                .totals
                .known_cost_micro_usd,
            None
        );
    }

    #[tokio::test]
    async fn the_librarian_asks_the_session_model_and_counts_it_in_the_open_conversation() {
        let dashboard = dashboard(None, true).await;

        let reply = dashboard
            .post("/api/agents/librarian", json!({ "query": "parse_line" }))
            .await;

        assert_eq!(reply["engine"], "llm", "{reply}");
        assert_eq!(reply["synthesis"], ANSWER);
        let asked = dashboard.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].to_string().contains(LIBRARIAN_SYSTEM));
        let store = dashboard.store();
        let children = store.children(&dashboard.take).unwrap();
        assert_eq!(children[0].title.as_deref(), Some("Librarian"));
        assert_eq!(
            store
                .overdub_totals(&dashboard.take)
                .unwrap()
                .known_cost_micro_usd,
            Some(15)
        );
    }

    #[tokio::test]
    async fn no_model_is_asked_once_the_conversation_reaches_its_spend_ceiling() {
        let dashboard = dashboard(Some(15), true).await;
        let ask = || dashboard.post("/api/agents/oracle", json!({ "question": "parser?" }));

        assert_eq!(ask().await["engine"], "llm");
        let refused = ask().await;

        assert_eq!(refused["engine"], "local", "{refused}");
        assert_eq!(refused["model_error"]["code"], "spend_limit");
        assert!(
            refused["summary"]
                .as_str()
                .unwrap()
                .contains("spend ceiling"),
            "the refusal is shown, not dropped: {refused}"
        );
        assert_eq!(dashboard.asked().len(), 1);
    }

    #[tokio::test]
    async fn a_model_that_does_not_answer_in_time_is_abandoned_and_its_cost_left_unknown() {
        let dashboard = dashboard_with(
            None,
            true,
            json!({ "dashboard_ask_timeout_ms": 300 }),
            std::time::Duration::from_secs(30),
        )
        .await;
        let started = std::time::Instant::now();

        let reply = dashboard
            .post("/api/agents/oracle", json!({ "question": "parser?" }))
            .await;

        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(reply["engine"], "local", "{reply}");
        assert_eq!(reply["model_error"]["code"], "timeout", "{reply}");
        assert!(
            reply["summary"].as_str().unwrap().contains("0.3 s"),
            "the limit is named: {reply}"
        );
        assert_eq!(dashboard.asked().len(), 1, "sent once, never again");
        let counted = dashboard.store().overdub_totals(&dashboard.take).unwrap();
        assert_eq!(
            counted.unpriced_calls, 1,
            "it may have been billed: unknown"
        );
    }

    #[test]
    fn the_default_answer_limit_is_fifteen_seconds() {
        assert_eq!(
            recode_core::config::Limits::default().dashboard_ask_timeout_ms,
            15_000
        );
    }

    #[test]
    fn a_small_ceiling_is_shown_to_the_micro_dollar() {
        use super::AskError;
        let small = AskError::SpendLimit { limit: 15 }.to_string();
        assert!(small.ends_with("of $0.000015"), "{small}");
        let usual = AskError::SpendLimit { limit: 2_000_000 }.to_string();
        assert!(usual.ends_with("of $2.00"), "{usual}");
    }

    #[tokio::test]
    async fn no_model_is_asked_without_an_open_conversation() {
        let dashboard = dashboard(None, false).await;

        let reply = dashboard
            .post("/api/agents/oracle", json!({ "question": "parser?" }))
            .await;

        assert_eq!(reply["engine"], "local");
        assert_eq!(reply["model_error"]["code"], "no_conversation");
        assert!(dashboard.asked().is_empty());
    }
}
