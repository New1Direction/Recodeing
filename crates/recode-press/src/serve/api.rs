//! The gallery's API. Every route needs `Authorization: Bearer {token}`; every write also needs
//! `Origin` to be this server's own origin, so no other site can drive it even with the token.

use super::AppState;
use crate::read::ListFilter;
use crate::{Kind, NewFile, Press, PressError, PressingId, PublishRequest, now_ms};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The largest upload body: 64 MiB of files, base64-encoded, with room for the JSON around them.
const MAX_UPLOAD_BODY: usize = 90 * 1024 * 1024;
const WAIT_FOR: Duration = Duration::from_secs(25);
const WAIT_STEP: Duration = Duration::from_millis(500);
const RECENT: usize = 8;
const AUTHOR: &str = "you (gallery)";

pub(super) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/pressings",
            get(list)
                .post(upload)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD_BODY)),
        )
        .route("/api/pressings/{id}", get(detail))
        .route("/api/pressings/{id}/restore", post(restore))
        .route("/api/pressings/{id}/delete", post(confirm_delete))
        .route("/api/pressings/{id}/keep", post(keep))
        .route("/api/pressings/{id}/undelete", post(undelete))
        .route("/api/wait", get(wait))
        .route("/api/stop", post(stop))
        .route_layer(middleware::from_fn_with_state(state, api_guard))
}

/// Compare two secrets without stopping at the first different byte.
fn secret_eq(candidate: &str, secret: &str) -> bool {
    let (a, b) = (candidate.as_bytes(), secret.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0_u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

async fn api_guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if !bearer.is_some_and(|token| secret_eq(token, &state.token)) {
        return (
            StatusCode::UNAUTHORIZED,
            "the gallery token is missing or wrong",
        )
            .into_response();
    }
    if request.method() != Method::GET && request.method() != Method::HEAD {
        let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
        if origin != Some(&*state.origin) {
            return (StatusCode::FORBIDDEN, "writes come only from the gallery").into_response();
        }
    }
    next.run(request).await
}

/// Run a store call off the async threads and turn its error into a response.
async fn blocking<T: Send + 'static>(
    press: &Arc<Press>,
    call: impl FnOnce(&Press) -> Result<T, PressError> + Send + 'static,
) -> Result<T, Box<Response>> {
    let press = press.clone();
    match tokio::task::spawn_blocking(move || call(&press)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(Box::new(error_response(error))),
        Err(join) => {
            eprintln!("pressings: an API call panicked: {join}");
            Err(Box::new(StatusCode::INTERNAL_SERVER_ERROR.into_response()))
        }
    }
}

fn error_response(error: PressError) -> Response {
    let status = match &error {
        PressError::NotFound => StatusCode::NOT_FOUND,
        PressError::Conflict { .. } | PressError::MissingBase { .. } => StatusCode::CONFLICT,
        PressError::Invalid(_)
        | PressError::TooLarge(_)
        | PressError::NotHtml
        | PressError::NotText { .. }
        | PressError::Edit(_) => StatusCode::BAD_REQUEST,
        PressError::Newer { .. }
        | PressError::NotPressings
        | PressError::Server(_)
        | PressError::Io(_)
        | PressError::Sql(_) => {
            eprintln!("pressings: {error}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": "the store failed; see the server log"})),
            )
                .into_response();
        }
    };
    (status, Json(json!({ "error": error.to_string() }))).into_response()
}

fn parse_id(text: &str) -> Option<PressingId> {
    PressingId::parse(text).ok()
}

async fn list(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let kind = match query.get("kind").map(String::as_str) {
        None | Some("") => None,
        Some(text) => match Kind::parse(text) {
            Ok(kind) => Some(kind),
            Err(e) => return error_response(e),
        },
    };
    let filter = ListFilter {
        query: query.get("q").cloned(),
        kind,
        deleted: matches!(query.get("deleted").map(String::as_str), Some("1" | "true")),
        limit: crate::read::MAX_LIST,
    };
    let result = blocking(&state.press, move |press| {
        let pressings = press.list(&filter)?;
        let recent = press.list(&ListFilter {
            limit: RECENT,
            ..ListFilter::default()
        })?;
        let counts = json!({ "all": press.count(None)?, "page": press.count(Some(Kind::Page))? });
        Ok((pressings, recent, counts))
    })
    .await;
    match result {
        Ok((pressings, recent, counts)) => {
            let recent: Vec<Value> = recent
                .iter()
                .map(|s| json!({"id": s.id, "title": s.title}))
                .collect();
            Json(json!({ "pressings": pressings, "counts": counts, "recent": recent }))
                .into_response()
        }
        Err(response) => *response,
    }
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(id) = parse_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match blocking(&state.press, move |press| press.get(&id)).await {
        Ok(detail) => Json(detail).into_response(),
        Err(response) => *response,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    title: String,
    files: Vec<UploadFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadFile {
    path: String,
    base64: String,
}

async fn upload(State(state): State<AppState>, Json(upload): Json<Upload>) -> Response {
    let mut files = Vec::with_capacity(upload.files.len());
    for file in upload.files {
        match base64::engine::general_purpose::STANDARD.decode(file.base64.as_bytes()) {
            Ok(bytes) => files.push(NewFile {
                path: file.path,
                bytes,
            }),
            Err(_) => {
                let message = format!("{} is not valid base64", file.path);
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": message })))
                    .into_response();
            }
        }
    }
    let request = PublishRequest {
        id: None,
        base_version: None,
        title: Some(upload.title),
        icon: None,
        kind: Kind::Page,
        label: String::new(),
        author: AUTHOR.to_owned(),
        files,
        remove: Vec::new(),
    };
    match blocking(&state.press, move |press| press.publish(request)).await {
        Ok(published) => Json(published).into_response(),
        Err(response) => *response,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreBody {
    version: u32,
}

async fn restore(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RestoreBody>,
) -> Response {
    let Some(id) = parse_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match blocking(&state.press, move |press| {
        press.restore(&id, body.version, AUTHOR)
    })
    .await
    {
        Ok(published) => Json(published).into_response(),
        Err(response) => *response,
    }
}

async fn change(
    state: AppState,
    id: String,
    call: fn(&Press, &PressingId) -> Result<(), PressError>,
) -> Response {
    let Some(id) = parse_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match blocking(&state.press, move |press| call(press, &id)).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(response) => *response,
    }
}

async fn confirm_delete(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    change(state, id, |press, id| press.confirm_delete(id, now_ms())).await
}

async fn keep(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    change(state, id, Press::keep).await
}

async fn undelete(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    change(state, id, Press::undelete).await
}

/// Answer when the store changes from `since`, or after 25 seconds, or when the server stops.
async fn wait(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let since: Option<i64> = query.get("since").and_then(|s| s.parse().ok());
    let started = Instant::now();
    let mut stopped = state.stop.subscribe();
    loop {
        let version = match state.watch.data_version() {
            Ok(version) => version,
            Err(e) => return error_response(e),
        };
        if Some(version) != since || started.elapsed() >= WAIT_FOR || *stopped.borrow() {
            return Json(json!({ "data_version": version })).into_response();
        }
        tokio::select! {
            () = tokio::time::sleep(WAIT_STEP) => {}
            _ = stopped.changed() => {}
        }
    }
}

async fn stop(State(state): State<AppState>) -> Response {
    let _ = state.stop.send(true);
    Json(json!({ "ok": true })).into_response()
}
