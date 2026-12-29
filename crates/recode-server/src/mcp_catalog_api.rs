//! 1-Click MCP Integrations Catalog HTTP API (`/api/mcp/catalog`, `/api/mcp/install`,
//! `/api/mcp/toggle`, `/api/mcp/remove`).
//!
//! Writes personal MCP server definitions into `settings.json` with `${VAR}` placeholders while
//! keeping raw API tokens inside the owner-only (`0600`) `mcp-secrets.json` lockbox. Secret values
//! are never returned over HTTP.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_core::paths::Dirs;
use recode_ext::{mcp_catalog, settings};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Debug, Deserialize)]
struct InstallReq {
    preset: String,
    #[serde(default)]
    secret: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ToggleReq {
    name: String,
    disabled: bool,
}

#[derive(Debug, Deserialize)]
struct RemoveReq {
    name: String,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/mcp/catalog", get(get_catalog))
        .route("/api/mcp/install", post(post_install))
        .route("/api/mcp/toggle", post(post_toggle))
        .route("/api/mcp/remove", post(post_remove))
}

fn resolve_dirs(state: &Shared) -> Result<Dirs, String> {
    if let Some(d) = state.dirs_override.clone() {
        return Ok(d);
    }
    Dirs::from_env().map_err(|e| format!("could not resolve Recode settings directory: {e}"))
}

fn build_catalog_json(dirs: &Dirs) -> Value {
    let user_settings = settings::load(dirs, None, None)
        .map(|s| s.merged_untrusted().clone())
        .unwrap_or_default();
    let secrets = mcp_catalog::load_mcp_secrets(&dirs.data);
    let presets = mcp_catalog::presets();
    let preset_ids: BTreeSet<&str> = presets.iter().map(|p| p.id).collect();

    let preset_rows: Vec<Value> = presets
        .into_iter()
        .map(|p| {
            let entry = user_settings.mcp.servers.get(p.id);
            let secret_configured = p.secret_env.is_none_or(|key| {
                secrets.contains_key(key)
                    || std::env::var(key)
                        .ok()
                        .is_some_and(|v| !v.trim().is_empty())
            });
            json!({
                "id": p.id,
                "title": p.title,
                "icon": p.icon,
                "category": p.category,
                "description": p.description,
                "setup_hint": entry.and_then(|s| mcp_catalog::setup_hint(p.id, Some(s))),
                "secret_env": p.secret_env,
                "secret_hint": p.secret_hint,
                "secret_configured": secret_configured,
                "installed": entry.is_some(),
                "disabled": entry.is_some_and(|s| s.disabled),
            })
        })
        .collect();

    let custom_rows: Vec<Value> = user_settings
        .mcp
        .servers
        .iter()
        .filter(|(name, _)| !preset_ids.contains(name.as_str()))
        .map(|(name, srv)| {
            let transport = if srv.url.is_some() { "http" } else { "stdio" };
            json!({
                "name": name,
                "disabled": srv.disabled,
                "transport": transport,
            })
        })
        .collect();

    let active_count = preset_rows
        .iter()
        .filter(|r| r["installed"] == true && r["disabled"] == false && r["setup_hint"].is_null())
        .count()
        + custom_rows
            .iter()
            .filter(|r| r["disabled"] == false)
            .count();

    json!({
        "active_count": active_count,
        "presets": preset_rows,
        "custom_servers": custom_rows,
    })
}

async fn get_catalog(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let dirs = match resolve_dirs(&state) {
        Ok(d) => d,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": msg }),
            );
        }
    };
    let payload = tokio::task::spawn_blocking(move || build_catalog_json(&dirs))
        .await
        .unwrap_or_else(|_| json!({ "error": "catalog worker panicked" }));
    json_response(&state, StatusCode::OK, payload)
}

async fn post_install(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "payload too large" }),
        );
    }
    let req: InstallReq = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid JSON: {e}") }),
            );
        }
    };
    let dirs = match resolve_dirs(&state) {
        Ok(d) => d,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": msg }),
            );
        }
    };
    let res = tokio::task::spawn_blocking(move || {
        mcp_catalog::install_preset(&dirs, &req.preset, req.secret.as_deref())?;
        Ok::<Value, String>(build_catalog_json(&dirs))
    })
    .await
    .unwrap_or_else(|_| Err("install worker panicked".to_owned()));

    match res {
        Ok(catalog) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "catalog": catalog }),
        ),
        Err(msg) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg })),
    }
}

async fn post_toggle(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "payload too large" }),
        );
    }
    let req: ToggleReq = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid JSON: {e}") }),
            );
        }
    };
    let dirs = match resolve_dirs(&state) {
        Ok(d) => d,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": msg }),
            );
        }
    };
    let res = tokio::task::spawn_blocking(move || {
        mcp_catalog::set_server_disabled(&dirs, &req.name, req.disabled)?;
        Ok::<Value, String>(build_catalog_json(&dirs))
    })
    .await
    .unwrap_or_else(|_| Err("toggle worker panicked".to_owned()));

    match res {
        Ok(catalog) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "catalog": catalog }),
        ),
        Err(msg) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg })),
    }
}

async fn post_remove(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "payload too large" }),
        );
    }
    let req: RemoveReq = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid JSON: {e}") }),
            );
        }
    };
    let dirs = match resolve_dirs(&state) {
        Ok(d) => d,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": msg }),
            );
        }
    };
    let res = tokio::task::spawn_blocking(move || {
        mcp_catalog::remove_personal_server(&dirs, &req.name)?;
        Ok::<Value, String>(build_catalog_json(&dirs))
    })
    .await
    .unwrap_or_else(|_| Err("remove worker panicked".to_owned()));

    match res {
        Ok(catalog) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "catalog": catalog }),
        ),
        Err(msg) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg })),
    }
}
