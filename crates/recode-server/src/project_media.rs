//! Project-relative image and E2E video streaming for the chat timeline.
//!
//! The dashboard's Content Security Policy keeps `img-src 'self' data:` and `media-src 'self'`,
//! and the session secret never goes into a query string. To let `<img src>` and `<video src>`
//! stream project screenshots and Playwright / Cypress `.webm` or `.mp4` recordings (including
//! WebKit's `Range: bytes=…` scrubbing requests inside the Mac app), an authenticated `POST
//! /api/media/ticket` checks the project-relative path and issues a short-lived 128-bit ticket for
//! `GET /api/media/stream/{ticket}`. `POST /api/media/recent` finds newly written media in common
//! E2E artifact folders after a verification command finishes.
//!
//! # Limits
//!
//! - Path checks and file opens are separate steps, so this refuses symlinks present in the
//!   project (`check_no_symlink`) rather than racing another local process swapping paths mid-read.
//! - File types come from the allowlisted extension (`png`, `jpg`, `jpeg`, `webp`, `gif`, `mp4`,
//!   `webm`, `mov`), not container decoding; responses carry `X-Content-Type-Options: nosniff` and
//!   `Cache-Control: no-store`.
//! - Only single byte ranges (`Range: bytes=start-end`, `bytes=start-`, `bytes=-suffix`) are
//!   served; multi-part ranges return `416 Range Not Satisfiable`.

use crate::project_fs::check_no_symlink;
use crate::{
    Shared, api_authenticated, apply_security_headers, host_matches, json_response, secret_eq,
    status_response,
};
use axum::Router;
use axum::body::Body;
use axum::extract::{Json, Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use recode_core::Coded;
use recode_core::paths::sensitive_project_path;
use serde::Deserialize;
use serde_json::json;
use std::collections::VecDeque;
use std::fs;
use std::io::SeekFrom;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

/// Largest project image served inline in chat (20 MiB).
pub(crate) const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// Largest project video streamed inline in chat (256 MiB).
pub(crate) const MAX_VIDEO_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PATH_CHARS: usize = 512;
const MAX_TICKETS: usize = 256;
const TICKET_TTL_MS: u64 = 30 * 60 * 1000;
const MAX_SCAN_ENTRIES: usize = 256;
const MAX_SCAN_DEPTH: usize = 4;
const MAX_RECENT_ITEMS: usize = 8;

const E2E_ARTIFACT_ROOTS: &[&str] = &[
    ".recode/captures",
    "test-results",
    "playwright-report",
    "cypress/videos",
    "cypress/screenshots",
    "screenshots",
    "artifacts",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
        }
    }

    pub(crate) const fn max_bytes(self) -> u64 {
        match self {
            Self::Image => MAX_IMAGE_BYTES,
            Self::Video => MAX_VIDEO_BYTES,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum ProjectMediaError {
    #[error("not a plain relative path inside the project")]
    BadPath,
    #[error("path points to a protected or credential location")]
    SensitivePath,
    #[error("unsupported media file extension")]
    UnsupportedType,
    #[error("media file not found in the project")]
    Missing,
    #[error("media file exceeds the size limit")]
    TooLarge,
    #[error("media stream ticket is missing or expired")]
    TicketInvalid,
    #[error("byte range is malformed or outside the file")]
    BadRange,
    #[error("operating system random source unavailable")]
    RandomUnavailable,
    #[error("media file could not be read")]
    Unreadable,
}

impl Coded for ProjectMediaError {
    fn code(&self) -> &'static str {
        match self {
            Self::BadPath => "media_bad_path",
            Self::SensitivePath => "media_sensitive_path",
            Self::UnsupportedType => "media_unsupported_type",
            Self::Missing => "media_missing",
            Self::TooLarge => "media_too_large",
            Self::TicketInvalid => "media_ticket_invalid",
            Self::BadRange => "media_bad_range",
            Self::RandomUnavailable => "media_random_unavailable",
            Self::Unreadable => "media_unreadable",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValidatedMedia {
    pub(crate) clean_rel: String,
    pub(crate) rel_path: PathBuf,
    pub(crate) kind: MediaKind,
    pub(crate) mime: &'static str,
    pub(crate) bytes: u64,
}

#[derive(Clone, Debug)]
struct MediaTicket {
    id: String,
    owner_token: String,
    project: PathBuf,
    clean_rel: String,
    rel_path: PathBuf,
    kind: MediaKind,
    mime: &'static str,
    expires_at_ms: u64,
}

#[derive(Deserialize)]
pub(crate) struct TicketRequest {
    path: String,
}

#[derive(Deserialize)]
pub(crate) struct RecentMediaRequest {
    #[serde(default)]
    since_ms: Option<u64>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    use axum::routing::{get, post};
    Router::new()
        .route("/api/media/ticket", post(issue_media_ticket))
        .route("/api/media/recent", post(list_recent_media))
        .route("/api/media/stream/{ticket}", get(stream_media))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn ticket_store() -> &'static Mutex<VecDeque<MediaTicket>> {
    static STORE: OnceLock<Mutex<VecDeque<MediaTicket>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub(crate) fn classify_extension(path: &Path) -> Option<(MediaKind, &'static str)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some((MediaKind::Image, "image/png")),
        "jpg" | "jpeg" => Some((MediaKind::Image, "image/jpeg")),
        "webp" => Some((MediaKind::Image, "image/webp")),
        "gif" => Some((MediaKind::Image, "image/gif")),
        "mp4" => Some((MediaKind::Video, "video/mp4")),
        "webm" => Some((MediaKind::Video, "video/webm")),
        "mov" => Some((MediaKind::Video, "video/quicktime")),
        _ => None,
    }
}

fn normalize_relative_path(raw: &str) -> Result<(String, PathBuf), ProjectMediaError> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("./").unwrap_or(trimmed);
    if stripped.is_empty()
        || stripped.len() > MAX_PATH_CHARS
        || stripped.starts_with('/')
        || stripped.contains('\\')
        || stripped.chars().any(char::is_control)
    {
        return Err(ProjectMediaError::BadPath);
    }
    let candidate = Path::new(stripped);
    let mut normalized = PathBuf::new();
    let mut parts = Vec::new();
    for comp in candidate.components() {
        match comp {
            Component::Normal(part) => {
                let text = part.to_str().ok_or(ProjectMediaError::BadPath)?;
                if text.is_empty() {
                    return Err(ProjectMediaError::BadPath);
                }
                normalized.push(text);
                parts.push(text);
            }
            _ => return Err(ProjectMediaError::BadPath),
        }
    }
    if parts.is_empty() {
        return Err(ProjectMediaError::BadPath);
    }
    Ok((parts.join("/"), normalized))
}

fn is_allowed_non_sensitive(clean_rel: &str, rel_path: &Path) -> bool {
    if let Some(rest) = clean_rel
        .strip_prefix(".recode/attachments/")
        .or_else(|| clean_rel.strip_prefix(".recode/captures/"))
    {
        return !rest.is_empty() && !sensitive_project_path(Path::new(rest));
    }
    !sensitive_project_path(rel_path)
}

pub(crate) fn validate_media_path(
    project: &Path,
    raw_rel: &str,
) -> Result<ValidatedMedia, ProjectMediaError> {
    let (clean_rel, rel_path) = normalize_relative_path(raw_rel)?;
    if !is_allowed_non_sensitive(&clean_rel, &rel_path) {
        return Err(ProjectMediaError::SensitivePath);
    }
    let (kind, mime) = classify_extension(&rel_path).ok_or(ProjectMediaError::UnsupportedType)?;
    let full_path = check_no_symlink(project, &rel_path).map_err(|_| ProjectMediaError::Missing)?;
    let meta = fs::symlink_metadata(&full_path).map_err(|_| ProjectMediaError::Missing)?;
    if !meta.is_file() {
        return Err(ProjectMediaError::Missing);
    }
    let bytes = meta.len();
    if bytes > kind.max_bytes() {
        return Err(ProjectMediaError::TooLarge);
    }
    Ok(ValidatedMedia {
        clean_rel,
        rel_path,
        kind,
        mime,
        bytes,
    })
}

fn mint_or_reuse_ticket(
    owner_token: &str,
    project: &Path,
    media: &ValidatedMedia,
) -> Result<String, ProjectMediaError> {
    let now = now_ms();
    let expires_at_ms = now.saturating_add(TICKET_TTL_MS);
    let mut store = ticket_store()
        .lock()
        .map_err(|_| ProjectMediaError::Unreadable)?;
    store.retain(|entry| entry.expires_at_ms > now);
    if let Some(existing) = store.iter_mut().find(|entry| {
        secret_eq(&entry.owner_token, owner_token)
            && entry.project == project
            && entry.clean_rel == media.clean_rel
    }) {
        existing.expires_at_ms = expires_at_ms;
        return Ok(existing.id.clone());
    }
    let mut raw = [0_u8; 16];
    getrandom::fill(&mut raw).map_err(|_| ProjectMediaError::RandomUnavailable)?;
    let id = hex::encode(raw);
    if store.len() >= MAX_TICKETS {
        store.pop_front();
    }
    store.push_back(MediaTicket {
        id: id.clone(),
        owner_token: owner_token.to_owned(),
        project: project.to_path_buf(),
        clean_rel: media.clean_rel.clone(),
        rel_path: media.rel_path.clone(),
        kind: media.kind,
        mime: media.mime,
        expires_at_ms,
    });
    Ok(id)
}

fn lookup_ticket(owner_token: &str, ticket_id: &str) -> Result<MediaTicket, ProjectMediaError> {
    if ticket_id.len() != 32 || !ticket_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProjectMediaError::TicketInvalid);
    }
    let now = now_ms();
    let mut store = ticket_store()
        .lock()
        .map_err(|_| ProjectMediaError::Unreadable)?;
    store.retain(|entry| entry.expires_at_ms > now);
    store
        .iter()
        .find(|entry| secret_eq(&entry.owner_token, owner_token) && secret_eq(&entry.id, ticket_id))
        .cloned()
        .ok_or(ProjectMediaError::TicketInvalid)
}

/// Parse an RFC 9110 single byte range (`bytes=start-end`, `bytes=start-`, `bytes=-suffix`)
/// against `total_len`, returning inclusive `(start, end)`.
pub(crate) fn parse_byte_range(
    raw_header: &str,
    total_len: u64,
) -> Result<(u64, u64), ProjectMediaError> {
    if total_len == 0 {
        return Err(ProjectMediaError::BadRange);
    }
    let spec = raw_header
        .trim()
        .strip_prefix("bytes=")
        .ok_or(ProjectMediaError::BadRange)?
        .trim();
    if spec.is_empty() || spec.contains(',') {
        return Err(ProjectMediaError::BadRange);
    }
    let (left, right) = spec.split_once('-').ok_or(ProjectMediaError::BadRange)?;
    let left = left.trim();
    let right = right.trim();
    if left.is_empty() {
        let suffix = right
            .parse::<u64>()
            .map_err(|_| ProjectMediaError::BadRange)?;
        if suffix == 0 {
            return Err(ProjectMediaError::BadRange);
        }
        let start = total_len.saturating_sub(suffix);
        Ok((start, total_len - 1))
    } else {
        let start = left
            .parse::<u64>()
            .map_err(|_| ProjectMediaError::BadRange)?;
        if start >= total_len {
            return Err(ProjectMediaError::BadRange);
        }
        let end = if right.is_empty() {
            total_len - 1
        } else {
            let parsed = right
                .parse::<u64>()
                .map_err(|_| ProjectMediaError::BadRange)?;
            if parsed < start {
                return Err(ProjectMediaError::BadRange);
            }
            parsed.min(total_len - 1)
        };
        Ok((start, end))
    }
}

fn same_origin_fetch_allowed(headers: &HeaderMap) -> bool {
    let Some(site) = headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
    else {
        return true;
    };
    matches!(
        site.trim().to_ascii_lowercase().as_str(),
        "same-origin" | "none"
    )
}

fn media_error_response(state: &Shared, err: ProjectMediaError) -> Response {
    let status = match err {
        ProjectMediaError::BadPath
        | ProjectMediaError::UnsupportedType
        | ProjectMediaError::BadRange => StatusCode::BAD_REQUEST,
        ProjectMediaError::SensitivePath | ProjectMediaError::TicketInvalid => {
            StatusCode::FORBIDDEN
        }
        ProjectMediaError::Missing => StatusCode::NOT_FOUND,
        ProjectMediaError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ProjectMediaError::RandomUnavailable | ProjectMediaError::Unreadable => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    json_response(
        state,
        status,
        json!({
            "ok": false,
            "code": err.code(),
            "error": err.to_string(),
        }),
    )
}

pub(crate) async fn issue_media_ticket(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(req): Json<TicketRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let owner_token = state.token.clone();
    let raw_path = req.path;
    let outcome = tokio::task::spawn_blocking(move || {
        let media = validate_media_path(&project, &raw_path)?;
        let ticket = mint_or_reuse_ticket(&owner_token, &project, &media)?;
        Ok::<_, ProjectMediaError>((media, ticket))
    })
    .await;
    match outcome {
        Ok(Ok((media, ticket))) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "path": media.clean_rel,
                "kind": media.kind.as_str(),
                "mime": media.mime,
                "bytes": media.bytes,
                "url": format!("/api/media/stream/{ticket}"),
            }),
        ),
        Ok(Err(err)) => media_error_response(&state, err),
        Err(_) => media_error_response(&state, ProjectMediaError::Unreadable),
    }
}

fn range_not_satisfiable(state: &Shared, total_len: u64) -> Response {
    let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
    apply_security_headers(&mut response, state);
    if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
        response.headers_mut().insert(header::CONTENT_RANGE, val);
    }
    response
}

pub(crate) async fn stream_media(
    State(state): State<Arc<Shared>>,
    AxumPath(ticket_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !host_matches(&headers, &state) || !same_origin_fetch_allowed(&headers) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Ok(ticket) = lookup_ticket(&state.token, &ticket_id) else {
        return status_response(&state, StatusCode::FORBIDDEN);
    };
    let project = ticket.project.clone();
    let rel_path = ticket.rel_path.clone();
    let max_bytes = ticket.kind.max_bytes();
    let checked = tokio::task::spawn_blocking(move || {
        let target =
            check_no_symlink(&project, &rel_path).map_err(|_| ProjectMediaError::Missing)?;
        let meta = fs::symlink_metadata(&target).map_err(|_| ProjectMediaError::Missing)?;
        if !meta.is_file() {
            return Err(ProjectMediaError::Missing);
        }
        let len = meta.len();
        if len > max_bytes {
            return Err(ProjectMediaError::TooLarge);
        }
        Ok::<_, ProjectMediaError>((target, len))
    })
    .await;
    let (target, total_len) = match checked {
        Ok(Ok(pair)) => pair,
        Ok(Err(ProjectMediaError::Missing)) => {
            return status_response(&state, StatusCode::NOT_FOUND);
        }
        Ok(Err(ProjectMediaError::TooLarge)) => {
            return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
        }
        _ => return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    };

    let range_header = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let parsed_range = match range_header {
        Some(raw) => match parse_byte_range(raw, total_len) {
            Ok(bounds) => Some(bounds),
            Err(_) => return range_not_satisfiable(&state, total_len),
        },
        None => None,
    };

    let Ok(mut file) = tokio::fs::File::open(&target).await else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };

    let (status, start, send_len) = match parsed_range {
        Some((start, end)) => {
            if file.seek(SeekFrom::Start(start)).await.is_err() {
                return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
            }
            (
                StatusCode::PARTIAL_CONTENT,
                Some((start, end)),
                end - start + 1,
            )
        }
        None => (StatusCode::OK, None, total_len),
    };

    let stream = ReaderStream::new(file.take(send_len));
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = status;
    apply_security_headers(&mut response, &state);
    let out_headers = response.headers_mut();
    out_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(ticket.mime));
    out_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    out_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    if let Ok(len_val) = HeaderValue::from_str(&send_len.to_string()) {
        out_headers.insert(header::CONTENT_LENGTH, len_val);
    }
    if let Some((s, e)) = start
        && let Ok(range_val) = HeaderValue::from_str(&format!("bytes {s}-{e}/{total_len}"))
    {
        out_headers.insert(header::CONTENT_RANGE, range_val);
    }
    response
}

#[derive(Debug)]
struct RecentCandidate {
    media: ValidatedMedia,
    modified_ms: u64,
    priority: u8,
}

fn scan_recent_dir(
    project: &Path,
    rel_dir: &Path,
    since_ms: u64,
    depth: usize,
    budget: &mut usize,
    out: &mut Vec<RecentCandidate>,
) {
    if depth > MAX_SCAN_DEPTH || *budget == 0 {
        return;
    }
    let Ok(full_dir) = check_no_symlink(project, rel_dir) else {
        return;
    };
    let Ok(meta) = fs::symlink_metadata(&full_dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(&full_dir) else {
        return;
    };
    for entry_res in entries {
        if *budget == 0 {
            break;
        }
        *budget = budget.saturating_sub(1);
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let child_rel = rel_dir.join(entry.file_name());
        if ft.is_dir() {
            scan_recent_dir(project, &child_rel, since_ms, depth + 1, budget, out);
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let Some(rel_str) = child_rel.to_str() else {
            continue;
        };
        let Ok(media) = validate_media_path(project, rel_str) else {
            continue;
        };
        let modified_ms = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
            .unwrap_or(0);
        if modified_ms < since_ms {
            continue;
        }
        let low = media.clean_rel.to_ascii_lowercase();
        let is_failure = low.contains("fail") || low.contains("diff") || low.contains("error");
        let priority = match (media.kind, is_failure) {
            (MediaKind::Video, true) => 3,
            (MediaKind::Video, false) => 2,
            (MediaKind::Image, true) => 2,
            (MediaKind::Image, false) => 1,
        };
        out.push(RecentCandidate {
            media,
            modified_ms,
            priority,
        });
    }
}

pub(crate) async fn list_recent_media(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(req): Json<RecentMediaRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let owner_token = state.token.clone();
    let default_since = now_ms().saturating_sub(10 * 60 * 1000);
    let since_ms = req.since_ms.filter(|&v| v > 0).unwrap_or(default_since);
    let outcome = tokio::task::spawn_blocking(move || {
        let mut budget = MAX_SCAN_ENTRIES;
        let mut found = Vec::new();
        for root in E2E_ARTIFACT_ROOTS {
            scan_recent_dir(
                &project,
                Path::new(root),
                since_ms,
                0,
                &mut budget,
                &mut found,
            );
        }
        found.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| b.modified_ms.cmp(&a.modified_ms))
                .then_with(|| a.media.clean_rel.cmp(&b.media.clean_rel))
        });
        found.truncate(MAX_RECENT_ITEMS);
        let mut items = Vec::with_capacity(found.len());
        for cand in found {
            let ticket = mint_or_reuse_ticket(&owner_token, &project, &cand.media)?;
            items.push(json!({
                "path": cand.media.clean_rel,
                "kind": cand.media.kind.as_str(),
                "mime": cand.media.mime,
                "bytes": cand.media.bytes,
                "modified_ms": cand.modified_ms,
                "url": format!("/api/media/stream/{ticket}"),
            }));
        }
        Ok::<_, ProjectMediaError>(items)
    })
    .await;
    match outcome {
        Ok(Ok(items)) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "items": items,
            }),
        ),
        Ok(Err(err)) => media_error_response(&state, err),
        Err(_) => media_error_response(&state, ProjectMediaError::Unreadable),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn parses_single_byte_ranges_and_rejects_invalid_ones() {
        assert_eq!(parse_byte_range("bytes=0-1", 100), Ok((0, 1)));
        assert_eq!(parse_byte_range("bytes=0-99", 100), Ok((0, 99)));
        assert_eq!(parse_byte_range("bytes=50-500", 100), Ok((50, 99)));
        assert_eq!(parse_byte_range("bytes=40-", 100), Ok((40, 99)));
        assert_eq!(parse_byte_range("bytes=-25", 100), Ok((75, 99)));
        assert_eq!(parse_byte_range("bytes=-250", 100), Ok((0, 99)));

        for bad in [
            "",
            "items=0-5",
            "bytes=",
            "bytes=0-1, 4-5",
            "bytes=100-120",
            "bytes=50-20",
            "bytes=-0",
            "bytes=abc-def",
        ] {
            assert_eq!(
                parse_byte_range(bad, 100),
                Err(ProjectMediaError::BadRange),
                "{bad:?}"
            );
        }
        assert_eq!(
            parse_byte_range("bytes=0-0", 0),
            Err(ProjectMediaError::BadRange)
        );
    }

    #[test]
    fn validates_project_media_and_blocks_symlinks_and_secrets() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("proj");
        fs::create_dir_all(project.join("test-results/login")).unwrap();
        fs::create_dir_all(project.join(".recode/captures")).unwrap();
        fs::create_dir_all(project.join(".ssh")).unwrap();
        fs::write(project.join("test-results/login/video.webm"), b"webm-data").unwrap();
        fs::write(project.join(".recode/captures/run1.mp4"), b"mp4-data").unwrap();
        fs::write(project.join(".recode/settings.json"), b"{}").unwrap();
        fs::write(project.join(".ssh/key.png"), b"fake").unwrap();

        let video = validate_media_path(&project, "./test-results/login/video.webm").unwrap();
        assert_eq!(video.clean_rel, "test-results/login/video.webm");
        assert_eq!(video.kind, MediaKind::Video);
        assert_eq!(video.mime, "video/webm");
        assert_eq!(video.bytes, 9);

        let capture = validate_media_path(&project, ".recode/captures/run1.mp4").unwrap();
        assert_eq!(capture.kind, MediaKind::Video);
        assert_eq!(capture.mime, "video/mp4");

        assert_eq!(
            validate_media_path(&project, "../outside.png"),
            Err(ProjectMediaError::BadPath)
        );
        assert_eq!(
            validate_media_path(&project, "/etc/passwd"),
            Err(ProjectMediaError::BadPath)
        );
        assert_eq!(
            validate_media_path(&project, ".ssh/key.png"),
            Err(ProjectMediaError::SensitivePath)
        );
        assert_eq!(
            validate_media_path(&project, ".recode/settings.json"),
            Err(ProjectMediaError::SensitivePath)
        );
        assert_eq!(
            validate_media_path(&project, "test-results/login/notes.txt"),
            Err(ProjectMediaError::UnsupportedType)
        );

        let outside = temp.path().join("outside.webm");
        fs::write(&outside, b"outside").unwrap();
        symlink(&outside, project.join("test-results/login/linked.webm")).unwrap();
        assert_eq!(
            validate_media_path(&project, "test-results/login/linked.webm"),
            Err(ProjectMediaError::Missing)
        );
    }
}
