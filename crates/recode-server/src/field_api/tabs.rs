//! The browser's tabs.

use super::browsing::check_origin_allowed;
use super::chrome::fetch_chrome_targets;
use super::{FieldSession, global_browser_policy, validate_safe_url};
use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) async fn list_tabs(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let global = global_browser_policy(&state);
    let snap = state
        .field_manager
        .snapshot_with_global_policy(&state.http_client, &global)
        .await;
    Json(json!({
        "running": snap["running"],
        "active_target_id": snap["active_target_id"],
        "tabs": snap["tabs"],
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct TabManageRequest {
    action: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    target_id: String,
}

pub(crate) async fn manage_tabs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<TabManageRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let act = body.action.trim().to_ascii_lowercase();
    let global = global_browser_policy(&state);

    if act == "new" && !body.url.trim().is_empty() {
        let valid = match validate_safe_url(&body.url) {
            Ok(u) => u,
            Err(msg) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
            }
        };
        if let Err(msg) = check_origin_allowed(&state, &valid).await {
            return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
        }
    }

    if let Err(err) = state.field_manager.ensure_started(&state.http_client).await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }

    {
        let mut guard = state.field_manager.inner.lock().await;
        let Some(ref mut s) = guard.session else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "The Field browser is not started." })),
            )
                .into_response();
        };
        let res = match act.as_str() {
            "new" => open_tab(&state, s, &body).await,
            "switch" => switch_tab(&state, s, &body).await,
            "close" => close_tab(&state, s, &body).await,
            _ => Err("Unsupported tab action (use `new`, `switch`, or `close`).".to_string()),
        };
        if let Err(err) = res {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
        }
    }

    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}

async fn open_tab(
    state: &Shared,
    s: &mut FieldSession,
    body: &TabManageRequest,
) -> Result<(), String> {
    let target_url = if body.url.trim().is_empty() {
        "about:blank".to_string()
    } else {
        validate_safe_url(&body.url)?.to_string()
    };
    let created = s
        .cdp_call("Target.createTarget", json!({ "url": target_url }))
        .await?;
    let new_tid = created
        .get("targetId")
        .and_then(Value::as_str)
        .ok_or_else(|| "Chrome did not return a targetId.".to_string())?
        .to_string();
    let mut page_ws: Option<String> = None;
    for _ in 0..20 {
        if let Ok(targets) = fetch_chrome_targets(&state.http_client, s.cdp_port).await
            && let Some(hit) = targets.iter().find(|t| {
                t.get("id").and_then(Value::as_str) == Some(new_tid.as_str())
                    && t.get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .is_some()
            })
        {
            page_ws = hit
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
    let Some(ws_url) = page_ws else {
        return Err("New tab did not expose a WebSocket target.".to_string());
    };
    s.switch_ws_to_target(&new_tid, &ws_url).await?;
    if target_url != "about:blank" {
        s.wait_for_page_ready(3000).await;
    }
    s.last_extract = None;
    s.refresh_state().await
}

async fn switch_tab(
    state: &Shared,
    s: &mut FieldSession,
    body: &TabManageRequest,
) -> Result<(), String> {
    let tid = body.target_id.trim();
    if tid.is_empty() {
        return Err("Missing `target_id` for tab switch.".to_string());
    }
    let targets = fetch_chrome_targets(&state.http_client, s.cdp_port).await?;
    let Some(ws_url) = targets
        .iter()
        .find(|t| t.get("id").and_then(Value::as_str) == Some(tid))
        .and_then(|t| t.get("webSocketDebuggerUrl").and_then(Value::as_str))
        .map(ToString::to_string)
    else {
        return Err("Requested browser tab was not found.".to_string());
    };
    s.switch_ws_to_target(tid, &ws_url).await?;
    s.last_extract = None;
    s.refresh_state().await
}

async fn close_tab(
    state: &Shared,
    s: &mut FieldSession,
    body: &TabManageRequest,
) -> Result<(), String> {
    let close_tid = if body.target_id.trim().is_empty() {
        s.active_target_id.clone()
    } else {
        body.target_id.trim().to_string()
    };
    let targets = fetch_chrome_targets(&state.http_client, s.cdp_port).await?;
    let page_targets: Vec<Value> = targets
        .into_iter()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
        .collect();
    if page_targets.len() <= 1 {
        return Err("Cannot close the last remaining browser tab.".to_string());
    }
    if close_tid == s.active_target_id {
        let next_hit = page_targets
            .iter()
            .find(|t| t.get("id").and_then(Value::as_str) != Some(close_tid.as_str()))
            .ok_or_else(|| "No replacement browser tab found.".to_string())?;
        let next_tid = next_hit
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let next_ws = next_hit
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| "Replacement tab missing debugger URL.".to_string())?
            .to_string();
        s.switch_ws_to_target(&next_tid, &next_ws).await?;
    }
    let _ = s
        .cdp_call("Target.closeTarget", json!({ "targetId": close_tid }))
        .await;
    s.last_extract = None;
    s.refresh_state().await
}
