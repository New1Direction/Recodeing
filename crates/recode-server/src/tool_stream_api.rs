//! Live foreground tool stdout/stderr tail API (`/api/tools/stream`).
//!
//! Reads the redacted owner-private ring-buffer written by `recode_tools::live_stream` so the
//! Chat UI can display real-time command output while builds, tests, or scripts execute. The agent of each chat
//! writes to a folder of its own, which goes when that agent ends.
//!
//! # Limits
//!
//! - A dashboard that is killed leaves the folders of its open chats behind. They hold at most 80 lines each.

use crate::session::chats::{CHAT_HEADER, asked_for};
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

/// Says to an agent where the output of its commands goes.
pub(crate) const FOLDER_ENV: &str = "RECODE_LIVE_STREAM_DIR";

fn base_folder(state: &Shared) -> Option<PathBuf> {
    match std::env::var_os(FOLDER_ENV) {
        Some(custom) => Some(PathBuf::from(custom)),
        None => Some(state.resolve_dirs()?.data.join("live-tool-stream")),
    }
}

/// The folder for the output of the commands that the agent of the chat `id` runs.
pub(crate) fn folder_of(state: &Shared, id: &str) -> Option<PathBuf> {
    Some(base_folder(state)?.join(id))
}

/// The output of the chat that the request names. A request that names none gets that of the current chat, or what was
/// run last in the project from a terminal.
fn stream_file_path(state: &Shared, headers: &HeaderMap) -> Option<PathBuf> {
    let name = format!("{}.json", project_stream_hash(&state.current_project()));
    let of_chat = asked_for(state, headers).and_then(|chat| folder_of(state, &chat.id));
    let of_chat = of_chat.map(|folder| folder.join(&name));
    if headers.contains_key(CHAT_HEADER) {
        return of_chat;
    }
    let of_chat = of_chat.filter(|file| file.exists());
    of_chat.or_else(|| Some(base_folder(state)?.join(name)))
}

async fn get_stream(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<StreamQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(path) = stream_file_path(&state, &headers) else {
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
    if let Some(path) = stream_file_path(&state, &headers) {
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
