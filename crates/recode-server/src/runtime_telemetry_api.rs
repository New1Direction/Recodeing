//! Closed-Loop Runtime Telemetry API (`/api/runtime/telemetry`).
//!
//! Collects uncaught JavaScript exceptions, unhandled Promise rejections, `console.error` calls,
//! and failing `fetch`/`XHR` network responses from Live App Preview (`/app-preview/*`) and
//! Portals so the Split Preview HUD and `/api/visual/audit` can feed exact stack traces back to
//! the agent for 1-click repair.
//!
//! A damaged file of errors is left as it is until the person clears the errors, which removes it.

use crate::state_reply::{Refusal, respond};
use crate::{
    Shared, api_authenticated, host_matches, json_response, origin_matches, status_response,
};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::ErrorKind;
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

/// The errors of the project's previews. A file that cannot be read is an error: nobody may take it
/// for a project without errors.
pub(crate) fn load_project_errors(
    state: &Shared,
    project: &Path,
) -> Result<Vec<RuntimeErrorEntry>, StateFileError> {
    telemetry_file(state, project).map_or(Ok(Vec::new()), |path| StateFile::private(path).read())
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    let path = telemetry_file(state, &state.current_project())?;
    let what = "the errors that the previews of this project reported";
    Some(Store::of::<Vec<RuntimeErrorEntry>>(
        what,
        StateFile::private(path),
    ))
}

fn telemetry_path(state: &Shared) -> Result<PathBuf, Refusal> {
    telemetry_file(state, &state.current_project()).ok_or(Refusal::NoFolder)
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
    let errors = load_project_errors(&state, &state.current_project());
    respond(
        &state,
        errors
            .map(|errors| json!({ "count": errors.len(), "errors": errors }))
            .map_err(Refusal::from),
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
    let entry = RuntimeErrorEntry {
        id: String::new(),
        kind,
        message: redact_string(msg).0.chars().take(480).collect(),
        source: clean_opt(req.source, 240),
        line: req.line,
        column: req.column,
        stack: clean_opt(req.stack, 1200),
        status: req.status,
        timestamp_unix: now_unix(),
    };
    match record_error(&state, entry) {
        Ok(noted) => json_response(&state, StatusCode::OK, noted),
        // A preview page is not the person.
        Err(refusal) => refusal.answer_visitor(&state),
    }
}

fn record_error(state: &Shared, entry: RuntimeErrorEntry) -> Result<Value, Refusal> {
    let file = StateFile::private(telemetry_path(state)?);
    file.update(|entries| Ok(add_error(entries, entry)))
}

/// Adds the error, or only notes the time when it is the same as the last one.
fn add_error(entries: &mut Vec<RuntimeErrorEntry>, mut entry: RuntimeErrorEntry) -> Value {
    if let Some(last) = entries.last_mut()
        && last.kind == entry.kind
        && last.message == entry.message
    {
        last.timestamp_unix = entry.timestamp_unix;
        return json!({ "ok": true, "deduped": true, "count": entries.len() });
    }
    entry.id = format!("rt_{}_{}", entry.timestamp_unix, entries.len() + 1);
    entries.push(entry.clone());
    entries.drain(..entries.len().saturating_sub(MAX_STORED_ERRORS));
    json!({ "ok": true, "count": entries.len(), "entry": entry })
}

async fn clear_telemetry(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    respond(&state, clear_errors(&state))
}

/// The person throws all of it away, so this is how a damaged file goes too.
fn clear_errors(state: &Shared) -> Result<Value, Refusal> {
    let path = telemetry_path(state)?;
    match fs::remove_file(&path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(Refusal::from(format!(
            "The runtime errors could not be cleared: {error}"
        ))),
        _ => Ok(json!({ "cleared": true })),
    }
}
