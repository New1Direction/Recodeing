//! Live HTML/CSS/JS preview serving helpers for `bakeoff_api.rs`.

use crate::{Shared, status_response};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::fs;
use std::path::{Component, Path, PathBuf};

const MAX_PREVIEW_BYTES: u64 = 12 * 1024 * 1024;

pub(super) fn serve_worktree_file(
    state: &Shared,
    headers: &HeaderMap,
    bake_id: &str,
    side: &str,
    wt_str: &str,
    raw_rel: &str,
) -> Response {
    // This route answers GET only.
    if let Some(refused) = crate::preview_origin::refuse(&Method::GET, headers, state) {
        return refused;
    }
    let rel = Path::new(raw_rel.trim_start_matches('/'));
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy().to_ascii_lowercase();
                if s.starts_with(".env") || matches!(s.as_str(), ".git" | ".recode" | ".ssh") {
                    return status_response(state, StatusCode::FORBIDDEN);
                }
            }
            _ => return status_response(state, StatusCode::BAD_REQUEST),
        }
    }
    let candidate = PathBuf::from(wt_str).join(rel);
    let Ok(meta) = fs::symlink_metadata(&candidate) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_PREVIEW_BYTES {
        return status_response(state, StatusCode::NOT_FOUND);
    }
    let Ok(bytes) = fs::read(&candidate) else {
        return status_response(state, StatusCode::NOT_FOUND);
    };
    let ext = candidate
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    };
    let body = if matches!(ext.as_str(), "html" | "htm") {
        let base_tag = format!("<base href=\"/api/bakeoff/{bake_id}/preview/{side}/\" />");
        let mut html = String::from_utf8_lossy(&bytes).into_owned();
        if !html.to_ascii_lowercase().contains("<base ") {
            if let Some(pos) = html.find("<head>") {
                html.insert_str(pos + "<head>".len(), &base_tag);
            } else {
                html.insert_str(0, &base_tag);
            }
        }
        html.into_bytes()
    } else {
        bytes
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            crate::preview_origin::who_may_frame_a_preview(state),
        ],
        body,
    )
        .into_response()
}
