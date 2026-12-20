//! Closed-Loop Runtime Telemetry API (`/api/runtime/telemetry`).
//!
//! Collects uncaught JavaScript exceptions, unhandled Promise rejections, `console.error` calls,
//! and failing `fetch`/`XHR` network responses from Live App Preview (`/app-preview/*`) and
//! Portals so the Split Preview HUD and `/api/visual/audit` can feed exact stack traces back to
//! the agent for 1-click repair.

use crate::{
    Shared, api_authenticated, host_matches, json_response, origin_matches, status_response,
};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_STORED_ERRORS: usize = 40;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RuntimeErrorEntry {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) message: String,
    #[serde(default)]
    pub(crate) source: Option<String>,
    #[serde(default)]
    pub(crate) line: Option<u32>,
    #[serde(default)]
    pub(crate) column: Option<u32>,
    #[serde(default)]
    pub(crate) stack: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<u16>,
    pub(crate) timestamp_unix: u64,
}

#[derive(Debug, Deserialize)]
struct ReportTelemetryReq {
    kind: String,
    message: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    column: Option<u32>,
    #[serde(default)]
    stack: Option<String>,
    #[serde(default)]
    status: Option<u16>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new().route(
        "/api/runtime/telemetry",
        get(list_telemetry)
            .post(record_telemetry)
            .delete(clear_telemetry),
    )
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn project_hash(project: &Path) -> String {
    let canonical = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in canonical.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn telemetry_file(state: &Shared, project: &Path) -> Option<PathBuf> {
    let dirs = state.resolve_dirs()?;
    Some(
        dirs.data
            .join("runtime-telemetry")
            .join(format!("{}.json", project_hash(project))),
    )
}

pub(crate) fn load_project_errors(state: &Shared, project: &Path) -> Vec<RuntimeErrorEntry> {
    let Some(path) = telemetry_file(state, project) else {
        return Vec::new();
    };
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<RuntimeErrorEntry>>(&bytes).unwrap_or_default()
}

fn save_project_errors(state: &Shared, project: &Path, entries: &[RuntimeErrorEntry]) {
    let Some(path) = telemetry_file(state, project) else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let Ok(payload) = serde_json::to_vec_pretty(entries) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, payload).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        let _ = fs::rename(&tmp, path);
    }
}

/// Allow telemetry POSTs from either authenticated API callers or same-origin `/app-preview`
/// / `/portal` / `/box` iframes (which deliberately do not hold the admin bearer token).
fn preview_or_api_allowed(headers: &HeaderMap, state: &Shared) -> bool {
    if api_authenticated(headers, state, true) {
        return true;
    }
    if let Some(sec_site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && !sec_site.eq_ignore_ascii_case("same-origin")
    {
        return false;
    }
    // Previews live on the preview origin. Portals and boxes are proxied on the dashboard's.
    let pages: &[&str] = if crate::preview_origin::is_preview_host(headers, state)
        && crate::preview_origin::from_preview_origin(headers, state)
    {
        &["/app-preview", "/dev-proxy/", "/bakeoff/"]
    } else if host_matches(headers, state) && origin_matches(headers, state) {
        &["/portal/", "/box/"]
    } else {
        return false;
    };
    headers
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|referrer| pages.iter().any(|page| referrer.contains(page)))
}

fn clean_opt(raw: Option<String>, max_chars: usize) -> Option<String> {
    let text = raw?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let redacted = redact_string(trimmed).0;
    Some(redacted.chars().take(max_chars).collect())
}

async fn list_telemetry(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let errors = load_project_errors(&state, &project);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "count": errors.len(),
            "errors": errors,
        }),
    )
}

async fn record_telemetry(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !preview_or_api_allowed(&headers, &state) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<ReportTelemetryReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let msg = req.message.trim();
    if msg.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "empty_message" }),
        );
    }
    let kind = match req.kind.trim() {
        "uncaught_error" | "unhandled_rejection" | "console_error" | "network_error" => {
            req.kind.trim().to_owned()
        }
        _ => "runtime_error".to_owned(),
    };
    let clean_msg: String = redact_string(msg).0.chars().take(480).collect();
    let project = state.current_project();
    let mut entries = load_project_errors(&state, &project);

    // Deduplicate identical consecutive error spam.
    if let Some(last) = entries.last_mut()
        && last.kind == kind
        && last.message == clean_msg
    {
        last.timestamp_unix = now_unix();
        save_project_errors(&state, &project, &entries);
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "deduped": true, "count": entries.len() }),
        );
    }

    let entry = RuntimeErrorEntry {
        id: format!("rt_{}_{}", now_unix(), entries.len() + 1),
        kind,
        message: clean_msg,
        source: clean_opt(req.source, 240),
        line: req.line,
        column: req.column,
        stack: clean_opt(req.stack, 1200),
        status: req.status,
        timestamp_unix: now_unix(),
    };
    entries.push(entry.clone());
    if entries.len() > MAX_STORED_ERRORS {
        let drop_n = entries.len() - MAX_STORED_ERRORS;
        entries.drain(0..drop_n);
    }
    save_project_errors(&state, &project, &entries);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "count": entries.len(), "entry": entry }),
    )
}

async fn clear_telemetry(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    if let Some(path) = telemetry_file(&state, &project) {
        let _ = fs::remove_file(path);
    }
    json_response(&state, StatusCode::OK, json!({ "cleared": true }))
}
