//! Bots Cloud & Release Controller HTTP endpoints.
//!
//! Exposes release history, 1-tap phone promote/rollback actions, push notification logs, and
//! host cloud capability probes (`orbd`, `vercel`, allowed remote origins).

use crate::bots_api::{self, blocking, guard, parse, read_allowed};
use crate::bots_assets;
use crate::bots_config_api;
use crate::{Shared, json_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{any, delete, get, post};
use recode_bots::commands;
use recode_bots::store::{bots, boxes, notifications, portals, releases};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

#[path = "app_creator_api.rs"]
pub(crate) mod app_creator_api;
#[path = "boxes_api.rs"]
pub(crate) mod boxes_api;
#[path = "cloud_alerts_api.rs"]
pub(crate) mod cloud_alerts_api;
#[path = "cloud_projects_api.rs"]
pub(crate) mod cloud_projects_api;
#[path = "multiplayer_api.rs"]
pub(crate) mod multiplayer_api;
#[path = "orb_fleet_api.rs"]
pub(crate) mod orb_fleet_api;
#[path = "portal_proxy.rs"]
pub(crate) mod portal_proxy;
#[path = "portal_session.rs"]
pub(crate) mod portal_session;
#[path = "puck_api.rs"]
pub(crate) mod puck_api;
#[path = "satellites_api.rs"]
pub(crate) mod satellites_api;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/bots-cloud.js", get(bots_assets::bots_cloud_js))
        .route("/portal-overlay.js", get(bots_assets::portal_overlay_js))
        .route("/mobile.css", get(bots_assets::mobile_css))
        .route("/mobile.js", get(bots_assets::mobile_js))
        .route("/rebot-home.css", get(bots_assets::rebot_home_css))
        .route("/rebot-home.js", get(bots_assets::rebot_home_js))
        .route("/agent-ready.css", get(bots_assets::agent_ready_css))
        .route("/agent-ready.js", get(bots_assets::agent_ready_js))
        .route("/cloud-onboard.js", get(bots_assets::cloud_onboard_js))
        .route("/portal/{id}", any(portal_proxy::proxy_portal_root))
        .route("/portal/{id}/", any(portal_proxy::proxy_portal_root))
        .route("/portal/{id}/{*rest}", any(portal_proxy::proxy_portal_path))
        .route("/box/{slug}", any(portal_proxy::proxy_box_root))
        .route("/box/{slug}/", any(portal_proxy::proxy_box_root))
        .route("/box/{slug}/{*rest}", any(portal_proxy::proxy_box_path))
        .route("/api/bots/status", get(bots_api::status))
        .route("/api/bots/cloud/status", get(cloud_status))
        .route("/api/bots/cloud/home", get(puck_api::cloud_home))
        .route("/api/bots/cloud/rebot", post(puck_api::puck_command))
        .route("/api/bots/cloud/puck", post(puck_api::puck_command))
        .route(
            "/api/bots/cloud/ensure-bot",
            post(puck_api::ensure_default_bot),
        )
        .route(
            "/api/bots/cloud/projects",
            get(cloud_projects_api::list_projects).post(cloud_projects_api::add_project),
        )
        .route(
            "/api/bots/cloud/projects/{bot_id}/activate",
            post(cloud_projects_api::activate_project),
        )
        .route(
            "/api/bots/cloud/alerts",
            get(cloud_alerts_api::get_alerts).post(cloud_alerts_api::save_alerts),
        )
        .route(
            "/api/bots/cloud/alerts/test",
            post(cloud_alerts_api::test_alerts),
        )
        .route("/api/bots/cloud/ports", get(portal_proxy::discover_ports))
        .route("/api/bots/cloud/boxes", get(boxes_api::list_all_boxes))
        .route(
            "/api/bots/cloud/boxes/{slug}",
            delete(boxes_api::delete_box),
        )
        .route(
            "/api/bots/cloud/boxes/{slug}/start",
            post(boxes_api::start_box),
        )
        .route(
            "/api/bots/cloud/boxes/{slug}/stop",
            post(boxes_api::stop_box),
        )
        .route(
            "/api/bots/cloud/boxes/{slug}/restart",
            post(boxes_api::restart_box),
        )
        .route(
            "/api/bots/cloud/boxes/{slug}/health",
            post(boxes_api::check_box_health),
        )
        .route(
            "/api/bots/cloud/boxes/{slug}/logs",
            get(boxes_api::get_box_logs),
        )
        .route(
            "/api/bots/cloud/boxes/{slug}/edit",
            post(boxes_api::edit_box),
        )
        .route(
            "/api/bots/cloud/satellites",
            get(satellites_api::list_satellites),
        )
        .route(
            "/api/bots/cloud/satellites/token",
            post(satellites_api::mint_satellite_token),
        )
        .route(
            "/api/bots/cloud/satellites/{runner}/revoke",
            post(satellites_api::revoke_satellite),
        )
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
        .route(
            "/api/bots/{id}/portals",
            get(portal_proxy::list_portals).post(portal_proxy::create_portal),
        )
        .route(
            "/api/bots/{id}/portals/{portal_id}/stop",
            post(portal_proxy::stop_portal),
        )
        .route(
            "/api/bots/{id}/portals/{portal_id}",
            delete(portal_proxy::delete_portal),
        )
        .route(
            "/api/bots/{id}/portal-feedback",
            post(portal_proxy::submit_portal_feedback),
        )
        .route(
            "/api/bots/{id}/boxes",
            get(boxes_api::list_bot_boxes).post(boxes_api::create_box),
        )
        .merge(orb_fleet_api::routes())
        .merge(multiplayer_api::routes())
        .merge(app_creator_api::routes())
}

pub(crate) fn detect_orbd_home() -> Option<PathBuf> {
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
        let active_portals = portals::count_active(conn)?;
        let running_boxes = boxes::count_running(conn)?;
        Ok(json!({
            "bots_enabled": true,
            "orbd_available": orbd_bin.is_some(),
            "orbd_ready": orbd_ready,
            "orbd_home": orbd_home.map(|p| p.display().to_string()),
            "vercel_available": vercel_available,
            "allowed_origins": allowed_origins,
            "active_releases": active_releases,
            "pending_notifications": pending_notifications,
            "active_portals": active_portals,
            "running_boxes": running_boxes,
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
