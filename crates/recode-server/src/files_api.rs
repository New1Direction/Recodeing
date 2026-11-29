//! Authenticated workspace file explorer and inline editor endpoints (`GET /api/files`, `POST /api/files/read|write|delete`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{body::Bytes, extract::State, http::{HeaderMap, StatusCode}, response::Response};
use serde::Deserialize;
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::fs;

const MAX_BODY_BYTES: usize = 320 * 1024;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_LIST_FILES: usize = 400;
const MAX_WALK_DEPTH: usize = 8;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist-web",
    ".next",
    "dist",
    ".venv",
    "__pycache__",
];

#[derive(Debug, Deserialize)]
struct PathRequest {
    path: String,
}

#[derive(Debug, Deserialize)]
struct WriteFileRequest {
    path: String,
    content: String,
}

fn safe_rel_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_start_matches("./");
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                if seg == ".git" {
                    return None;
                }
                clean.push(seg);
            }
            _ => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn bad_request(state: &Shared, error: &str, message: &str) -> Response {
    json_response(
        state,
        StatusCode::BAD_REQUEST,
        json!({ "error": error, "message": message }),
    )
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(String, u64)>,
) {
    if depth > MAX_WALK_DEPTH || out.len() >= MAX_LIST_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<std::fs::DirEntry> = entries.flatten().collect();
    items.sort_by_key(|a| a.file_name());
    for entry in items {
        if out.len() >= MAX_LIST_FILES {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if SKIP_DIRS.contains(&name_str.as_ref()) {
                continue;
            }
            collect_files_recursive(root, &entry.path(), depth + 1, out);
        } else if ft.is_file()
            && let Ok(rel) = entry.path().strip_prefix(root)
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push((rel_str, size));
        }
    }
}

pub(crate) async fn list_files(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.current_project();
    let project_name = project
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "workspace".to_string());

    let walked = tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        collect_files_recursive(&project, &project, 0, &mut files);
        files.sort_by(|a, b| a.0.cmp(&b.0));
        files
    })
    .await
    .unwrap_or_default();

    let payload_files: Vec<serde_json::Value> = walked
        .into_iter()
        .map(|(path, size)| json!({ "path": path, "size": size }))
        .collect();

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "root": state.current_project().to_string_lossy(),
            "project_name": project_name,
            "files": payload_files,
        }),
    )
}

pub(crate) async fn read_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<PathRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing file path.");
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid relative path.");
    };

    let project = state.current_project();
    let abs = project.join(&rel_path);
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return bad_request(&state, "not_found", "Workspace root unavailable.");
    };
    let Ok(meta) = std::fs::symlink_metadata(&abs) else {
        return bad_request(&state, "not_found", "File does not exist.");
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return bad_request(&state, "bad_request", "Refusing symlink or non-file path.");
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return bad_request(&state, "too_large", "File exceeds 256 KB editor preview limit.");
    }
    let Ok(canon_file) = std::fs::canonicalize(&abs) else {
        return bad_request(&state, "not_found", "Could not resolve file path.");
    };
    if !canon_file.starts_with(&canon_root) {
        return bad_request(&state, "bad_request", "File escapes workspace root.");
    }

    let Ok(bytes) = fs::read(&canon_file).await else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "read_failed", "message": "Could not read file." }),
        );
    };
    if bytes.contains(&0) {
        return bad_request(&state, "binary_file", "Binary files cannot be opened in the text editor.");
    }
    let Ok(content) = String::from_utf8(bytes) else {
        return bad_request(&state, "encoding_error", "File is not valid UTF-8 text.");
    };

    let size = content.len();
    let lines = content.lines().count().max(1);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "path": rel_path.to_string_lossy().replace('\\', "/"),
            "content": content,
            "size": size,
            "lines": lines,
        }),
    )
}

pub(crate) async fn write_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<WriteFileRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing path or content.");
    };
    if req.content.len() > MAX_FILE_BYTES {
        return bad_request(&state, "too_large", "File content exceeds 256 KB limit.");
    }
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid relative path.");
    };

    let project = state.current_project();
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return bad_request(&state, "not_found", "Workspace root unavailable.");
    };
    let abs = project.join(&rel_path);
    if let Some(parent) = abs.parent() {
        if let Err(err) = fs::create_dir_all(parent).await {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "write_failed", "message": format!("Could not create parent directory: {err}") }),
            );
        }
        let Ok(canon_parent) = std::fs::canonicalize(parent) else {
            return bad_request(&state, "bad_request", "Could not resolve parent directory.");
        };
        if !canon_parent.starts_with(&canon_root) {
            return bad_request(&state, "bad_request", "Target directory escapes workspace root.");
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(&abs) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return bad_request(&state, "bad_request", "Refusing to overwrite symlink or directory.");
        }
        let Ok(canon_existing) = std::fs::canonicalize(&abs) else {
            return bad_request(&state, "bad_request", "Could not verify target file.");
        };
        if !canon_existing.starts_with(&canon_root) {
            return bad_request(&state, "bad_request", "Target file escapes workspace root.");
        }
    }

    if let Err(err) = fs::write(&abs, req.content.as_bytes()).await {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "write_failed", "message": format!("Could not write file: {err}") }),
        );
    }

    let size = req.content.len();
    let lines = req.content.lines().count().max(1);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "path": rel_path.to_string_lossy().replace('\\', "/"),
            "size": size,
            "lines": lines,
        }),
    )
}

pub(crate) async fn delete_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return bad_request(&state, "bad_request", "Request body too large.");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad_request(&state, "bad_request", "Request body must be UTF-8 JSON.");
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return bad_request(&state, "bad_request", "Malformed JSON request.");
    };
    let Ok(req) = serde_json::from_value::<PathRequest>(val) else {
        return bad_request(&state, "bad_request", "Missing file path.");
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return bad_request(&state, "bad_request", "Unsafe or invalid relative path.");
    };

    let project = state.current_project();
    let abs = project.join(&rel_path);
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return bad_request(&state, "not_found", "Workspace root unavailable.");
    };
    let Ok(meta) = std::fs::symlink_metadata(&abs) else {
        return bad_request(&state, "not_found", "File does not exist.");
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return bad_request(&state, "bad_request", "Refusing to delete symlink or non-file.");
    }
    let Ok(canon_file) = std::fs::canonicalize(&abs) else {
        return bad_request(&state, "not_found", "Could not resolve file path.");
    };
    if !canon_file.starts_with(&canon_root) {
        return bad_request(&state, "bad_request", "File escapes workspace root.");
    }
    if let Err(err) = fs::remove_file(&canon_file).await {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "delete_failed", "message": format!("Could not remove file: {err}") }),
        );
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "path": rel_path.to_string_lossy().replace('\\', "/"),
        }),
    )
}
