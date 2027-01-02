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
//! - Under a ceiling, the request claims its worst case on the conversation's take before it is
//!   sent ([`recode_store::Store::claim_spend`]): its whole input and its 600-token output cap at
//!   list price. It is sent only when what the conversation has spent, what the session's and the
//!   dashboard's requests in flight have claimed, and its own worst case fit under the ceiling.
//!   The claim is released once the request's outcome and cost are journaled.
//! - The session's in-memory meter adds these requests' cost at the start of its next turn; the
//!   claims count against its requests at once.
//! - With a ceiling set, a model with no price is not asked: its worst case is unknown. Neither is
//!   one whose connection does not send the output cap and whose longest reply is not known.
//! - A model that has not finished answering after `limits.dashboard_ask_timeout_ms` (15 s by
//!   default) is abandoned, not asked again. Its request may have been billed, so its cost is
//!   unknown, and under a ceiling that stops the conversation's next request.
//! - The overdub take holds the call, its usage and its cost, not the prompt or the answer.
//! - The session's meter shows these tokens from its next request on. A dashboard session's
//!   meter shows no dollar figure, as before.

use crate::{Shared, project_settings};
use axum::http::HeaderMap;
use recode_core::config::Settings;
use recode_core::dollars::{Digits, dollars};
use recode_core::spend_ceiling::{self, CeilingInvalid};
use recode_core::{
    CancellationToken, Channel, Coded, LlmError, Message, ModelCaps, ModelRef, ModelRequest,
    Provider, RunId, TakeId,
};
use recode_llm::connect::{Choice, ConnectError, Lookups, connect};
use recode_store::{
    ClaimRefused, ModelCallDone, ModelCallFailure, ModelCallId, ModelCallStart, NewTake,
    RunOutcome, SpendClaim, SpendClaimId, Store, StoreError, TakeKind,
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
    Ceiling(#[from] CeilingInvalid),
    #[error("{0}")]
    Connect(#[from] ConnectError),
    #[error(
        "the next answer could cost more than is left under the conversation's spend ceiling of {}",
        dollars(*limit, Digits::Exact)
    )]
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
            Self::Ceiling(error) => error.code(),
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

/// Where the request goes and where it is counted.
struct Target {
    choice: Choice,
    model: String,
    take: TakeId,
    db: PathBuf,
}

/// Ask the model of the chat that `headers` name, journaled under its conversation.
///
/// Everything from the first journal write to the last runs in a task of its own, so a page that
/// stops waiting cannot leave a request journaled as sent and never finished.
pub(crate) async fn ask(
    state: &Arc<Shared>,
    headers: &HeaderMap,
    ask: Ask,
) -> Result<Answer, AskError> {
    let (state, headers) = (Arc::clone(state), headers.clone());
    tokio::spawn(async move { ask_and_count(&state, &headers, ask).await })
        .await
        .map_err(|_| AskError::Stopped)?
}

async fn ask_and_count(
    state: &Arc<Shared>,
    headers: &HeaderMap,
    ask: Ask,
) -> Result<Answer, AskError> {
    let target = target(state, headers, ask.model.as_deref()).await?;
    let settings = load_settings(state)?;
    let provider = build_provider(state, target.choice, &settings)?;
    let request = ModelRequest {
        max_output_tokens: ANSWER_TOKENS,
        ..ModelRequest::simple(
            target.model.clone(),
            Channel::Main,
            ask.system,
            vec![Message::user(ask.user)],
        )
    };
    let claim = match settings.limits.max_cost_micro_usd {
        Some(ceiling) => {
            let caps = provider.caps(&target.model);
            let worst_case_micro_usd =
                recode_llm::worst_case::worst_case_cost_micro_usd(&target.model, &caps, &request)
                    .ok_or(AskError::SpendUnknown(
                    "the most it could cost is unknown: the model has no price, or its connection \
                     does not send the output cap and the model's longest reply is not known",
                ))?;
            Some(SpendClaim {
                take: target.take.clone(),
                ceiling_micro_usd: ceiling,
                worst_case_micro_usd,
                journaled: true,
            })
        }
        None => None,
    };
    let model_ref = ModelRef::new(provider.connection(), &target.model);
    let start = ModelCallStart {
        channel: request.channel,
        model: model_ref.clone(),
        request_hash: request_hash(&request)?,
    };
    let (store, (claimed, run, call)) = on_store(target.db.clone(), move |store| {
        let claimed = claim
            .as_ref()
            .map(|claim| claim_room(store, claim))
            .transpose()?;
        match open_call(store, &target.take, ask.title, model_ref, &start) {
            Ok((run, call)) => Ok((claimed, run, call)),
            Err(error) => {
                if let Some(id) = claimed {
                    store.release_claim(id)?;
                }
                Err(error)
            }
        }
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
        let closed = close_call(store, &run, call, &outcome);
        if let Some(id) = claimed {
            // Journaled, the request's cost is in the overdub's totals; otherwise it is unknown.
            match &closed {
                Ok(()) => store.release_claim(id)?,
                Err(_) => store.settle_claim(id, None)?,
            }
        }
        closed.map(|()| outcome)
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

async fn target(
    state: &Arc<Shared>,
    headers: &HeaderMap,
    named: Option<&str>,
) -> Result<Target, AskError> {
    if state.config.intro.mode != "live" {
        return Err(AskError::NoModel);
    }
    let manager = state.live_manager.as_ref().ok_or(AskError::NoModel)?;
    let chat = manager.asked_for(headers);
    let chat = chat.ok_or(AskError::NoConversation)?;
    let (provider, model, take) = chat.side_target().await;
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
/// is trusted, under the spend ceiling in the environment. No Recodeing folders means no
/// settings files, as in the `recode` binary.
fn load_settings(state: &Shared) -> Result<Settings, AskError> {
    let settings = match state.resolve_dirs() {
        Some(dirs) => project_settings::load_applied(&dirs, &state.current_project())
            .filter(|(loaded, _)| loaded.left_out().is_none())
            .map(|(_, applied)| applied.settings)
            .ok_or(AskError::Settings)?,
        None => Settings::default(),
    };
    Ok(spend_ceiling::applied(settings)?)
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
        codex: state.codex,
        dashboard: true,
    };
    Ok(connect(choice, settings, &lookups)?)
}

/// What the connection `choice` says of `model`, as it is set up now. Nothing is sent. `None` when it is not set up.
pub(crate) fn caps_of(state: &Shared, choice: Choice, model: &str) -> Option<ModelCaps> {
    let settings = load_settings(state).ok()?;
    let provider = build_provider(state, choice, &settings).ok()?;
    Some(provider.caps(model))
}

fn request_hash(request: &ModelRequest) -> Result<String, AskError> {
    let encoded =
        serde_json::to_vec(request).map_err(|error| AskError::Encode(error.to_string()))?;
    Ok(hex::encode(Sha256::digest(encoded)))
}

/// Claim `claim`'s worst case on the conversation's take, or say why it does not fit.
fn claim_room(store: &Store, claim: &SpendClaim) -> Result<SpendClaimId, AskError> {
    store.claim_spend(claim)?.map_err(|refused| match refused {
        ClaimRefused::Reached { .. } => AskError::SpendLimit {
            limit: claim.ceiling_micro_usd,
        },
        ClaimRefused::Unknown => AskError::SpendUnknown("an earlier request's cost is not known"),
    })
}

/// Journal the request as sent in a new overdub of `take`.
fn open_call(
    store: &Store,
    take: &TakeId,
    title: &str,
    model: ModelRef,
    start: &ModelCallStart,
) -> Result<(RunId, ModelCallId), AskError> {
    let parent = store.take(take)?;
    let overdub = store.create_take_for_request(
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
mod tests;
