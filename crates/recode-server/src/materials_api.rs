//! Saved surface materials for the dashboard.
//!
//! One file in the user's config directory holds the global materials and, optionally, a set
//! per project. Nothing is ever read from a project, so a cloned repository cannot restyle the
//! dashboard. The page validates the materials it loads (`ui/material-schema.js`); the server
//! only checks that what it stores is a JSON object of bounded size, because the content is
//! display settings that the page clamps before use.
//!
//! Limits: per-project materials are keyed by the project's path, so moving a project loses
//! its override. The file is rewritten whole on every save. While it is damaged it is left as it is,
//! and every request here answers with what is wrong.

use crate::state_reply::{Refusal, respond};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_ext::state_file::{self, StateFile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;

const MAX_STATE_BYTES: usize = 256 * 1024;
const MAX_PROJECTS: usize = 256;

/// The stored document. What this version does not know stays in it.
#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    global: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    projects: Option<Map<String, Value>>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

fn materials_file(state: &Shared) -> Option<StateFile> {
    let dirs = state.resolve_dirs()?;
    Some(StateFile::private(dirs.config.join("materials.json")))
}

pub(crate) fn store(state: &Shared) -> Option<state_file::Store> {
    let what = "the surface materials you chose";
    Some(state_file::Store::of::<Store>(what, materials_file(state)?))
}

fn project_key(project: &Path) -> String {
    fs::canonicalize(project)
        .unwrap_or_else(|_| project.to_path_buf())
        .to_string_lossy()
        .into_owned()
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
    let key = project_key(&state.current_project());
    let found = file.read().map(|store: Store| {
        let project = store
            .projects
            .and_then(|mut projects| projects.remove(&key));
        json!({ "ok": true, "global": store.global, "project": project })
    });
    respond(&state, found.map_err(Refusal::from))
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
    let key = (request.scope == "project").then(|| project_key(&state.current_project()));
    let saved = file.update(|store: &mut Store| {
        let Some(key) = key else {
            store.global = Some(request.state);
            return Ok(json!({ "ok": true }));
        };
        let projects = store.projects.get_or_insert_default();
        if projects.len() >= MAX_PROJECTS && !projects.contains_key(&key) {
            return Err(too_many_projects());
        }
        projects.insert(key, request.state);
        Ok(json!({ "ok": true }))
    });
    respond(&state, saved)
}

fn too_many_projects() -> Refusal {
    Refusal::Other(
        StatusCode::BAD_REQUEST,
        json!({ "error": "full", "message": "Too many projects have their own materials; remove one first." }),
    )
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
    let key = project_key(&state.current_project());
    let removed = file.update(|store: &mut Store| {
        store.projects.get_or_insert_default().remove(&key);
        Ok(json!({ "ok": true }))
    });
    respond(&state, removed)
}
