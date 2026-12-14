//! Bots Cloud & Release Controller HTTP endpoints.
//!
//! Exposes release history, 1-tap phone promote/rollback actions, push notification logs, and
//! host cloud capability probes (`orbd`, `vercel`, allowed remote origins).

use crate::bots_api::{self, blocking, guard, parse, read_allowed};
use crate::bots_config_api;
use crate::{Shared, json_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_bots::commands;
use recode_bots::store::{bots, notifications, releases};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/bots/status", get(bots_api::status))
        .route("/api/bots/cloud/status", get(cloud_status))
        .route("/api/bots", get(bots_api::list).post(bots_api::create))
        .route("/api/bots/inbox", get(bots_api::list_inbox))
        .route("/api/bots/inbox/{item}/answer", post(bots_api::answer))
        .route(
            "/api/bots/webhook/{trigger}",
            post(bots_config_api::webhook),
        )
        .route(
            "/api/bots/{id}",
            get(bots_api::get_bot).post(bots_api::update),
        )
        .route(
            "/api/bots/{id}/events",
            get(bots_api::list_events).post(bots_api::send_message),
        )
        .route("/api/bots/{id}/work", get(bots_api::work))
        .route(
            "/api/bots/{id}/artifacts/{artifact}",
            get(bots_api::artifact),
        )
        .route(
            "/api/bots/{id}/tasks/{task}/cancel",
            post(bots_api::cancel_task),
        )
        .route(
            "/api/bots/{id}/memory",
            get(bots_config_api::list_memory).post(bots_config_api::add_memory),
        )
        .route(
            "/api/bots/{id}/memory/export",
            get(bots_config_api::export_memory),
        )
        .route(
            "/api/bots/{id}/memory/{mem}",
            post(bots_config_api::change_memory),
        )
        .route(
            "/api/bots/{id}/memory/{mem}/sources",
            get(bots_config_api::memory_sources),
        )
        .route(
            "/api/bots/{id}/automation",
            get(bots_config_api::list_automation),
        )
        .route(
            "/api/bots/{id}/schedules",
            post(bots_config_api::add_schedule),
        )
        .route(
            "/api/bots/{id}/schedules/{sched}",
            post(bots_config_api::change_schedule),
        )
        .route(
            "/api/bots/{id}/triggers",
            post(bots_config_api::add_trigger),
        )
        .route(
            "/api/bots/{id}/triggers/{trig}",
            post(bots_config_api::change_trigger),
        )
        .route("/api/bots/{id}/releases", get(list_releases))
        .route(
            "/api/bots/{id}/releases/{rel}/promote",
            post(promote_release),
        )
        .route(
            "/api/bots/{id}/releases/{rel}/rollback",
            post(rollback_release),
        )
        .route("/api/bots/{id}/notifications", get(list_notifications))
}

fn detect_orbd_home() -> Option<PathBuf> {
    if let Some(env_home) = std::env::var_os("ORBD_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(env_home);
        if p.join("host.db").is_file() {
            return Some(p);
        }
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(home).join(".orbd");
        if p.join("host.db").is_file() {
            return Some(p);
        }
    }
    None
}

async fn cloud_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    guard!(read_allowed(&state, &headers));
    let orbd_bin = state
        .config
        .executable
        .parent()
        .map(|d| d.join("orbd"))
        .filter(|p| p.is_file())
        .or_else(|| which::which("orbd").ok());
    let orbd_home = detect_orbd_home();
    let vercel_available = which::which("vercel").is_ok();
    let allowed_origins = state.cloud_access.allowed_origins.clone();
    let orbd_ready = orbd_bin.is_some() && orbd_home.is_some();
    if state.bots.is_none() {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "bots_enabled": false,
                "orbd_available": orbd_bin.is_some(),
                "orbd_ready": orbd_ready,
                "orbd_home": orbd_home.map(|p| p.display().to_string()),
                "vercel_available": vercel_available,
                "allowed_origins": allowed_origins,
                "active_releases": 0,
                "pending_notifications": 0,
            }),
        );
    }
    blocking(&state, move |conn| {
        let active_releases = releases::count_active(conn)?;
        let pending_notifications = notifications::count_pending(conn)?;
        Ok(json!({
            "bots_enabled": true,
            "orbd_available": orbd_bin.is_some(),
            "orbd_ready": orbd_ready,
            "orbd_home": orbd_home.map(|p| p.display().to_string()),
            "vercel_available": vercel_available,
            "allowed_origins": allowed_origins,
            "active_releases": active_releases,
            "pending_notifications": pending_notifications,
        }))
    })
    .await
}

async fn list_releases(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        Ok(json!({"releases": releases::list(conn, &id)?}))
    })
    .await
}

async fn promote_release(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, rel)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    let _: serde_json::Value = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        commands::promote_release(conn, &id, &rel)
    })
    .await
}

#[derive(Deserialize, Default)]
struct RollbackBody {
    #[serde(default)]
    reason: String,
}

async fn rollback_release(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, rel)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    let req: RollbackBody = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        commands::rollback_release(conn, &id, &rel, &req.reason)
    })
    .await
}

async fn list_notifications(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        Ok(json!({"notifications": notifications::list_recent(conn, &id, 50)?}))
    })
    .await
}
