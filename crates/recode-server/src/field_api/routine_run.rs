//! Running a saved routine.

use super::actions::{execute_session_action, routine_step_to_action_req};
use super::browsing::check_origin_allowed;
use super::routines::RoutineIdRequest;
use super::webmcp::execute_webmcp_inner;
use super::{global_browser_policy, routines, validate_safe_url};
use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) async fn run_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<RoutineIdRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let routine = match routines::find(&state, &body.id) {
        Ok(routine) => routine,
        Err(refusal) => return refusal.answer(&state),
    };
    if let Err(err) = state.field_manager.ensure_started(&state.http_client).await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    let mut logs = Vec::new();
    let mut paused_for_human = false;

    for step in &routine.steps {
        let act = step.action.trim().to_ascii_lowercase();
        match act.as_str() {
            "navigate" => {
                let valid = match validate_safe_url(&step.target) {
                    Ok(u) => u,
                    Err(e) => {
                        return (StatusCode::BAD_REQUEST, Json(json!({ "error": e })))
                            .into_response();
                    }
                };
                if let Err(msg) = check_origin_allowed(&state, &valid).await {
                    return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
                }
                let mut guard = state.field_manager.inner.lock().await;
                if let Some(ref mut s) = guard.session {
                    s.last_extract = None;
                    let _ = s
                        .cdp_call("Page.navigate", json!({ "url": valid.as_str() }))
                        .await;
                    s.wait_for_page_ready(3000).await;
                    let _ = s.refresh_state().await;
                    logs.push(json!({ "action": "navigate", "url": s.url, "title": s.title }));
                    if s.control_mode == "needs_human" {
                        paused_for_human = true;
                        break;
                    }
                }
            }
            "webmcp_call" => {
                match execute_webmcp_inner(&state, &step.target, &step.args, body.approved).await {
                    Ok(res) => logs.push(
                        json!({ "action": "webmcp_call", "tool": step.target, "result": res }),
                    ),
                    Err((code, err)) => {
                        return (code, Json(json!({ "error": err }))).into_response();
                    }
                }
            }
            "snapshot" | "click_ref" | "click" | "double_click" | "hover" | "fill" | "select"
            | "press" | "scroll" | "wait_for" | "extract" | "type" => {
                let req = routine_step_to_action_req(step);
                let mut guard = state.field_manager.inner.lock().await;
                if let Some(ref mut s) = guard.session {
                    if let Err(err) = execute_session_action(s, &req).await {
                        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err })))
                            .into_response();
                    }
                    logs.push(json!({ "action": act, "url": s.url, "title": s.title }));
                    if s.control_mode == "needs_human" {
                        paused_for_human = true;
                        break;
                    }
                }
            }
            other => {
                logs.push(json!({ "action": other, "skipped": true }));
            }
        }
    }

    let global = global_browser_policy(&state);
    let mut snap = state
        .field_manager
        .snapshot_with_global_policy(&state.http_client, &global)
        .await;
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("routine_logs".to_string(), Value::Array(logs));
        obj.insert(
            "paused_for_human".to_string(),
            Value::Bool(paused_for_human),
        );
    }
    Json(snap).into_response()
}
