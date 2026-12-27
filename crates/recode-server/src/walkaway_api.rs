//! Authenticated HTTP + coalesced SSE API and static UI assets for Recodeing Walk Away.

use super::exec::FixtureConfig;
use super::git::FinishLineRequest;
use super::handle::LaunchWalkAwayRequest;
use crate::{CachedAsset, Shared, api_authenticated, asset_cached, json_response, status_response};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::Stream;
use recode_core::walkaway::{OverrideScope, RunEvent, WALKAWAY_CONTRACT};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

static WALKAWAY_CSS: CachedAsset =
    CachedAsset::new("walkaway.css", include_bytes!("../ui/walkaway.css"));
static WALKAWAY_JS: CachedAsset =
    CachedAsset::new("walkaway.js", include_bytes!("../ui/walkaway.js"));
static WALKAWAY_APP_JS: CachedAsset =
    CachedAsset::new("walkaway-app.js", include_bytes!("../ui/walkaway-app.js"));
static WALKAWAY_DRAWER_JS: CachedAsset = CachedAsset::new(
    "walkaway-drawer.js",
    include_bytes!("../ui/walkaway-drawer.js"),
);
static WALKAWAY_PROOF_JS: CachedAsset = CachedAsset::new(
    "walkaway-proof.js",
    include_bytes!("../ui/walkaway-proof.js"),
);

/// Build the complete Walk Away router (REST endpoints, coalesced SSE stream, and UI assets).
pub(crate) fn router() -> Router<Arc<Shared>> {
    Router::new()
        .route("/walkaway.css", get(walkaway_css))
        .route("/walkaway.js", get(walkaway_js))
        .route("/walkaway-app.js", get(walkaway_app_js))
        .route("/walkaway-drawer.js", get(walkaway_drawer_js))
        .route("/walkaway-proof.js", get(walkaway_proof_js))
        .route("/api/providers/detect", get(detect_providers))
        .route("/api/providers/detect/refresh", post(refresh_providers))
        .route("/api/walkaway/runs", get(list_runs))
        .route("/api/walkaway/launch", post(launch_walkaway))
        .route("/api/walkaway/stream", get(stream_events))
        .route("/api/walkaway/runs/{id}", get(get_run).delete(delete_run))
        .route("/api/walkaway/runs/{id}/resume", post(resume_run))
        .route("/api/walkaway/runs/{id}/override", post(apply_override))
        .route("/api/walkaway/runs/{id}/audit", get(get_audit))
        .route("/api/walkaway/runs/{id}/diff", get(get_diff))
        .route("/api/walkaway/runs/{id}/finish", post(finish_run))
        .route("/api/walkaway/runs/{id}/pick-winner", post(pick_winner))
        .route("/api/walkaway/runs/{id}/proof-card", get(get_proof_card))
        .route(
            "/api/walkaway/runs/{id}/proof-card.png",
            get(get_proof_card_png),
        )
        .route(
            "/api/walkaway/runs/{id}/proof-card.html",
            get(get_proof_card_html),
        )
}

async fn walkaway_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &WALKAWAY_CSS)
}

async fn walkaway_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WALKAWAY_JS,
    )
}

async fn walkaway_app_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WALKAWAY_APP_JS,
    )
}

async fn walkaway_drawer_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WALKAWAY_DRAWER_JS,
    )
}

async fn walkaway_proof_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &WALKAWAY_PROOF_JS,
    )
}

async fn detect_providers(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let mgr = state.walkaway_manager.clone();
    match tokio::task::spawn_blocking(move || mgr.detect_providers(false)).await {
        Ok(report) => json_response(&state, StatusCode::OK, json!(report)),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        ),
    }
}

async fn refresh_providers(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let mgr = state.walkaway_manager.clone();
    match tokio::task::spawn_blocking(move || mgr.detect_providers(true)).await {
        Ok(report) => json_response(&state, StatusCode::OK, json!(report)),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        ),
    }
}

async fn list_runs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    axum::extract::Query(filter): axum::extract::Query<crate::ProjectFilter>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let runs = state.walkaway_manager.runs_for(
        filter
            .current_project
            .then(|| state.current_project())
            .as_deref(),
    );
    json_response(
        &state,
        StatusCode::OK,
        json!({ "contract": WALKAWAY_CONTRACT, "runs": runs }),
    )
}

async fn launch_walkaway(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let req: LaunchWalkAwayRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid launch payload: {e}") }),
            );
        }
    };
    let project = state.current_project();
    match state.walkaway_manager.launch(&project, req).await {
        Ok(runs) => json_response(
            &state,
            StatusCode::CREATED,
            json!({ "contract": WALKAWAY_CONTRACT, "runs": runs }),
        ),
        Err(err) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
    }
}

async fn get_run(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    match state.walkaway_manager.get_run(&id) {
        Some(detail) => json_response(&state, StatusCode::OK, json!(detail)),
        None => json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "run not found" }),
        ),
    }
}

async fn delete_run(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let mgr = state.walkaway_manager.clone();
    let id_for_task = id.clone();
    match tokio::task::spawn_blocking(move || mgr.archive_and_prune(&id_for_task)).await {
        Ok(Ok(true)) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "archived": id }),
        ),
        Ok(Ok(false)) => json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "run not found" }),
        ),
        Ok(Err(err)) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        ),
    }
}

#[derive(Deserialize)]
struct ResumeRunRequest {
    #[serde(default)]
    new_cap_micro_usd: Option<u64>,
    #[serde(default)]
    new_cap_usd: Option<f64>,
    #[serde(default)]
    bump_delta_micro_usd: Option<u64>,
    #[serde(default)]
    bump_delta_usd: Option<f64>,
    #[serde(default)]
    fixture: Option<FixtureConfig>,
}

async fn resume_run(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let req: ResumeRunRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid resume payload: {e}") }),
            );
        }
    };

    let current_cap = state
        .walkaway_manager
        .get_run(&id)
        .map(|d| d.run.fuse.cap_micro_usd)
        .unwrap_or(0);

    let new_cap = req
        .new_cap_micro_usd
        .or_else(|| {
            req.new_cap_usd
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| (v * 1_000_000.0).round() as u64)
        })
        .or_else(|| {
            req.bump_delta_micro_usd
                .map(|d| current_cap.saturating_add(d))
        })
        .or_else(|| {
            req.bump_delta_usd
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| current_cap.saturating_add((v * 1_000_000.0).round() as u64))
        })
        .unwrap_or(0);

    match state
        .walkaway_manager
        .bump_cap_and_resume(&id, new_cap, req.fixture)
        .await
    {
        Ok(run) => json_response(&state, StatusCode::OK, json!({ "run": run })),
        Err(err) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
    }
}

#[derive(Deserialize)]
struct OverrideRequest {
    #[serde(default = "default_orbd")]
    source: String,
    target: String,
    scope: String,
}

fn default_orbd() -> String {
    "orbd".to_string()
}

async fn apply_override(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let req: OverrideRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid override payload: {e}") }),
            );
        }
    };
    let Some(scope) = OverrideScope::parse(&req.scope) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "scope must be `allow_once` or `allow_for_run`" }),
        );
    };
    match state
        .walkaway_manager
        .apply_override(&id, &req.source, &req.target, scope)
    {
        Ok(run) => json_response(&state, StatusCode::OK, json!({ "run": run })),
        Err(err) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    #[serde(default)]
    verdict: Option<String>,
}

async fn get_audit(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<AuditQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    match state
        .walkaway_manager
        .get_audit(&id, query.verdict.as_deref())
    {
        Some(entries) => json_response(&state, StatusCode::OK, json!({ "entries": entries })),
        None => json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "run not found" }),
        ),
    }
}

async fn get_diff(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let mgr = state.walkaway_manager.clone();
    match tokio::task::spawn_blocking(move || mgr.get_diff(&id)).await {
        Ok(Ok(diff)) => json_response(&state, StatusCode::OK, json!(diff)),
        Ok(Err(err)) => json_response(&state, StatusCode::NOT_FOUND, json!({ "error": err })),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        ),
    }
}

async fn finish_run(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let req: FinishLineRequest = if body.is_empty() {
        FinishLineRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("invalid finish request: {e}") }),
                );
            }
        }
    };
    let mgr = state.walkaway_manager.clone();
    match tokio::task::spawn_blocking(move || mgr.finish_run(&id, &req)).await {
        Ok(Ok(res)) => json_response(&state, StatusCode::OK, json!(res)),
        Ok(Err(err)) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        ),
    }
}

async fn pick_winner(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let mgr = state.walkaway_manager.clone();
    match tokio::task::spawn_blocking(move || mgr.pick_race_winner(&id)).await {
        Ok(Ok(run)) => json_response(&state, StatusCode::OK, json!({ "run": run })),
        Ok(Err(err)) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": err })),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        ),
    }
}

async fn get_proof_card(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    match state.walkaway_manager.get_proof_card(&id) {
        Some(card) => json_response(&state, StatusCode::OK, json!(card)),
        None => json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "proof card not ready" }),
        ),
    }
}

async fn get_proof_card_png(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    match state.walkaway_manager.render_proof_png(&id) {
        Ok(png) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/png")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(png))
            .unwrap_or_else(|_| status_response(&state, StatusCode::INTERNAL_SERVER_ERROR)),
        Err(err) => json_response(&state, StatusCode::NOT_FOUND, json!({ "error": err })),
    }
}

async fn get_proof_card_html(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    match state.walkaway_manager.render_proof_html(&id) {
        Ok(html) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(
                header::CONTENT_SECURITY_POLICY,
                "sandbox allow-popups; default-src 'none'; style-src 'unsafe-inline'; img-src data:",
            )
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(html))
            .unwrap_or_else(|_| status_response(&state, StatusCode::INTERNAL_SERVER_ERROR)),
        Err(err) => json_response(&state, StatusCode::NOT_FOUND, json!({ "error": err })),
    }
}

/// P4 frame-paced coalesced SSE stream (25ms batch window): merges rapid `OutputChunk` &
/// `SpendTick` bursts while guaranteeing every state/fuse/egress/proof event is delivered intact.
async fn stream_events(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let rx = state.walkaway_manager.subscribe();
    let stream = coalesced_event_stream(rx);
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

fn coalesced_event_stream(
    mut rx: tokio::sync::broadcast::Receiver<RunEvent>,
) -> impl Stream<Item = Result<Event, Infallible>> {
    let (tx, out_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(128);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(25));
        let mut critical: Vec<RunEvent> = Vec::new();
        let mut latest_spend: HashMap<String, RunEvent> = HashMap::new();
        let mut output_batch: Vec<RunEvent> = Vec::new();
        let mut lagged_notice = false;

        loop {
            tokio::select! {
                recv = rx.recv() => {
                    match recv {
                        Ok(ev) => match &ev {
                            RunEvent::SpendTick { run_id, .. } => {
                                latest_spend.insert(run_id.clone(), ev);
                            }
                            RunEvent::OutputChunk { .. } => {
                                if output_batch.len() < 120 {
                                    output_batch.push(ev);
                                }
                            }
                            _ => critical.push(ev),
                        },
                        Err(RecvError::Lagged(_)) => {
                            lagged_notice = true;
                        }
                        Err(RecvError::Closed) => break,
                    }
                }
                _ = ticker.tick() => {
                    if critical.is_empty() && latest_spend.is_empty() && output_batch.is_empty() && !lagged_notice {
                        continue;
                    }
                    let mut frame = Vec::with_capacity(
                        critical.len() + latest_spend.len() + output_batch.len()
                    );
                    frame.append(&mut critical);
                    for (_, ev) in latest_spend.drain() {
                        frame.push(ev);
                    }
                    frame.append(&mut output_batch);
                    let payload = json!({
                        "contract": WALKAWAY_CONTRACT,
                        "resync": lagged_notice,
                        "events": frame,
                    })
                    .to_string();
                    lagged_notice = false;
                    if tx.send(Ok(Event::default().event("batch").data(payload))).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    futures_util::stream::unfold(out_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
}
