//! HTTP API for Self-Improving Project Lessons & Automatic Context Bounce Settings
//! (`/api/memory/lessons`, `/api/memory/lessons/{id}`, `/api/memory/bounce`).
//!
//! The lessons are the ones the agent records and reads, see [`recode_ext::lessons`].

use crate::state_reply::{Refusal, respond};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get};
use recode_core::Coded;
use recode_ext::lessons::{Lessons, ProjectLesson};
use recode_ext::settings;
use recode_ext::state_file::{StateFileError, Store};
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/memory/lessons", get(list_lessons).post(add_lesson))
        .route("/api/memory/lessons/{id}", delete(remove_lesson))
        .route("/api/memory/bounce", get(get_bounce).post(save_bounce))
}

fn lessons_of(state: &Shared) -> Option<Lessons> {
    let dirs = state.resolve_dirs()?;
    Some(Lessons::of_project(&dirs.data, &state.current_project()))
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    Some(lessons_of(state)?.store())
}

/// Makes one change to the project's lessons and answers with those that are kept now.
fn change(
    state: &Shared,
    change: impl FnOnce(&Lessons) -> Result<Vec<ProjectLesson>, StateFileError>,
) -> Response {
    let kept = lessons_of(state)
        .ok_or(Refusal::NoFolder)
        .and_then(|lessons| Ok(change(&lessons)?));
    respond(
        state,
        kept.map(|lessons| json!({ "ok": true, "lessons": lessons })),
    )
}

async fn list_lessons(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let held = lessons_of(&state).map(|lessons| lessons.read()).transpose();
    let listed = held.map(|lessons| json!({ "lessons": lessons.unwrap_or_default() }));
    respond(&state, listed.map_err(Refusal::from))
}

#[derive(Debug, Deserialize)]
struct AddLessonReq {
    topic: String,
    lesson: String,
    #[serde(default)]
    evidence: Option<String>,
}

async fn add_lesson(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<AddLessonReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let topic = redact_string(req.topic.trim()).0;
    let lesson = redact_string(req.lesson.trim()).0;
    if topic.is_empty() || topic.len() > 120 || lesson.is_empty() || lesson.len() > 600 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_lesson", "message": "Topic (1..120) and lesson (1..600) required." }),
        );
    }
    let evidence = req
        .evidence
        .map(|e| redact_string(e.trim()).0)
        .filter(|e| !e.is_empty());
    change(&state, |lessons| lessons.record(&topic, &lesson, evidence))
}

async fn remove_lesson(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    change(&state, |lessons| lessons.remove(&id))
}

async fn get_bounce(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let bounce = state
        .resolve_dirs()
        .and_then(|d| settings::load(&d, None, None).ok())
        .map(|l| l.merged_untrusted().bounce.clone())
        .unwrap_or_default();
    json_response(&state, StatusCode::OK, json!({ "bounce": bounce }))
}

#[derive(Debug, Deserialize)]
struct SaveBounceReq {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    threshold_percent: Option<u8>,
    #[serde(default)]
    mode: Option<String>,
}

async fn save_bounce(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<SaveBounceReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let Some(dirs) = state.resolve_dirs() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "no_dirs", "message": "User settings directory unavailable." }),
        );
    };
    let mode = req
        .mode
        .filter(|mode| matches!(mode.as_str(), "deterministic" | "llm"));
    let wanted = [
        ("enabled", req.enabled.map(|on| json!(on))),
        (
            "threshold_percent",
            req.threshold_percent.map(|part| json!(part.clamp(45, 96))),
        ),
        ("mode", mode.map(|mode| json!(mode))),
    ];
    let file = dirs.settings_file();
    let saving = tokio::task::spawn_blocking(move || {
        settings::change_settings(&file, |_| {
            let named = wanted.iter().filter(|(_, value)| value.is_some());
            named
                .map(|(name, value)| (vec!["bounce", *name], value.clone()))
                .collect()
        })
    });
    let Ok(saved) = saving.await else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    if let Err(error) = saved {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": error.code(), "message": error.to_string() }),
        );
    }
    let bounce = settings::load(&dirs, None, None)
        .ok()
        .map(|l| l.merged_untrusted().bounce.clone())
        .unwrap_or_default();
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "bounce": bounce }),
    )
}
