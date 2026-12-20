//! Surgical Hunk Staging & Content-Verified Single-Line Revert for the Changes Panel
//! (`/api/changes/stage-hunk`, `/api/changes/revert-line`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use serde::Deserialize;
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/changes/stage-hunk", post(post_stage_hunk))
        .route("/api/changes/revert-line", post(post_revert_line))
}

#[derive(Debug, Deserialize)]
struct StageHunkRequest {
    path: String,
    hunk_index: usize,
}

#[derive(Debug, Deserialize)]
struct RevertLineRequest {
    path: String,
    line_number: usize,
    kind: String,
    content: String,
}

fn safe_rel_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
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
            Component::Normal(seg) if seg != ".git" => clean.push(seg),
            _ => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(clean)
    }
}

pub(crate) fn build_single_hunk_patch(raw_diff: &str, hunk_index: usize) -> Option<String> {
    let mut header_lines = Vec::new();
    let mut hunks: Vec<Vec<&str>> = Vec::new();
    let mut current: Option<Vec<&str>> = None;

    for line in raw_diff.lines() {
        if line.starts_with("@@") {
            if let Some(prev) = current.replace(vec![line]) {
                hunks.push(prev);
            }
        } else if let Some(ref mut cur) = current {
            cur.push(line);
        } else {
            header_lines.push(line);
        }
    }
    if let Some(last) = current {
        hunks.push(last);
    }
    let chosen = hunks.get(hunk_index)?;
    let mut patch = String::new();
    for l in header_lines {
        patch.push_str(l);
        patch.push('\n');
    }
    for l in chosen {
        patch.push_str(l);
        patch.push('\n');
    }
    Some(patch)
}

pub(crate) fn apply_single_line_revert(
    original_text: &str,
    line_number: usize,
    kind: &str,
    expected_content: &str,
) -> Result<String, &'static str> {
    if line_number == 0 {
        return Err("line_number is 1-indexed");
    }
    let had_trailing_newline = original_text.ends_with('\n');
    let mut lines: Vec<&str> = original_text.lines().collect();
    let idx = line_number - 1;
    match kind {
        "add" => {
            let Some(&actual) = lines.get(idx) else {
                return Err("line_number out of range; refresh Changes first");
            };
            if actual != expected_content {
                return Err("working tree line changed; refresh Changes first");
            }
            lines.remove(idx);
        }
        "del" => {
            if idx > lines.len() {
                return Err("insertion line out of range; refresh Changes first");
            }
            lines.insert(idx, expected_content);
        }
        _ => return Err("kind must be `add` or `del`"),
    }
    let mut out = lines.join("\n");
    if had_trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

async fn post_stage_hunk(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<StageHunkRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected `{ path, hunk_index }`." }),
        );
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid relative file path." }),
        );
    };
    let project = state.current_project();
    let path_str = rel_path.to_string_lossy().into_owned();
    let diff_out = Command::new("git")
        .arg("-C")
        .arg(&project)
        .args(["diff", "--", &path_str])
        .stdin(Stdio::null())
        .output()
        .await;
    let Ok(out) = diff_out else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "git_failed", "message": "Could not inspect working-tree diff." }),
        );
    };
    let raw_diff = String::from_utf8_lossy(&out.stdout);
    let Some(patch) = build_single_hunk_patch(&raw_diff, req.hunk_index) else {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "stale_hunk", "message": "Hunk is already staged or out of date; refresh Changes." }),
        );
    };

    let spawned = Command::new("git")
        .arg("-C")
        .arg(&project)
        .args(["apply", "--cached", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let Ok(mut child) = spawned else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "git_failed", "message": "Could not run `git apply --cached`." }),
        );
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(patch.as_bytes()).await;
    }
    match child.wait_with_output().await {
        Ok(res) if res.status.success() => {
            crate::changes_api::get_changes(State(state), headers).await
        }
        Ok(res) => json_response(
            &state,
            StatusCode::CONFLICT,
            json!({
                "error": "stage_failed",
                "message": String::from_utf8_lossy(&res.stderr).trim(),
            }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "stage_failed", "message": "Failed waiting for git apply." }),
        ),
    }
}

async fn post_revert_line(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<RevertLineRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Expected `{ path, line_number, kind, content }`." }),
        );
    };
    let Some(rel_path) = safe_rel_path(&req.path) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid relative file path." }),
        );
    };
    let project = state.current_project();
    let Ok(canon_root) = std::fs::canonicalize(&project) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "workspace_error", "message": "Workspace root cannot be resolved." }),
        );
    };
    let target = project.join(&rel_path);
    let Ok(meta) = std::fs::symlink_metadata(&target) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "not_found", "message": "File does not exist." }),
        );
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_file", "message": "Refusing to edit symlink or oversized file." }),
        );
    }
    let Ok(canon_file) = std::fs::canonicalize(&target) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_file", "message": "Could not resolve file path." }),
        );
    };
    if !canon_file.starts_with(&canon_root) {
        return json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({ "error": "forbidden", "message": "Path escapes workspace root." }),
        );
    }
    let Ok(raw) = std::fs::read_to_string(&canon_file) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "not_utf8", "message": "File is not valid UTF-8 text." }),
        );
    };
    let stripped = req
        .content
        .strip_prefix('+')
        .or_else(|| req.content.strip_prefix('-'))
        .unwrap_or(&req.content);
    let updated = match apply_single_line_revert(&raw, req.line_number, req.kind.trim(), stripped) {
        Ok(u) => u,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::CONFLICT,
                json!({ "error": "conflict", "message": msg }),
            );
        }
    };
    if let Err(e) = std::fs::write(&canon_file, updated.as_bytes()) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "write_failed", "message": e.to_string() }),
        );
    }
    crate::changes_api::get_changes(State(state), headers).await
}

#[cfg(test)]
mod tests {
    use super::apply_single_line_revert;

    #[test]
    fn reverts_single_added_or_deleted_line_with_content_verification() {
        let current =
            "fn main() {\n    let a = 1;\n    let debug = true;\n    println!(\"{a}\");\n}\n";
        let after_rm = apply_single_line_revert(current, 3, "add", "    let debug = true;").ok();
        assert_eq!(
            after_rm.as_deref(),
            Some("fn main() {\n    let a = 1;\n    println!(\"{a}\");\n}\n")
        );

        assert!(apply_single_line_revert(current, 3, "add", "    let wrong = 2;").is_err());

        let restored = apply_single_line_revert("alpha\ngamma\n", 2, "del", "beta").ok();
        assert_eq!(restored.as_deref(), Some("alpha\nbeta\ngamma\n"));
    }
}
