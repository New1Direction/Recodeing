//! 1-Click Executable Behavioral Pins API (`/api/pins`, `/api/pins/{id}`, `/api/pins/verify`).
//!
//! Lets users pin a working UI or command state in 1 click (auto-extracting structural DOM
//! landmarks + zero-runtime-error invariants, or pinning a shell verification check) so future
//! turns and `🚀 Ship` automatically catch silent regressions without hand-written Playwright code.
//!
//! A damaged file of pins is left as it is, and every request here answers with what is wrong.

use crate::checks::{self, Shell};
use crate::state_reply::{Refusal, respond};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use recode_ext::state_file::{StateFile, StateFileError, Store};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn pins_file(state: &Shared, project: &Path) -> Result<StateFile, Refusal> {
    let path = pins_file_path(state, project).ok_or(Refusal::NoFolder)?;
    Ok(StateFile::private(path))
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    let path = pins_file_path(state, &state.current_project())?;
    Some(Store::of::<Vec<BehavioralPin>>(
        "the pins of this project",
        StateFile::private(path),
    ))
}

fn load_pins(state: &Shared, project: &Path) -> Result<Vec<BehavioralPin>, StateFileError> {
    pins_file_path(state, project).map_or(Ok(Vec::new()), |path| StateFile::private(path).read())
}

fn max_pins_reached() -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "max_pins_reached")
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

/// How long the command of a pin may take.
const CHECK_LIMIT: Duration = Duration::from_secs(15);

/// Whether the `line` of a pin exits with 0, and what there is to say about it.
async fn command_passes(line: &str, project: &Path, limit: Duration) -> (bool, String) {
    let Ok(out) = checks::run(Shell::Login, line, project, limit).await else {
        return (false, "Command timed out or failed to launch.".into());
    };
    if out.status.success() {
        return (true, "Command exited 0.".into());
    }
    let said = [&out.stdout, &out.stderr].map(|said| String::from_utf8_lossy(said));
    let said = format!("{} {}", said[0].trim(), said[1].trim());
    let clipped: String = redact_string(said.trim()).0.chars().take(220).collect();
    if clipped.is_empty() {
        return (false, format!("Command failed ({:?})", out.status.code()));
    }
    (false, clipped)
}

async fn evaluate_pin(state: &Shared, project: &Path, pin: &mut BehavioralPin) -> bool {
    match pin.kind.as_str() {
        "shell_cmd" => {
            let (passed, detail) = command_passes(pin.target.trim(), project, CHECK_LIMIT).await;
            pin.last_passed = Some(passed);
            pin.last_detail = Some(detail);
            passed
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
                let found = super::runtime_telemetry_api::load_project_errors(state, project);
                let rt_errs = match found {
                    Ok(errors) => errors,
                    Err(error) => {
                        pin.last_passed = Some(false);
                        pin.last_detail =
                            Some(format!("Runtime errors could not be checked. {error}"));
                        return false;
                    }
                };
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
    let listed = load_pins(&state, &project)
        .map(|pins| json!({ "count": pins.len(), "pins": pins }))
        .map_err(Refusal::from);
    respond(&state, listed)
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
    respond(&state, pin_state(&state, req).await)
}

async fn pin_state(state: &Shared, req: CreatePinReq) -> Result<Value, Refusal> {
    let project = state.current_project();
    let file = pins_file(state, &project)?;
    if file.read::<Vec<BehavioralPin>>()?.len() >= MAX_PINS {
        return Err(max_pins_reached());
    }
    let mut pin = new_pin(&project, req)?;
    // The check can take seconds, so the pin is added to whatever the file holds after it.
    let passed = evaluate_pin(state, &project, &mut pin).await;
    let total = file.update(|pins: &mut Vec<BehavioralPin>| {
        if pins.len() >= MAX_PINS {
            return Err(max_pins_reached());
        }
        pins.push(pin.clone());
        Ok(pins.len())
    })?;
    Ok(json!({ "ok": true, "passed": passed, "pin": pin, "total": total }))
}

fn landmarks_of(project: &Path, target: &str) -> Result<Vec<String>, Refusal> {
    let page = safe_rel_file(project, target).ok_or_else(|| {
        let message = format!("Target file `{target}` not found to pin.");
        Refusal::Other(
            StatusCode::BAD_REQUEST,
            json!({ "error": "missing_target", "message": message }),
        )
    })?;
    let html = fs::read_to_string(page).unwrap_or_default();
    Ok(extract_auto_landmarks(&html))
}

fn new_pin(project: &Path, req: CreatePinReq) -> Result<BehavioralPin, Refusal> {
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
        landmarks_of(project, &target)?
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

    Ok(BehavioralPin {
        id: random_pin_id(),
        title,
        kind,
        target,
        must_contain,
        forbid_runtime_errors: req.forbid_runtime_errors.unwrap_or(true),
        last_passed: None,
        last_detail: None,
        created_unix: now_unix(),
    })
}

async fn verify_all_pins(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    respond(&state, verify_pins(&state).await)
}

async fn verify_pins(state: &Shared) -> Result<Value, Refusal> {
    let project = state.current_project();
    let mut pins = load_pins(state, &project)?;
    let mut passed = 0usize;
    let mut failures = Vec::new();
    for pin in &mut pins {
        if evaluate_pin(state, &project, pin).await {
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
    if !pins.is_empty() {
        save_results(&pins_file(state, &project)?, &pins)?;
    }
    let failed = pins.len().saturating_sub(passed);
    Ok(json!({
        "ok": failed == 0,
        "total": pins.len(),
        "passed": passed,
        "failed": failed,
        "pins": pins,
        "failures": failures,
    }))
}

/// Notes how each pin did. Pins that were added or removed while the checks ran stay as they are.
fn save_results(file: &StateFile, checked: &[BehavioralPin]) -> Result<(), StateFileError> {
    file.update(|pins: &mut Vec<BehavioralPin>| {
        for pin in pins {
            if let Some(result) = checked.iter().find(|checked| checked.id == pin.id) {
                pin.last_passed = result.last_passed;
                pin.last_detail.clone_from(&result.last_detail);
            }
        }
        Ok(())
    })
}

async fn remove_pin(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let removed = pins_file(&state, &state.current_project()).and_then(|file| {
        file.update(|pins: &mut Vec<BehavioralPin>| {
            let before = pins.len();
            pins.retain(|pin| pin.id != id);
            Ok(json!({ "removed": pins.len() < before, "total": pins.len() }))
        })
    });
    respond(&state, removed)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_that_leaves_something_running_does_not_pass() {
        let folder = tempfile::tempdir().unwrap();
        let limit = Duration::from_secs(1);
        let line = "(sleep 3; touch late) & exit 0";
        let (passed, detail) = command_passes(line, folder.path(), limit).await;
        assert!(!passed, "{detail}");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!folder.path().join("late").exists());
        let said = command_passes("echo why; exit 1", folder.path(), CHECK_LIMIT).await;
        assert_eq!(said, (false, "why".to_owned()));
        assert!(command_passes("true", folder.path(), CHECK_LIMIT).await.0);
    }
}
