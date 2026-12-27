//! What Field remembers of a project, in `.recode/field/memory.md`.

use super::{field_dir, folder_error};
use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_MEMORY_BYTES: usize = 64 * 1024;

fn memory_path(state: &Shared) -> Result<PathBuf, String> {
    field_dir(state).map(|dir| dir.join("memory.md"))
}

fn read_memory_file(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

pub(crate) async fn get_memory(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match memory_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let content = read_memory_file(&path);
    Json(json!({
        "path": path.display().to_string(),
        "content": content
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct SaveMemoryRequest {
    content: String,
    #[serde(default)]
    append: bool,
}

pub(crate) async fn save_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<SaveMemoryRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = match memory_path(&state) {
        Ok(path) => path,
        Err(err) => return folder_error(err),
    };
    let next_content = if body.append {
        let existing = read_memory_file(&path);
        if existing.trim().is_empty() {
            body.content
        } else {
            format!("{}\n{}", existing.trim_end(), body.content)
        }
    } else {
        body.content
    };
    if next_content.len() > MAX_MEMORY_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Memory file exceeds 64 KiB limit." })),
        )
            .into_response();
    }
    if let Some(parent) = path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed creating .recode/field: {err}") })),
        )
            .into_response();
    }
    if let Err(err) = std::fs::write(&path, &next_content) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed writing memory.md: {err}") })),
        )
            .into_response();
    }
    Json(json!({
        "path": path.display().to_string(),
        "content": next_content
    }))
    .into_response()
}
