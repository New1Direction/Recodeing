//! Per-turn content-addressed Undo & Redo HTTP endpoints (`/api/undo`, `/api/undo/apply`,
//! `/api/undo/redo`) backing the 1-click `↩ Undo Turn` / `↪ Redo Turn` Work Receipt button.
//!
//! A damaged journal of turns is left as it is, and every request here answers with what is wrong.
//!
//! Undo and redo do not start while a turn runs in the project, wait for a rewind to a checkpoint and for
//! each other, and run to their end when the tab that asked is closed.
//!
//! # Limits
//!
//! - A turn of a program started with `--no-save`, or of 1.31.0 and earlier, outside this dashboard is not
//!   seen.

use crate::state_reply::{Refusal, respond};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::paths::Dirs;
use recode_ext::turn_undo;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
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
    let looked = run(&state, |project, data| {
        Ok(json!(turn_undo::status(project, data)?))
    });
    respond(&state, looked.await)
}

/// Runs `work` with the project and the data folder where it may block.
async fn run(
    state: &Shared,
    work: impl FnOnce(&Path, Option<&Path>) -> Result<Value, Refusal> + Send + 'static,
) -> Result<Value, Refusal> {
    let (project, data) = current_project_and_data(state);
    let done = tokio::task::spawn_blocking(move || work(&project, data.as_deref())).await;
    done.unwrap_or_else(|_| Err(stopped()))
}

fn stopped() -> Refusal {
    Refusal::from("undo worker panicked".to_owned())
}

/// Answers with the result of `work`, which moves files: nothing else here does so meanwhile, and it goes
/// on when the request is dropped. `doing` is for the refusal while the agent works.
async fn move_files(
    state: &Arc<Shared>,
    doing: &'static str,
    work: impl FnOnce(&Path, Option<&Path>) -> Result<Value, Refusal> + Send + 'static,
) -> Response {
    let shared = state.clone();
    let done = tokio::spawn(async move {
        let _alone = shared.files_gate.alone().await;
        let idle = shared.refuse_during_a_turn(doing).await;
        idle.map_err(|(status, body)| Refusal::Other(status, body))?;
        run(&shared, work).await
    });
    respond(state, done.await.unwrap_or_else(|_| Err(stopped())))
}

/// The answer to an undo or redo. It did nothing when it returns why.
fn outcome(done: Result<turn_undo::TurnUndoOutcome, String>) -> Result<Value, Refusal> {
    let outcome = done.map_err(|why| Refusal::new(StatusCode::CONFLICT, &why))?;
    Ok(json!({ "ok": true, "outcome": outcome }))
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
    move_files(&state, "undoing a turn", move |project, data| {
        turn_undo::status(project, data)?;
        outcome(turn_undo::undo_latest(project, data, req.id.as_deref()))
    })
    .await
}

async fn post_redo(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    move_files(&state, "redoing a turn", |project, data| {
        turn_undo::status(project, data)?;
        outcome(turn_undo::redo_latest(project, data))
    })
    .await
}
