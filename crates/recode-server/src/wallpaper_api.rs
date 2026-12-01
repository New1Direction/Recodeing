//! Live wallpapers for the dashboard: videos, images and self-contained HTML/WebGL pages.
//!
//! Files live in the user's own config directory (`Dirs::user_wallpapers`), never in a project,
//! so a cloned repository cannot supply one. The page lists, uploads, selects and deletes them
//! through the authenticated API below.
//!
//! A `<video>` or `<iframe>` cannot send the bearer token, so the page asks for a **ticket**: a
//! random, unguessable path that serves exactly one wallpaper file and nothing else. The
//! session token never appears in a URL.
//!
//! An HTML wallpaper is someone else's program. It is served with its own
//! `Content-Security-Policy` that sandboxes it into an opaque origin with scripts allowed and
//! every network request refused, so it can draw but cannot read the dashboard, the session
//! token, or anything over the network.
//!
//! Limits: a wallpaper can still use CPU, GPU and memory; the page pauses it when hidden but
//! cannot bound its cost. Browsers decide which video codecs play. A ticket lasts until the
//! dashboard exits. Uploads are held in memory while they are written.

use crate::{Shared, api_authenticated, host_matches, json_response, status_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Largest accepted upload.
pub(crate) const MAX_WALLPAPER_BYTES: usize = 256 * 1024 * 1024;
/// Largest accepted HTML wallpaper; these are read whole.
const MAX_HTML_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WALLPAPERS: usize = 64;
const MAX_TICKETS: usize = 128;
/// Most bytes returned for one ranged request; the browser asks again for the rest.
const MAX_RANGE_CHUNK: u64 = 4 * 1024 * 1024;
const SELECTION_FILE: &str = "selection.json";

/// What a file is, decided only by its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Video,
    Image,
    Html,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Video => "video",
            Kind::Image => "image",
            Kind::Html => "html",
        }
    }
}

/// The extension allowlist. Anything else is refused at upload and skipped when listing.
fn classify(file_name: &str) -> Option<(Kind, &'static str)> {
    let extension = Path::new(file_name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    Some(match extension.as_str() {
        "mp4" | "m4v" => (Kind::Video, "video/mp4"),
        "webm" => (Kind::Video, "video/webm"),
        "mov" => (Kind::Video, "video/quicktime"),
        "mkv" => (Kind::Video, "video/x-matroska"),
        "ogv" => (Kind::Video, "video/ogg"),
        "gif" => (Kind::Image, "image/gif"),
        "png" => (Kind::Image, "image/png"),
        "jpg" | "jpeg" => (Kind::Image, "image/jpeg"),
        "webp" => (Kind::Image, "image/webp"),
        "avif" => (Kind::Image, "image/avif"),
        "html" | "htm" => (Kind::Html, "text/html; charset=utf-8"),
        _ => return None,
    })
}

/// Reduce an uploaded name to a plain file name: letters, digits, `.`, `-`, `_`.
/// Returns `None` when nothing usable is left or the extension is not allowed.
fn safe_file_name(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(['.', '-']).to_string();
    if cleaned.is_empty() || cleaned.len() > 96 || cleaned == SELECTION_FILE {
        return None;
    }
    classify(&cleaned).map(|_| cleaned)
}

/// What the person chose, kept across launches. Unknown or out-of-range values are replaced
/// with defaults when read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Selection {
    /// `none`, `builtin:<id>` or `file:<name>`.
    pub(crate) source: String,
    /// Darkening over the wallpaper, 0 to 90 percent.
    pub(crate) dim: u8,
    /// Blur of the wallpaper in pixels, 0 to 40.
    pub(crate) blur: u8,
    /// Whether the wallpaper responds to what the agent is doing.
    pub(crate) reactive: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            source: "none".to_string(),
            dim: 35,
            blur: 0,
            reactive: true,
        }
    }
}

impl Selection {
    fn sanitized(self) -> Self {
        let source_ok = self.source == "none"
            || self
                .source
                .strip_prefix("builtin:")
                .is_some_and(|id| !id.is_empty() && id.len() <= 32 && id.bytes().all(is_id_byte))
            || self
                .source
                .strip_prefix("file:")
                .is_some_and(|name| safe_file_name(name).as_deref() == Some(name));
        Self {
            source: if source_ok {
                self.source
            } else {
                "none".to_string()
            },
            dim: self.dim.min(90),
            blur: self.blur.min(40),
            reactive: self.reactive,
        }
    }
}

fn is_id_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
}

/// Tickets handed to the page. Each maps to one wallpaper file name.
#[derive(Default)]
pub(crate) struct WallpaperManager {
    tickets: Mutex<HashMap<String, String>>,
}

fn wallpapers_dir(state: &Shared) -> Option<PathBuf> {
    state.resolve_dirs().map(|dirs| dirs.user_wallpapers())
}

fn unavailable(state: &Shared) -> Response {
    json_response(
        state,
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": "unavailable", "message": "No settings directory is available for wallpapers." }),
    )
}

fn bad_request(state: &Shared, message: &str) -> Response {
    json_response(
        state,
        StatusCode::BAD_REQUEST,
        json!({ "error": "bad_request", "message": message }),
    )
}

/// A regular file directly inside the wallpapers directory, never a symlink.
fn regular_file(dir: &Path, name: &str) -> Option<(PathBuf, u64)> {
    let path = dir.join(safe_file_name(name).filter(|clean| clean == name)?);
    let meta = fs::symlink_metadata(&path).ok()?;
    let len = meta.len();
    meta.file_type().is_file().then_some((path, len))
}

fn list_items(dir: &Path) -> Vec<serde_json::Value> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<(String, Kind, u64)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            let (kind, _) = classify(&name)?;
            let (_, bytes) = regular_file(dir, &name)?;
            Some((name, kind, bytes))
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items
        .into_iter()
        .take(MAX_WALLPAPERS)
        .map(|(name, kind, bytes)| json!({ "name": name, "kind": kind.as_str(), "bytes": bytes }))
        .collect()
}

fn read_selection(dir: &Path) -> Selection {
    fs::read_to_string(dir.join(SELECTION_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str::<Selection>(&raw).ok())
        .unwrap_or_default()
        .sanitized()
}

fn write_selection(dir: &Path, selection: &Selection) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|error| format!("Could not create wallpapers folder: {error}"))?;
    let body = serde_json::to_string_pretty(selection)
        .map_err(|error| format!("Could not encode selection: {error}"))?;
    fs::write(dir.join(SELECTION_FILE), body)
        .map_err(|error| format!("Could not save selection: {error}"))
}

pub(crate) async fn list_wallpapers(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dir) = wallpapers_dir(&state) else {
        return unavailable(&state);
    };
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "items": list_items(&dir),
            "selection": read_selection(&dir),
            "max_bytes": MAX_WALLPAPER_BYTES,
        }),
    )
}

#[derive(Deserialize)]
pub(crate) struct UploadQuery {
    name: String,
}

pub(crate) async fn upload_wallpaper(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<UploadQuery>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dir) = wallpapers_dir(&state) else {
        return unavailable(&state);
    };
    let Some(name) = safe_file_name(&query.name) else {
        return bad_request(
            &state,
            "Use a video (mp4, webm, mov, mkv, ogv), an image (gif, png, jpg, webp, avif) or a self-contained .html file.",
        );
    };
    if body.is_empty() || body.len() > MAX_WALLPAPER_BYTES {
        return bad_request(&state, "The file is empty or larger than 256 MB.");
    }
    if classify(&name).is_some_and(|(kind, _)| kind == Kind::Html)
        && body.len() as u64 > MAX_HTML_BYTES
    {
        return bad_request(&state, "An HTML wallpaper must be 8 MB or smaller.");
    }
    if list_items(&dir).len() >= MAX_WALLPAPERS && regular_file(&dir, &name).is_none() {
        return bad_request(&state, "The wallpaper library is full; delete one first.");
    }
    let written = fs::create_dir_all(&dir)
        .map_err(|error| format!("Could not create wallpapers folder: {error}"))
        .and_then(|()| {
            // Never write through a symlink left in the folder.
            match fs::symlink_metadata(dir.join(&name)) {
                Ok(meta) if !meta.file_type().is_file() => {
                    Err("A non-file entry with that name already exists.".to_string())
                }
                _ => fs::write(dir.join(&name), &body)
                    .map_err(|error| format!("Could not save the wallpaper: {error}")),
            }
        });
    match written {
        Ok(()) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "name": name, "items": list_items(&dir) }),
        ),
        Err(message) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "write_failed", "message": message }),
        ),
    }
}

pub(crate) async fn delete_wallpaper(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dir) = wallpapers_dir(&state) else {
        return unavailable(&state);
    };
    let Some((path, _)) = regular_file(&dir, &name) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "not_found", "message": "No such wallpaper." }),
        );
    };
    if let Err(error) = fs::remove_file(&path) {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "delete_failed", "message": format!("Could not delete: {error}") }),
        );
    }
    if let Ok(mut tickets) = state.wallpaper_manager.tickets.lock() {
        tickets.retain(|_, ticket_name| ticket_name != &name);
    }
    // A deleted wallpaper cannot stay selected.
    let selection = read_selection(&dir);
    if selection.source == format!("file:{name}") {
        let cleared = Selection {
            source: "none".to_string(),
            ..selection
        };
        if let Err(message) = write_selection(&dir, &cleared) {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "write_failed", "message": message }),
            );
        }
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "items": list_items(&dir), "selection": read_selection(&dir) }),
    )
}

pub(crate) async fn save_selection(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dir) = wallpapers_dir(&state) else {
        return unavailable(&state);
    };
    let Ok(selection) = serde_json::from_slice::<Selection>(&body) else {
        return bad_request(&state, "Expected source, dim, blur and reactive.");
    };
    let selection = selection.sanitized();
    if let Some(name) = selection.source.strip_prefix("file:")
        && regular_file(&dir, name).is_none()
    {
        return bad_request(&state, "That wallpaper is not in the library.");
    }
    match write_selection(&dir, &selection) {
        Ok(()) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "selection": selection }),
        ),
        Err(message) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "write_failed", "message": message }),
        ),
    }
}

/// Hand the page a path that serves this one file, so no secret goes into a media URL.
pub(crate) async fn create_ticket(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dir) = wallpapers_dir(&state) else {
        return unavailable(&state);
    };
    if regular_file(&dir, &name).is_none() {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "not_found", "message": "No such wallpaper." }),
        );
    }
    let mut secret = [0_u8; 24];
    if getrandom::fill(&mut secret).is_err() {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    }
    let ticket = hex::encode(secret);
    let Ok(mut tickets) = state.wallpaper_manager.tickets.lock() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    // One ticket per file is enough; a new request reuses it.
    if let Some((existing, _)) = tickets.iter().find(|(_, held)| *held == &name) {
        let existing = existing.clone();
        drop(tickets);
        return ticket_response(&state, &existing, &name);
    }
    if tickets.len() >= MAX_TICKETS {
        tickets.clear();
    }
    tickets.insert(ticket.clone(), name.clone());
    drop(tickets);
    ticket_response(&state, &ticket, &name)
}

fn ticket_response(state: &Shared, ticket: &str, name: &str) -> Response {
    let kind = classify(name).map_or("video", |(kind, _)| kind.as_str());
    json_response(
        state,
        StatusCode::OK,
        json!({ "ok": true, "url": format!("/wallpaper/t/{ticket}"), "kind": kind }),
    )
}

/// The policy an HTML wallpaper runs under: scripts and inline styles, no network, and an
/// opaque origin (`sandbox` without `allow-same-origin`) so it cannot reach the dashboard.
///
/// The dashboard's own origin is appended to `frame-ancestors` by [`html_wallpaper_csp`]. It is
/// named in full because `'self'` does not match once `sandbox` has made the page's origin
/// opaque, and the frame would then be refused.
const HTML_WALLPAPER_CSP_BASE: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' 'wasm-unsafe-eval' blob:; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; worker-src blob:; connect-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors";

fn html_wallpaper_csp(dashboard_origin: &str) -> String {
    format!("{HTML_WALLPAPER_CSP_BASE} {dashboard_origin}")
}

/// Media is only for this page: no scripts, no framing by anyone else.
const MEDIA_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

/// Parse a single `bytes=start-end` range against a file of `len` bytes.
fn parse_range(raw: &str, len: u64) -> Option<(u64, u64)> {
    let spec = raw.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let (start, end) = match (start.trim(), end.trim()) {
        ("", suffix) => {
            let count: u64 = suffix.parse().ok()?;
            (len.saturating_sub(count.min(len)), len - 1)
        }
        (start, "") => (start.parse().ok()?, len - 1),
        (start, end) => (start.parse().ok()?, end.parse::<u64>().ok()?.min(len - 1)),
    };
    (start <= end && start < len).then_some((start, end))
}

fn read_slice(path: &Path, start: u64, count: u64) -> std::io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = Vec::with_capacity(count as usize);
    file.take(count).read_to_end(&mut buffer)?;
    Ok(buffer)
}

/// Serve the one file a ticket names. Only the Host header is checked here: the ticket is the
/// credential, and it grants nothing but this file.
pub(crate) async fn serve_ticket(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(ticket): AxumPath<String>,
) -> Response {
    if !host_matches(&headers, &state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let name = state
        .wallpaper_manager
        .tickets
        .lock()
        .ok()
        .and_then(|tickets| tickets.get(&ticket).cloned());
    let located = name.as_deref().and_then(|name| {
        let dir = wallpapers_dir(&state)?;
        let (path, len) = regular_file(&dir, name)?;
        let (kind, content_type) = classify(name)?;
        Some((path, len, kind, content_type))
    });
    let Some((path, len, kind, content_type)) = located else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if kind == Kind::Html && len > MAX_HTML_BYTES {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }

    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .filter(|_| kind != Kind::Html)
        .and_then(|raw| parse_range(raw, len));
    // Without a range the whole file is sent, except that large media always starts ranged.
    let (start, end, partial) = match range {
        Some((start, end)) => (start, end.min(start + MAX_RANGE_CHUNK - 1), true),
        None if len > MAX_RANGE_CHUNK && kind == Kind::Video => (0, MAX_RANGE_CHUNK - 1, true),
        None => (0, len.saturating_sub(1), false),
    };
    let count = if len == 0 { 0 } else { end - start + 1 };
    let body = match tokio::task::spawn_blocking(move || read_slice(&path, start, count)).await {
        Ok(Ok(body)) => body,
        _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    let status = if partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let mut response = (status, body).into_response();
    let out = response.headers_mut();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    out.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    out.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let policy = if kind == Kind::Html {
        html_wallpaper_csp(&state.origin)
    } else {
        MEDIA_CSP.to_string()
    };
    if let Ok(value) = HeaderValue::from_str(&policy) {
        out.insert(header::CONTENT_SECURITY_POLICY, value);
    }
    if partial && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")) {
        out.insert(header::CONTENT_RANGE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_media_and_html_extensions_are_accepted() {
        assert_eq!(
            safe_file_name("Rain Loop.MP4").as_deref(),
            Some("Rain-Loop.MP4")
        );
        assert_eq!(
            safe_file_name("../../etc/passwd.html").as_deref(),
            Some("passwd.html")
        );
        assert_eq!(
            safe_file_name("C:\\clips\\sea.webm").as_deref(),
            Some("sea.webm")
        );
        assert_eq!(
            safe_file_name("shader.html").as_deref(),
            Some("shader.html")
        );
        assert!(safe_file_name("run.sh").is_none());
        assert!(safe_file_name("page.svg").is_none());
        assert!(safe_file_name("noextension").is_none());
        assert!(safe_file_name("").is_none());
        assert!(safe_file_name("selection.json").is_none());
        assert!(safe_file_name(&format!("{}.mp4", "a".repeat(200))).is_none());
    }

    #[test]
    fn ranges_are_parsed_and_clamped_to_the_file() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=900-", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=0-5000", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=1000-1001", 1000), None);
        assert_eq!(parse_range("bytes=5-2", 1000), None);
        assert_eq!(parse_range("bytes=0-1,5-9", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
        assert_eq!(parse_range("bytes=0-1", 0), None);
    }

    #[test]
    fn a_stored_selection_is_sanitized_when_read() {
        let wild = Selection {
            source: "file:../../secret.mp4".to_string(),
            dim: 255,
            blur: 255,
            reactive: false,
        }
        .sanitized();
        assert_eq!(wild.source, "none");
        assert_eq!((wild.dim, wild.blur), (90, 40));
        let fine = Selection {
            source: "builtin:aurora".to_string(),
            ..Selection::default()
        }
        .sanitized();
        assert_eq!(fine.source, "builtin:aurora");
        let file = Selection {
            source: "file:sea.webm".to_string(),
            ..Selection::default()
        }
        .sanitized();
        assert_eq!(file.source, "file:sea.webm");
    }

    #[test]
    fn an_html_wallpaper_is_sandboxed_offline_and_framed_only_by_the_dashboard() {
        let policy = html_wallpaper_csp("http://127.0.0.1:4321");
        assert!(policy.starts_with("sandbox allow-scripts;"));
        assert!(!policy.contains("allow-same-origin"));
        assert!(policy.contains("connect-src 'none'"));
        assert!(policy.contains("default-src 'none'"));
        assert!(policy.ends_with("frame-ancestors http://127.0.0.1:4321"));
    }
}
