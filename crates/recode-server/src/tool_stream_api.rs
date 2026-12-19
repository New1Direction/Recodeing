//! Live foreground tool stdout/stderr tail API (`/api/tools/stream`).
//!
//! Reads the redacted owner-private ring-buffer written by `recode_tools::live_stream` so the
//! Chat UI can display real-time command output while builds, tests, or scripts execute.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Deserialize, Default)]
struct StreamQuery {
    #[serde(default)]
    after_seq: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StreamLine {
    seq: u64,
    stream: String,
    text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StreamSnapshot {
    run_seq: u64,
    command: String,
    running: bool,
    started_ms: u64,
    updated_ms: u64,
    elapsed_ms: u64,
    exit_code: Option<i32>,
    total_lines: u64,
    lines: Vec<StreamLine>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/tools/stream", get(get_stream).delete(clear_stream))
        .route("/api/tools/stream/clear", delete(clear_stream))
}

fn project_stream_hash(project_root: &Path) -> String {
    let canonical = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in canonical.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn stream_file_path(state: &Shared, project: &Path) -> Option<PathBuf> {
    let base = if let Some(custom) = std::env::var_os("RECODE_LIVE_STREAM_DIR") {
        PathBuf::from(custom)
    } else {
        state.resolve_dirs()?.data.join("live-tool-stream")
    };
    Some(base.join(format!("{}.json", project_stream_hash(project))))
}

async fn get_stream(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<StreamQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let Some(path) = stream_file_path(&state, &project) else {
        return json_response(&state, StatusCode::OK, empty_payload());
    };
    let Ok(bytes) = fs::read(&path) else {
        return json_response(&state, StatusCode::OK, empty_payload());
    };
    let Ok(mut snap) = serde_json::from_slice::<StreamSnapshot>(&bytes) else {
        return json_response(&state, StatusCode::OK, empty_payload());
    };
    if let Some(after) = query.after_seq {
        snap.lines.retain(|l| l.seq > after);
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "active": true,
            "run_seq": snap.run_seq,
            "command": snap.command,
            "running": snap.running,
            "started_ms": snap.started_ms,
            "updated_ms": snap.updated_ms,
            "elapsed_ms": snap.elapsed_ms,
            "exit_code": snap.exit_code,
            "total_lines": snap.total_lines,
            "lines": snap.lines,
        }),
    )
}

async fn clear_stream(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    if let Some(path) = stream_file_path(&state, &project) {
        let _ = fs::remove_file(path);
    }
    json_response(&state, StatusCode::OK, json!({ "cleared": true }))
}

fn empty_payload() -> Value {
    json!({
        "active": false,
        "run_seq": 0,
        "command": "",
        "running": false,
        "elapsed_ms": 0,
        "total_lines": 0,
        "lines": [],
    })
}
