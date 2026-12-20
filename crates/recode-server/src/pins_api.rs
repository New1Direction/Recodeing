//! 1-Click Executable Behavioral Pins API (`/api/pins`, `/api/pins/{id}`, `/api/pins/verify`).
//!
//! Lets users pin a working UI or command state in 1 click (auto-extracting structural DOM
//! landmarks + zero-runtime-error invariants, or pinning a shell verification check) so future
//! turns and `🚀 Ship` automatically catch silent regressions without hand-written Playwright code.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_PINS: usize = 30;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct BehavioralPin {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) kind: String,
    pub(crate) target: String,
    pub(crate) must_contain: Vec<String>,
    pub(crate) forbid_runtime_errors: bool,
    pub(crate) last_passed: Option<bool>,
    pub(crate) last_detail: Option<String>,
    pub(crate) created_unix: u64,
}

#[derive(Debug, Deserialize)]
struct CreatePinReq {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    must_contain: Option<Vec<String>>,
    #[serde(default)]
    forbid_runtime_errors: Option<bool>,
    #[serde(default)]
    auto_capture: Option<bool>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/pins", get(list_pins).post(create_pin))
        .route("/api/pins/verify", post(verify_all_pins))
        .route("/api/pins/{id}", delete(remove_pin))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_pin_id() -> String {
    let mut buf = [0u8; 5];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && f.read_exact(&mut buf).is_ok()
    {
        return format!("pin_{}", hex::encode(buf));
    }
    format!("pin_{}", now_unix())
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

fn pins_file_path(state: &Shared, project: &Path) -> Option<PathBuf> {
    Some(
        state
            .resolve_dirs()?
            .data
            .join("behavioral-pins")
            .join(format!("{}.json", project_hash(project))),
    )
}

fn load_pins(state: &Shared, project: &Path) -> Vec<BehavioralPin> {
    let Some(path) = pins_file_path(state, project) else {
        return Vec::new();
    };
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<BehavioralPin>>(&bytes).unwrap_or_default()
}

fn save_pins(state: &Shared, project: &Path, pins: &[BehavioralPin]) {
    let Some(path) = pins_file_path(state, project) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    if let Ok(payload) = serde_json::to_vec_pretty(pins) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, payload).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

fn safe_rel_file(project: &Path, raw_rel: &str) -> Option<PathBuf> {
    let rel = Path::new(raw_rel.trim_start_matches('/'));
    for c in rel.components() {
        if !matches!(c, Component::Normal(_)) {
            return None;
        }
    }
    let full = project.join(rel);
    let meta = fs::symlink_metadata(&full).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    Some(full)
}

fn extract_auto_landmarks(html: &str) -> Vec<String> {
    let mut landmarks = Vec::new();
    // 1) Extract up to 4 element `id="..."` markers
    let mut rest = html;
    while let Some(pos) = rest.find("id=\"") {
        let after = &rest[pos + 4..];
        if let Some(end) = after.find('"') {
            let id_val = after[..end].trim();
            if !id_val.is_empty()
                && id_val.len() <= 48
                && id_val
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                let token = format!("id=\"{id_val}\"");
                if !landmarks.contains(&token) {
                    landmarks.push(token);
                }
            }
            rest = &after[end + 1..];
            if landmarks.len() >= 4 {
                break;
            }
        } else {
            break;
        }
    }
    // 2) Extract `<h1...>...</h1>` or `<title>...</title>` inner text
    for tag in ["<h1", "<title"] {
        if let Some(start) = html.find(tag)
            && let Some(gt) = html[start..].find('>')
        {
            let inner_start = start + gt + 1;
            if let Some(lt) = html[inner_start..].find('<') {
                let text = html[inner_start..inner_start + lt].trim();
                if !text.is_empty() && text.len() <= 64 && !landmarks.iter().any(|l| l == text) {
                    landmarks.push(text.to_owned());
                }
            }
        }
    }
    if landmarks.is_empty() && html.to_ascii_lowercase().contains("<body") {
        landmarks.push("<body".into());
    }
    landmarks
}

async fn evaluate_pin(state: &Shared, project: &Path, pin: &mut BehavioralPin) -> bool {
    match pin.kind.as_str() {
        "shell_cmd" => {
            let fut = Command::new("sh")
                .args(["-lc", pin.target.trim()])
                .current_dir(project)
                .stdin(Stdio::null())
                .output();
            match tokio::time::timeout(Duration::from_secs(15), fut).await {
                Ok(Ok(out)) if out.status.success() => {
                    pin.last_passed = Some(true);
                    pin.last_detail = Some("Command exited 0.".into());
                    true
                }
                Ok(Ok(out)) => {
                    let msg = format!(
                        "{} {}",
                        String::from_utf8_lossy(&out.stdout).trim(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                    let clipped: String = redact_string(msg.trim()).0.chars().take(220).collect();
                    pin.last_passed = Some(false);
                    pin.last_detail = Some(if clipped.is_empty() {
                        format!("Command failed ({:?})", out.status.code())
                    } else {
                        clipped
                    });
                    false
                }
                _ => {
                    pin.last_passed = Some(false);
                    pin.last_detail = Some("Command timed out or failed to launch.".into());
                    false
                }
            }
        }
        _ => {
            let Some(file_path) = safe_rel_file(project, &pin.target) else {
                pin.last_passed = Some(false);
                pin.last_detail = Some(format!("Pinned file `{}` is missing.", pin.target));
                return false;
            };
            let Ok(content) = fs::read_to_string(&file_path) else {
                pin.last_passed = Some(false);
                pin.last_detail = Some(format!("Could not read `{}`.", pin.target));
                return false;
            };
            let mut missing = Vec::new();
            for needle in &pin.must_contain {
                if !content.contains(needle) {
                    missing.push(needle.clone());
                }
            }
            if !missing.is_empty() {
                pin.last_passed = Some(false);
                pin.last_detail = Some(format!(
                    "Regression in `{}`: missing expected landmark(s) {}",
                    pin.target,
                    missing.join(", ")
                ));
                return false;
            }
            if pin.forbid_runtime_errors {
                let rt_errs = super::runtime_telemetry_api::load_project_errors(state, project);
                if let Some(first) = rt_errs.last() {
                    pin.last_passed = Some(false);
                    pin.last_detail = Some(format!(
                        "Runtime error active: [{}] {}",
                        first.kind, first.message
                    ));
                    return false;
                }
            }
            pin.last_passed = Some(true);
            pin.last_detail = Some(format!(
                "All {} landmark(s) intact & 0 runtime errors.",
                pin.must_contain.len()
            ));
            true
        }
    }
}

async fn list_pins(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let pins = load_pins(&state, &project);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "count": pins.len(), "pins": pins }),
    )
}

async fn create_pin(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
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
    let Ok(req) = serde_json::from_slice::<CreatePinReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_json" }),
        );
    };
    let project = state.current_project();
    let mut pins = load_pins(&state, &project);
    if pins.len() >= MAX_PINS {
        return json_response(
            &state,
            StatusCode::CONFLICT,
            json!({ "error": "max_pins_reached" }),
        );
    }

    let auto = req.auto_capture.unwrap_or(req.must_contain.is_none());
    let kind = req
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|k| matches!(*k, "web_dom" | "shell_cmd"))
        .unwrap_or("web_dom")
        .to_owned();
    let target = req
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("index.html")
        .to_owned();

    let must_contain = if kind == "web_dom" && auto {
        let Some(full) = safe_rel_file(&project, &target) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "missing_target",
                    "message": format!("Target file `{target}` not found to pin."),
                }),
            );
        };
        let html = fs::read_to_string(full).unwrap_or_default();
        extract_auto_landmarks(&html)
    } else {
        req.must_contain
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .take(12)
            .collect()
    };

    let default_title = if kind == "shell_cmd" {
        format!("Command check: {}", target)
    } else {
        format!("UI state pin ({target})")
    };
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_title)
        .chars()
        .take(80)
        .collect();

    let mut pin = BehavioralPin {
        id: random_pin_id(),
        title,
        kind,
        target,
        must_contain,
        forbid_runtime_errors: req.forbid_runtime_errors.unwrap_or(true),
        last_passed: None,
        last_detail: None,
        created_unix: now_unix(),
    };
    let passed = evaluate_pin(&state, &project, &mut pin).await;
    pins.push(pin.clone());
    save_pins(&state, &project, &pins);

    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "passed": passed, "pin": pin, "total": pins.len() }),
    )
}

async fn verify_all_pins(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let mut pins = load_pins(&state, &project);
    let mut passed = 0usize;
    let mut failures = Vec::new();
    for pin in &mut pins {
        if evaluate_pin(&state, &project, pin).await {
            passed += 1;
        } else {
            failures.push(json!({
                "id": pin.id,
                "title": pin.title,
                "target": pin.target,
                "detail": pin.last_detail,
            }));
        }
    }
    save_pins(&state, &project, &pins);
    let failed = pins.len().saturating_sub(passed);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": failed == 0,
            "total": pins.len(),
            "passed": passed,
            "failed": failed,
            "pins": pins,
            "failures": failures,
        }),
    )
}

async fn remove_pin(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let mut pins = load_pins(&state, &project);
    let before = pins.len();
    pins.retain(|p| p.id != id);
    save_pins(&state, &project, &pins);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "removed": pins.len() < before, "total": pins.len() }),
    )
}
