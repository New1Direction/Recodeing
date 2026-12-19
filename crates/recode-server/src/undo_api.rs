//! Per-turn content-addressed Undo & Redo HTTP endpoints (`/api/undo`, `/api/undo/apply`,
//! `/api/undo/redo`) backing the 1-click `↩ Undo Turn` / `↪ Redo Turn` Work Receipt button.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::paths::Dirs;
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Deserialize, Default)]
struct ApplyUndoReq {
    #[serde(default)]
    id: Option<String>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/undo", get(get_status))
        .route("/api/undo/apply", post(post_undo))
        .route("/api/undo/redo", post(post_redo))
}

fn current_project_and_data(state: &Shared) -> (PathBuf, Option<PathBuf>) {
    let project = state
        .project_dir
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| state.config.project.clone());
    let data = state
        .dirs_override
        .as_ref()
        .map(|d| d.data.clone())
        .or_else(|| Dirs::from_env().ok().map(|d| d.data));
    (project, data)
}

async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let (project, data) = current_project_and_data(&state);
    let st = tokio::task::spawn_blocking(move || {
        recode_ext::turn_undo::status(&project, data.as_deref())
    })
    .await
    .unwrap_or(recode_ext::turn_undo::TurnUndoStatus {
        can_undo: false,
        can_redo: false,
        undo_entries: Vec::new(),
        redo_entries: Vec::new(),
    });
    json_response(
        &state,
        StatusCode::OK,
        serde_json::to_value(st).unwrap_or_else(|_| json!({})),
    )
}

async fn post_undo(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > 4096 {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "payload too large" }),
        );
    }
    let req: ApplyUndoReq = if body.is_empty() {
        ApplyUndoReq::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("invalid JSON: {e}") }),
                );
            }
        }
    };
    let (project, data) = current_project_and_data(&state);
    let res = tokio::task::spawn_blocking(move || {
        recode_ext::turn_undo::undo_latest(&project, data.as_deref(), req.id.as_deref())
    })
    .await
    .unwrap_or_else(|_| Err("undo worker panicked".to_owned()));
    match res {
        Ok(outcome) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "outcome": outcome,
            }),
        ),
        Err(msg) => json_response(&state, StatusCode::CONFLICT, json!({ "error": msg })),
    }
}

async fn post_redo(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let (project, data) = current_project_and_data(&state);
    let res = tokio::task::spawn_blocking(move || {
        recode_ext::turn_undo::redo_latest(&project, data.as_deref())
    })
    .await
    .unwrap_or_else(|_| Err("redo worker panicked".to_owned()));
    match res {
        Ok(outcome) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "outcome": outcome,
            }),
        ),
        Err(msg) => json_response(&state, StatusCode::CONFLICT, json!({ "error": msg })),
    }
}
