//! Bidirectional Live Editor & Workspace Bridge API (`/api/workspace/watch`,
//! `/api/workspace/fingerprint`, `/api/editor/open`).
//!
//! 1) Streams low-overhead filesystem modification events over SSE so external saves in Cursor,
//!    Zed, VS Code, Xcode, or Vim instantaneously hot-reload Live Split App Preview.
//! 2) Launches or deep-links the user's preferred code editor straight to `file:line:column`.

use crate::{Shared, api_authenticated, host_matches, json_response, secret_eq, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use recode_core::home_folder::Wide;
use serde::Deserialize;
use serde_json::json;
use std::convert::Infallible;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 8 * 1024;
const MAX_SCANNED_FILES: usize = 600;

#[derive(Debug, Deserialize, Default)]
struct WatchQuery {
    #[serde(default)]
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenEditorReq {
    path: String,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    column: Option<u32>,
    #[serde(default)]
    editor: Option<String>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/workspace/watch", get(watch_workspace_sse))
        .route("/api/workspace/fingerprint", get(get_fingerprint))
        .route("/api/editor/open", post(open_in_editor))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkspaceStamp {
    digest: u64,
    file_count: usize,
    latest_path: String,
    latest_mtime_ms: u64,
}

/// How deep below the project files are looked at.
const DEEPEST: usize = 3;

/// `wide`: the project is the person's home folder or holds it, so only the files directly in it are looked at.
fn compute_workspace_stamp(root: &Path, wide: Option<Wide>) -> WorkspaceStamp {
    let from = if wide.is_some() { DEEPEST } else { 0 };
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut count = 0usize;
    let mut latest_ms = 0u64;
    let mut latest_path = String::new();
    walk_stamp(
        root,
        root,
        from,
        &mut hash,
        &mut count,
        &mut latest_ms,
        &mut latest_path,
    );
    WorkspaceStamp {
        digest: hash,
        file_count: count,
        latest_path,
        latest_mtime_ms: latest_ms,
    }
}

fn walk_stamp(
    base: &Path,
    cur: &Path,
    depth: usize,
    hash: &mut u64,
    count: &mut usize,
    latest_ms: &mut u64,
    latest_path: &mut String,
) {
    if depth > DEEPEST || *count >= MAX_SCANNED_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        if *count >= MAX_SCANNED_FILES {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git" | ".recode" | "node_modules" | "target" | ".DS_Store"
        ) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_stamp(base, &path, depth + 1, hash, count, latest_ms, latest_path);
        } else if meta.is_file() {
            *count += 1;
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let rel = path
                .strip_prefix(base)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(name);
            for b in rel.as_bytes() {
                *hash ^= u64::from(*b);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
            *hash ^= mtime_ms ^ meta.len();
            *hash = hash.wrapping_mul(0x100000001b3);
            if mtime_ms >= *latest_ms {
                *latest_ms = mtime_ms;
                *latest_path = rel;
            }
        }
    }
}

fn watch_authorized(headers: &HeaderMap, state: &Shared, query_tok: Option<&str>) -> bool {
    if api_authenticated(headers, state, false) {
        return true;
    }
    host_matches(headers, state) && query_tok.is_some_and(|t| secret_eq(t, &state.token))
}

async fn get_fingerprint(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let stamp = compute_workspace_stamp(&project, state.wide());
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "fingerprint": format!("{:016x}", stamp.digest),
            "file_count": stamp.file_count,
            "latest_path": stamp.latest_path,
            "latest_mtime_ms": stamp.latest_mtime_ms,
        }),
    )
}

async fn watch_workspace_sse(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<WatchQuery>,
) -> Response {
    if !watch_authorized(&headers, &state, q.token.as_deref()) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let initial = compute_workspace_stamp(&state.current_project(), state.wide());
    let stream = futures_util::stream::unfold((state, initial), |(st, mut prev)| async move {
        loop {
            tokio::time::sleep(Duration::from_millis(380)).await;
            let cur = compute_workspace_stamp(&st.current_project(), st.wide());
            if cur.digest != prev.digest {
                let payload = json!({
                    "type": "workspace_changed",
                    "fingerprint": format!("{:016x}", cur.digest),
                    "file_count": cur.file_count,
                    "latest_path": cur.latest_path,
                    "ts": SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0),
                })
                .to_string();
                prev = cur;
                return Some((
                    Ok::<Event, Infallible>(Event::default().data(payload)),
                    (st, prev),
                ));
            }
        }
    });
    Sse::new(Box::pin(stream))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

fn detect_editor_binary(preferred: Option<&str>) -> Option<(&'static str, PathBuf)> {
    let candidates: &[(&str, &[&str])] = &[
        (
            "cursor",
            &[
                "/Applications/Cursor.app/Contents/Resources/app/bin/cursor",
                "/usr/local/bin/cursor",
                "/opt/homebrew/bin/cursor",
            ],
        ),
        (
            "zed",
            &[
                "/Applications/Zed.app/Contents/MacOS/cli",
                "/usr/local/bin/zed",
                "/opt/homebrew/bin/zed",
            ],
        ),
        (
            "code",
            &[
                "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
                "/usr/local/bin/code",
                "/opt/homebrew/bin/code",
            ],
        ),
        ("xed", &["/usr/bin/xed"]),
    ];
    if let Some(pref) = preferred {
        let p = pref.trim().to_ascii_lowercase();
        for (name, paths) in candidates {
            if *name == p {
                for bin in *paths {
                    let pb = PathBuf::from(bin);
                    if pb.is_file() {
                        return Some((name, pb));
                    }
                }
            }
        }
    }
    for (name, paths) in candidates {
        if *name == "xed" {
            continue;
        }
        for bin in *paths {
            let pb = PathBuf::from(bin);
            if pb.is_file() {
                return Some((name, pb));
            }
        }
    }
    None
}

async fn open_in_editor(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<OpenEditorReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };

    let rel = Path::new(req.path.trim().trim_start_matches('/'));
    if rel.as_os_str().is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "empty_path" }),
        );
    }
    for comp in rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_path" }),
            );
        }
    }

    let project = state.current_project();
    let full = project.join(rel);
    let Ok(meta) = fs::symlink_metadata(&full) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "file_not_found" }),
        );
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_regular_file" }),
        );
    }

    let abs_str = full
        .canonicalize()
        .unwrap_or(full)
        .to_string_lossy()
        .into_owned();
    let line = req.line.unwrap_or(1).max(1);
    let col = req.column.unwrap_or(1).max(1);

    let pref = req.editor.as_deref();
    let mut launched = false;
    let mut editor_used = "builtin".to_owned();

    // Do not spawn GUI desktop editors during scripted demo HTTP tests unless explicitly requested.
    let allow_spawn = state.config.intro.mode != "demo" || pref.is_some();
    if allow_spawn && let Some((name, bin)) = detect_editor_binary(pref) {
        let mut cmd = Command::new(&bin);
        match name {
            "cursor" | "code" => {
                cmd.arg("--goto").arg(format!("{abs_str}:{line}:{col}"));
            }
            "zed" => {
                cmd.arg(format!("{abs_str}:{line}:{col}"));
            }
            "xed" => {
                cmd.args(["--line", &line.to_string(), &abs_str]);
            }
            _ => {}
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if cmd.spawn().is_ok() {
            launched = true;
            editor_used = name.to_owned();
        }
    }

    let scheme = match editor_used.as_str() {
        "zed" => "zed",
        "code" => "vscode",
        _ => "cursor",
    };
    let editor_uri = format!("{scheme}://file{abs_str}:{line}:{col}");

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "path": rel.to_string_lossy(),
            "abs_path": abs_str,
            "line": line,
            "column": col,
            "launched": launched,
            "editor_used": editor_used,
            "editor_uri": editor_uri,
        }),
    )
}
