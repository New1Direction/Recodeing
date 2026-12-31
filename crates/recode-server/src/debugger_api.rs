//! The Thread Debugger's routes: what a conversation did, step by step.
//!
//! | Part | What it does |
//! | --- | --- |
//! | [`viewed`] | Keeps the index of each conversation that somebody looks at, and reads on while they do |
//! | [`look`] | The timeline, lists, one event, and what a call changed in a file |
//! | [`asked`] | What a model was given with a request, where the time went, and what went wrong |
//! | [`live`] | Tells the page what is new |
//! | [`back`] | What going back to a step would do to the project's files, and doing it |
//!
//! Every answer comes from the recording and the journal. Nothing here runs a tool, sends a request or answers a question.
//! Only [`back`] writes into a project, when the person asks for it.
//!
//! # Limits
//!
//! - Only the owner of the dashboard gets an answer. A recording has more in it than the chat shows, so an invitation to
//!   the chat is not enough.
//! - Only conversations of the open project can be looked at.
//! - A conversation that is not saved has no recording.

mod asked;
mod back;
mod live;
mod look;
#[cfg(test)]
mod tests;
mod viewed;

pub(crate) use viewed::Debugger;

use crate::responses::json_text;
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::Coded;
use recode_debugger::index::IndexError;
use recode_store::StoreError;
use recode_tape::redact::redact;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;
use viewed::Looking;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    let of = |rest: &str| format!("/api/debugger/threads/{{take}}{rest}");
    Router::new()
        .route(&of(""), get(look::thread))
        .route(&of("/window"), get(look::window))
        .route(&of("/events"), get(look::events))
        .route(&of("/events/{event}"), get(look::event))
        .route(&of("/events/{event}/change"), get(look::change))
        .route(&of("/jump"), get(look::jump))
        .route(&of("/find"), get(look::find))
        .route(&of("/requests/{event}"), get(asked::request))
        .route(&of("/requests/{event}/messages"), get(asked::messages))
        .route(&of("/trail/{event}"), get(asked::trail))
        .route(&of("/profile"), get(asked::profile))
        .route(&of("/findings"), get(asked::findings))
        .route(&of("/live"), get(live::live))
        .route(&of("/moment/{event}"), get(back::moment))
        .route(&of("/moment/{event}/file"), get(back::file))
        .route(&of("/moment/{event}/restore"), post(back::restore))
}

/// Why there is no answer.
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    code: &'static str,
    message: String,
}

type Answer<T> = Result<T, Refusal>;

impl Refusal {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn no_event() -> Self {
        let message = "This chat has no such event.";
        Self::new(StatusCode::NOT_FOUND, "event_not_found", message)
    }

    fn bad(message: &str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    fn respond(self, state: &Shared) -> Response {
        let said = json!({ "error": self.code, "message": self.message });
        json_response(state, self.status, said)
    }
}

impl From<IndexError> for Refusal {
    fn from(error: IndexError) -> Self {
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        Self::new(status, error.code(), error.to_string())
    }
}

impl From<StoreError> for Refusal {
    fn from(error: StoreError) -> Self {
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        Self::new(status, error.code(), error.to_string())
    }
}

impl From<serde_json::Error> for Refusal {
    fn from(error: serde_json::Error) -> Self {
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        Self::new(status, "debugger_failed", error.to_string())
    }
}

/// Answers with what `ask` finds in the conversation `take`, for the owner of the dashboard.
async fn answer<T: Serialize>(
    state: &Arc<Shared>,
    headers: &HeaderMap,
    take: &str,
    ask: impl FnOnce(&mut Looking<'_>) -> Answer<T> + Send + 'static,
) -> Response {
    if !api_authenticated(headers, state, false) {
        return status_response(state, StatusCode::FORBIDDEN);
    }
    let said = async {
        let viewed = viewed::open(state, take).await?;
        let asked = viewed.ask(|looking| Ok(serde_json::to_string(&ask(looking)?)?));
        asked.await
    };
    match said.await {
        Ok(text) => json_text(state, StatusCode::OK, text),
        Err(refusal) => refusal.respond(state),
    }
}

/// For an answer with texts of the conversation: without anything that looks like a credential. The conversation was
/// cleaned as it was saved, and what shows it cleans it again.
fn clean(said: &impl Serialize) -> Answer<Value> {
    Ok(redact(&serde_json::to_value(said)?).0)
}
