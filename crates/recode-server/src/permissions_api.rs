//! Live session permission tier & browser safety policy API.

use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

/// Valid permission gate modes mirroring `recode --gate`.
pub(crate) fn valid_gate_mode(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ask" | "guarded" => Some("ask"),
        "workspace" | "auto" | "project" => Some("workspace"),
        "free" | "full" | "unrestricted" => Some("free"),
        _ => None,
    }
}

/// Valid browser action permission policies for Recode Aside.
pub(crate) fn valid_browser_policy(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ask" => Some("ask"),
        "allow_read" | "read" => Some("allow_read"),
        "allow_all" | "full" | "allow" => Some("allow_all"),
        "deny" | "off" => Some("deny"),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PermissionState {
    pub(crate) gate_mode: String,
    pub(crate) browser_policy: String,
    pub(crate) full_access_confirmed: bool,
}

impl PermissionState {
    pub(crate) fn from_intro_gate(gate: &str) -> Self {
        let resolved = valid_gate_mode(gate).unwrap_or("ask").to_string();
        let full = resolved == "free";
        Self {
            gate_mode: resolved,
            browser_policy: if full {
                "allow_all".to_string()
            } else {
                "ask".to_string()
            },
            full_access_confirmed: full,
        }
    }
}

fn gate_label_and_desc(mode: &str) -> (&'static str, &'static str) {
    match mode {
        "workspace" => (
            "Workspace Auto",
            "Edit files inside this workspace automatically; still confirms risky shell commands.",
        ),
        "free" => (
            "Full Access",
            "Unrestricted file edits, terminal commands, and full-access CLI execution.",
        ),
        _ => (
            "Guarded · Ask",
            "Ask for confirmation before applying file edits, commands, or web actions.",
        ),
    }
}

fn available_modes_json() -> serde_json::Value {
    json!([
        {
            "id": "ask",
            "label": "Guarded (Ask)",
            "description": "Confirm before every file change, command, or web mutation."
        },
        {
            "id": "workspace",
            "label": "Workspace Auto",
            "description": "Allow edits within the active project directory automatically."
        },
        {
            "id": "free",
            "label": "Full Access",
            "description": "Run tools, shell commands, and CLI helpers without permission prompts."
        }
    ])
}

fn permission_payload(perm: &PermissionState, restarted: bool) -> serde_json::Value {
    let (label, description) = gate_label_and_desc(&perm.gate_mode);
    json!({
        "gate_mode": perm.gate_mode,
        "label": label,
        "description": description,
        "browser_policy": perm.browser_policy,
        "full_access_confirmed": perm.full_access_confirmed,
        "restarted": restarted,
        "available_modes": available_modes_json(),
    })
}

pub(crate) async fn get_permissions(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let snapshot = match state.permission_state.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Permission state lock failed." })),
            )
                .into_response();
        }
    };
    Json(permission_payload(&snapshot, false)).into_response()
}

#[derive(Deserialize)]
pub(crate) struct UpdatePermissionRequest {
    gate_mode: Option<String>,
    browser_policy: Option<String>,
    #[serde(default)]
    confirm_full_access: bool,
}

pub(crate) async fn set_permissions(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<UpdatePermissionRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let requested_gate = match body.gate_mode.as_deref() {
        Some(raw) => match valid_gate_mode(raw) {
            Some(norm) => Some(norm),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Unsupported gate_mode (use `ask`, `workspace`, or `free`)." })),
                )
                    .into_response();
            }
        },
        None => None,
    };

    if requested_gate == Some("free") && !body.confirm_full_access {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "Full Access requires explicit confirmation (`confirm_full_access: true`)."
            })),
        )
            .into_response();
    }

    let requested_browser = match body.browser_policy.as_deref() {
        Some(raw) => match valid_browser_policy(raw) {
            Some(norm) => Some(norm),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Unsupported browser_policy (use `ask`, `allow_read`, `allow_all`, or `deny`)." })),
                )
                    .into_response();
            }
        },
        None => None,
    };

    let (snapshot, gate_changed) = match state.permission_state.lock() {
        Ok(mut guard) => {
            let mut changed = false;
            if let Some(gate) = requested_gate {
                if guard.gate_mode != gate {
                    guard.gate_mode = gate.to_string();
                    changed = true;
                }
                guard.full_access_confirmed = gate == "free";
                if requested_browser.is_none() && gate == "free" {
                    guard.browser_policy = "allow_all".to_string();
                } else if requested_browser.is_none() && gate == "ask" {
                    guard.browser_policy = "ask".to_string();
                }
            }
            if let Some(policy) = requested_browser {
                guard.browser_policy = policy.to_string();
            }
            (guard.clone(), changed)
        }
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Permission state lock failed." })),
            )
                .into_response();
        }
    };

    let mut restarted = false;
    if gate_changed && let Some(manager) = state.live_manager.as_ref() {
        if let Err(err) = manager
            .switch_gate_mode(&state, snapshot.gate_mode.clone())
            .await
        {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err })),
            )
                .into_response();
        }
        restarted = true;
    }

    Json(permission_payload(&snapshot, restarted)).into_response()
}
