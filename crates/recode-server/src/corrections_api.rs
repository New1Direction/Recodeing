//! Mistakes the person reports with the button under a reply (`/api/corrections`).
//!
//! They are kept by [`recode_ext::corrections`]. What looks like a credential is taken out before anything
//! is saved. A model reads them only when the person types `/investigate-mistakes`.

use crate::session::chats;
use crate::state_reply::{Refusal, respond};
use crate::{CachedAsset, Shared, api_authenticated, asset_cached, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get};
use recode_ext::corrections::{Corrections, NewCorrection};
use recode_ext::state_file::Store;
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_NOTE_CHARS: usize = 1_000;
const MAX_REPLY_CHARS: usize = 280;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/corrections", get(list).post(add))
        .route("/api/corrections/{id}", delete(remove))
        .route("/corrections.js", get(form_js))
}

fn corrections_of(state: &Shared) -> Result<Corrections, Refusal> {
    let dirs = state.resolve_dirs().ok_or(Refusal::NoFolder)?;
    Ok(Corrections::of_project(
        &dirs.data,
        &state.current_project(),
    ))
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    Some(corrections_of(state).ok()?.store())
}

async fn list(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let held = corrections_of(&state).and_then(|all| Ok(all.read()?));
    respond(&state, held.map(|all| json!({ "corrections": all })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    note: String,
    #[serde(default)]
    reply: Option<String>,
}

/// `text` without credentials, cut to `max` characters, or `None` when nothing is left.
fn clean(text: Option<String>, max: usize) -> Option<String> {
    let text = redact_string(text?.trim()).0;
    Some(text.chars().take(max).collect()).filter(|text: &String| !text.is_empty())
}

async fn add(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(report) = serde_json::from_slice::<Report>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    // The page says which open chat this is about, and not which conversation, so it cannot name another one.
    let take_id = match chats::asked_for(&state, &headers) {
        Some(chat) => chat.open_conversation().await.0,
        None if state.live_manager.is_some() => return chats::chat_closed(&state),
        None => None,
    };
    // A note that is cut would no longer say what the person meant.
    let fits = report.note.chars().count() <= MAX_NOTE_CHARS;
    let note = clean(Some(report.note), usize::MAX).filter(|_| fits);
    let added = note
        .ok_or_else(|| {
            let message = format!("Say what was wrong, in at most {MAX_NOTE_CHARS} characters.");
            let body = json!({ "error": "invalid_correction", "message": message });
            Refusal::Other(StatusCode::BAD_REQUEST, body)
        })
        .and_then(|note| {
            let all = corrections_of(&state)?;
            let added = all.add(NewCorrection {
                note,
                reply: clean(report.reply, MAX_REPLY_CHARS),
                take_id,
            })?;
            Ok(json!({ "correction": added, "total": all.read()?.len() }))
        });
    respond(&state, added)
}

async fn remove(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let left = corrections_of(&state).and_then(|all| Ok(all.remove(&id)?));
    respond(&state, left.map(|all| json!({ "corrections": all })))
}

async fn form_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset =
        CachedAsset::new("corrections.js", include_bytes!("../ui/corrections.js"));
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &ASSET)
}
