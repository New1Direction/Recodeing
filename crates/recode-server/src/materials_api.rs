//! Saved surface materials for the dashboard.
//!
//! One file in the user's config directory holds the global materials and, optionally, a set
//! per project. Nothing is ever read from a project, so a cloned repository cannot restyle the
//! dashboard. The page validates the materials it loads (`ui/material-schema.js`); the server
//! only checks that what it stores is a JSON object of bounded size, because the content is
//! display settings that the page clamps before use.
//!
//! Limits: per-project materials are keyed by the project's path, so moving a project loses
//! its override. The file is rewritten whole on every save.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_STATE_BYTES: usize = 256 * 1024;
const MAX_PROJECTS: usize = 256;

fn materials_file(state: &Shared) -> Option<PathBuf> {
    state
        .resolve_dirs()
        .map(|dirs| dirs.config.join("materials.json"))
}

fn project_key(project: &Path) -> String {
    fs::canonicalize(project)
        .unwrap_or_else(|_| project.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// The stored document, or an empty one when the file is missing or unreadable.
fn read_store(file: &Path) -> Map<String, Value> {
    fs::read_to_string(file)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn write_store(file: &Path, store: &Map<String, Value>) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create settings folder: {error}"))?;
    }
    let body = serde_json::to_string_pretty(store)
        .map_err(|error| format!("Could not encode materials: {error}"))?;
    fs::write(file, body).map_err(|error| format!("Could not save materials: {error}"))
}

fn projects_of(store: &Map<String, Value>) -> Map<String, Value> {
    store
        .get("projects")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn unavailable(state: &Shared) -> Response {
    json_response(
        state,
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": "unavailable", "message": "No settings directory is available for materials." }),
    )
}

pub(crate) async fn get_materials(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(file) = materials_file(&state) else {
        return unavailable(&state);
    };
    let store = read_store(&file);
    let project = projects_of(&store).remove(&project_key(&state.current_project()));
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "global": store.get("global"), "project": project }),
    )
}

#[derive(Deserialize)]
struct SaveRequest {
    scope: String,
    state: Value,
}

pub(crate) async fn save_materials(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(file) = materials_file(&state) else {
        return unavailable(&state);
    };
    let request = (body.len() <= MAX_STATE_BYTES)
        .then(|| serde_json::from_slice::<SaveRequest>(&body).ok())
        .flatten()
        .filter(|request| {
            request.state.is_object() && matches!(request.scope.as_str(), "global" | "project")
        });
    let Some(request) = request else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected scope (global or project) and a materials object under 256 KB." }),
        );
    };
    let store = read_store(&file);
    let updated: Map<String, Value> = if request.scope == "global" {
        store
            .into_iter()
            .filter(|(key, _)| key != "global")
            .chain(std::iter::once(("global".to_string(), request.state)))
            .collect()
    } else {
        let key = project_key(&state.current_project());
        let projects = projects_of(&store);
        if projects.len() >= MAX_PROJECTS && !projects.contains_key(&key) {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "full", "message": "Too many projects have their own materials; remove one first." }),
            );
        }
        let projects: Map<String, Value> = projects
            .into_iter()
            .filter(|(name, _)| name != &key)
            .chain(std::iter::once((key.clone(), request.state)))
            .collect();
        store
            .into_iter()
            .filter(|(name, _)| name != "projects")
            .chain(std::iter::once((
                "projects".to_string(),
                Value::Object(projects),
            )))
            .collect()
    };
    match write_store(&file, &updated) {
        Ok(()) => json_response(&state, StatusCode::OK, json!({ "ok": true })),
        Err(message) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "write_failed", "message": message }),
        ),
    }
}

#[derive(Deserialize)]
pub(crate) struct ScopeQuery {
    scope: String,
}

/// Remove this project's override so it follows the global materials again.
pub(crate) async fn delete_materials(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<ScopeQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if query.scope != "project" {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Only a project's materials can be removed." }),
        );
    }
    let Some(file) = materials_file(&state) else {
        return unavailable(&state);
    };
    let store = read_store(&file);
    let key = project_key(&state.current_project());
    let projects: Map<String, Value> = projects_of(&store)
        .into_iter()
        .filter(|(name, _)| name != &key)
        .collect();
    let updated: Map<String, Value> = store
        .into_iter()
        .filter(|(name, _)| name != "projects")
        .chain(std::iter::once((
            "projects".to_string(),
            Value::Object(projects),
        )))
        .collect();
    match write_store(&file, &updated) {
        Ok(()) => json_response(&state, StatusCode::OK, json!({ "ok": true })),
        Err(message) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "write_failed", "message": message }),
        ),
    }
}
