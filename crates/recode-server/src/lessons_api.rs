//! HTTP API for Self-Improving Project Lessons & Automatic Context Bounce Settings
//! (`/api/memory/lessons`, `/api/memory/lessons/{id}`, `/api/memory/bounce`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get};
use recode_ext::settings;
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProjectLesson {
    id: String,
    topic: String,
    lesson: String,
    #[serde(default)]
    evidence: Option<String>,
    updated_unix: u64,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/memory/lessons", get(list_lessons).post(add_lesson))
        .route("/api/memory/lessons/{id}", delete(remove_lesson))
        .route("/api/memory/bounce", get(get_bounce).post(save_bounce))
}

fn lessons_file_path(state: &Shared, project: &Path) -> Option<PathBuf> {
    let dirs = state.resolve_dirs()?;
    let canon = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    canon.to_string_lossy().hash(&mut hasher);
    Some(
        dirs.data
            .join("lessons")
            .join(format!("{:016x}.json", hasher.finish())),
    )
}

fn load_lessons(state: &Shared, project: &Path) -> Vec<ProjectLesson> {
    let Some(file) = lessons_file_path(state, project) else {
        return Vec::new();
    };
    fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_lessons(state: &Shared, project: &Path, lessons: &[ProjectLesson]) -> Result<(), String> {
    let file = lessons_file_path(state, project)
        .ok_or_else(|| "User data directory unavailable.".to_string())?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(lessons).map_err(|e| e.to_string())?;
    let tmp = file.with_extension(format!("tmp.{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, &file).map_err(|e| e.to_string())
}

async fn list_lessons(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let lessons = load_lessons(&state, &project);
    json_response(&state, StatusCode::OK, json!({ "lessons": lessons }))
}

#[derive(Debug, Deserialize)]
struct AddLessonReq {
    topic: String,
    lesson: String,
    #[serde(default)]
    evidence: Option<String>,
}

async fn add_lesson(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<AddLessonReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let topic = redact_string(req.topic.trim()).0;
    let lesson = redact_string(req.lesson.trim()).0;
    if topic.is_empty() || topic.len() > 120 || lesson.is_empty() || lesson.len() > 600 {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_lesson", "message": "Topic (1..120) and lesson (1..600) required." }),
        );
    }
    let evidence = req
        .evidence
        .map(|e| redact_string(e.trim()).0)
        .filter(|e| !e.is_empty());
    let project = state.current_project();
    let mut list = load_lessons(&state, &project);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Some(existing) = list
        .iter_mut()
        .find(|l| l.topic.eq_ignore_ascii_case(&topic))
    {
        existing.lesson = lesson;
        existing.evidence = evidence;
        existing.updated_unix = now;
    } else {
        list.insert(
            0,
            ProjectLesson {
                id: format!("lsn_{now}_{}", list.len() + 1),
                topic,
                lesson,
                evidence,
                updated_unix: now,
            },
        );
        list.truncate(32);
    }
    if let Err(msg) = save_lessons(&state, &project, &list) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed", "message": msg }),
        );
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "lessons": list }),
    )
}

async fn remove_lesson(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let mut list = load_lessons(&state, &project);
    list.retain(|l| l.id != id);
    let _ = save_lessons(&state, &project, &list);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "lessons": list }),
    )
}

async fn get_bounce(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let bounce = state
        .resolve_dirs()
        .and_then(|d| settings::load(&d, None, None).ok())
        .map(|l| l.merged_untrusted().bounce.clone())
        .unwrap_or_default();
    json_response(&state, StatusCode::OK, json!({ "bounce": bounce }))
}

#[derive(Debug, Deserialize)]
struct SaveBounceReq {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    threshold_percent: Option<u8>,
    #[serde(default)]
    mode: Option<String>,
}

async fn save_bounce(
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
    let Ok(req) = serde_json::from_slice::<SaveBounceReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let Some(dirs) = state.resolve_dirs() else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "no_dirs", "message": "User settings directory unavailable." }),
        );
    };
    let file = dirs.settings_file();
    if let Some(en) = req.enabled {
        let _ = settings::write_setting(&file, &["bounce", "enabled"], Some(&json!(en)));
    }
    if let Some(pct) = req.threshold_percent {
        let clamped = pct.clamp(45, 96);
        let _ = settings::write_setting(
            &file,
            &["bounce", "threshold_percent"],
            Some(&json!(clamped)),
        );
    }
    if let Some(mode) = req.mode.as_deref()
        && matches!(mode, "deterministic" | "llm")
    {
        let _ = settings::write_setting(&file, &["bounce", "mode"], Some(&json!(mode)));
    }
    let bounce = settings::load(&dirs, None, None)
        .ok()
        .map(|l| l.merged_untrusted().bounce.clone())
        .unwrap_or_default();
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "bounce": bounce }),
    )
}
