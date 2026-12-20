//! Live Multiplayer Shared Thread Links & Team File-Tour Comments (`/shared/{token}`,
//! `/api/multiplayer/*`).
//!
//! Host endpoints require `api_authenticated`. Guest endpoints (`/shared/{token}` and
//! `/api/multiplayer/public/{token}/*`) authenticate strictly via a 128-bit room capability token
//! (`mp_...`) scoped to that single shared thread + File Tour, never exposing the host session
//! token or administrative endpoints.

use crate::chat_visuals_assets::file_tour_api::{self, FileTourPayload};
use crate::{CachedAsset, Shared, api_authenticated, asset_cached, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_ROOMS: usize = 24;
const MAX_MESSAGES: usize = 120;
const MAX_COMMENTS: usize = 200;
const PEER_TTL_SECS: u64 = 45;

static SHARED_ROOM_JS: CachedAsset =
    CachedAsset::new("shared-room.js", include_bytes!("../ui/shared-room.js"));
static MULTIPLAYER_JS: CachedAsset =
    CachedAsset::new("multiplayer.js", include_bytes!("../ui/multiplayer.js"));
static ORB_FLEET_JS: CachedAsset =
    CachedAsset::new("orb-fleet.js", include_bytes!("../ui/orb-fleet.js"));
static CLOUD_MP_CSS: CachedAsset = CachedAsset::new(
    "cloud-multiplayer.css",
    include_bytes!("../ui/cloud-multiplayer.css"),
);

struct Hub {
    rooms: Mutex<Vec<MultiplayerRoom>>,
    tx: broadcast::Sender<String>,
}

static HUB: OnceLock<Hub> = OnceLock::new();

fn hub() -> &'static Hub {
    HUB.get_or_init(|| {
        let (tx, _) = broadcast::channel(128);
        Hub {
            rooms: Mutex::new(Vec::new()),
            tx,
        }
    })
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/orb-fleet.js", get(serve_orb_fleet_js))
        .route("/multiplayer.js", get(serve_multiplayer_js))
        .route("/shared-room.js", get(serve_shared_room_js))
        .route("/cloud-multiplayer.css", get(serve_cloud_mp_css))
        .route("/shared/{token}", get(serve_shared_room_html))
        .route("/api/multiplayer/rooms", get(list_rooms).post(create_room))
        .route("/api/multiplayer/rooms/{id}", delete(close_room))
        .route("/api/multiplayer/rooms/{id}/sync", post(sync_host_thread))
        .route(
            "/api/multiplayer/rooms/{id}/ack-steer",
            post(ack_steer_messages),
        )
        .route("/api/multiplayer/public/{token}", get(get_public_room))
        .route(
            "/api/multiplayer/public/{token}/events",
            get(stream_room_events),
        )
        .route(
            "/api/multiplayer/public/{token}/presence",
            post(post_presence),
        )
        .route(
            "/api/multiplayer/public/{token}/comments",
            post(post_comment),
        )
        .route(
            "/api/multiplayer/public/{token}/messages",
            post(post_co_steer),
        )
}

async fn serve_orb_fleet_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &ORB_FLEET_JS,
    )
}
async fn serve_multiplayer_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &MULTIPLAYER_JS,
    )
}
async fn serve_shared_room_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &SHARED_ROOM_JS,
    )
}
async fn serve_cloud_mp_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &CLOUD_MP_CSS)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SharedMessage {
    id: String,
    author: String,
    role: String,
    text: String,
    created_unix: u64,
    #[serde(default)]
    pending_steer: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TourComment {
    id: String,
    author: String,
    path: String,
    line: usize,
    chapter: String,
    body: String,
    resolved: bool,
    created_unix: u64,
}

#[derive(Clone, Debug, Serialize)]
struct PeerPresence {
    name: String,
    last_seen_unix: u64,
}

#[derive(Clone, Debug, Serialize)]
struct MultiplayerRoom {
    id: String,
    token: String,
    title: String,
    permission: String, // "comment" | "co_steer"
    range: String,
    project_name: String,
    messages: Vec<SharedMessage>,
    comments: Vec<TourComment>,
    #[serde(skip)]
    peers: HashMap<String, u64>,
    tour: Option<FileTourPayload>,
    created_unix: u64,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_token(prefix: &str, bytes_len: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{prefix}-{}", now_unix()).as_bytes());
    let mut rnd = [0u8; 32];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && std::io::Read::read_exact(&mut f, &mut rnd).is_ok()
    {
        hasher.update(rnd);
    } else {
        hasher.update(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos().to_le_bytes())
                .unwrap_or([0u8; 16]),
        );
    }
    let d = hasher.finalize();
    let mut out = String::with_capacity(bytes_len * 2);
    for b in d.iter().take(bytes_len) {
        let hi = b >> 4;
        let lo = b & 0x0f;
        out.push(char::from(if hi < 10 { b'0' + hi } else { b'a' + hi - 10 }));
        out.push(char::from(if lo < 10 { b'0' + lo } else { b'a' + lo - 10 }));
    }
    format!("{prefix}_{out}")
}

fn active_peers(peers: &HashMap<String, u64>) -> Vec<PeerPresence> {
    let cutoff = now_unix().saturating_sub(PEER_TTL_SECS);
    let mut list: Vec<PeerPresence> = peers
        .iter()
        .filter(|(_, ts)| **ts >= cutoff)
        .map(|(k, ts)| PeerPresence {
            name: k.clone(),
            last_seen_unix: *ts,
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

fn room_summary_json(r: &MultiplayerRoom, include_token: bool) -> serde_json::Value {
    let peers = active_peers(&r.peers);
    let pending_steers: Vec<&SharedMessage> =
        r.messages.iter().filter(|m| m.pending_steer).collect();
    json!({
        "id": r.id,
        "token": if include_token { r.token.as_str() } else { "" },
        "share_path": if include_token { format!("/shared/{}", r.token) } else { String::new() },
        "title": r.title,
        "permission": r.permission,
        "range": r.range,
        "project_name": r.project_name,
        "peers": peers,
        "peer_count": peers.len(),
        "messages": r.messages,
        "comments": r.comments,
        "pending_steers": pending_steers,
        "tour": r.tour,
        "created_unix": r.created_unix,
    })
}

async fn serve_shared_room_html(AxumPath(token): AxumPath<String>) -> Response {
    let exists = hub()
        .rooms
        .lock()
        .map(|rooms| rooms.iter().any(|r| r.token == token))
        .unwrap_or(false);
    if !exists {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Shared Multiplayer room not found or closed by host.",
        )
            .into_response();
    }
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Recodeing · Live Multiplayer Thread &amp; File Tour</title>
  <link rel="stylesheet" href="/dashboard.css" />
  <link rel="stylesheet" href="/rebot-home.css" />
  <link rel="stylesheet" href="/cloud-multiplayer.css" />
  <script src="/shared-room.js" defer></script>
</head>
<body class="mp-standalone-body">
  <main id="mp-shared-root" class="mp-shared-root"></main>
</body>
</html>"#;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        html,
    )
        .into_response()
}

async fn list_rooms(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let list: Vec<serde_json::Value> = hub()
        .rooms
        .lock()
        .map(|rooms| rooms.iter().map(|r| room_summary_json(r, true)).collect())
        .unwrap_or_default();
    json_response(&state, StatusCode::OK, json!({ "rooms": list }))
}

#[derive(Debug, Deserialize)]
struct CreateRoomReq {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    permission: Option<String>,
    #[serde(default)]
    range: Option<String>,
    #[serde(default)]
    messages: Vec<HostEntryInput>,
}

#[derive(Debug, Deserialize)]
struct HostEntryInput {
    role: String,
    text: String,
}

async fn create_room(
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
    let Ok(req) = serde_json::from_slice::<CreateRoomReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let perm = match req.permission.as_deref() {
        Some("co_steer") => "co_steer",
        _ => "comment",
    };
    let range =
        file_tour_api::validate_range(req.range.as_deref()).unwrap_or_else(|_| "working".into());
    let tour = file_tour_api::generate_tour_for_project(&state, &range, false)
        .await
        .ok();
    let proj_path = state.current_project();
    let project_name = proj_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Workspace")
        .to_owned();
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(100).collect::<String>())
        .unwrap_or_else(|| format!("{project_name} · Live Review"));

    let now = now_unix();
    let initial_msgs: Vec<SharedMessage> = req
        .messages
        .into_iter()
        .take(40)
        .enumerate()
        .map(|(i, m)| SharedMessage {
            id: format!("m_{now}_{i}"),
            author: if m.role == "user" {
                "Host".into()
            } else {
                "Recodeing".into()
            },
            role: m.role,
            text: redact_string(&m.text).0.chars().take(2400).collect(),
            created_unix: now,
            pending_steer: false,
        })
        .collect();

    let room = MultiplayerRoom {
        id: random_token("rm", 6),
        token: random_token("mp", 16),
        title,
        permission: perm.into(),
        range,
        project_name,
        messages: initial_msgs,
        comments: Vec::new(),
        peers: HashMap::new(),
        tour,
        created_unix: now,
    };
    let summary = room_summary_json(&room, true);
    if let Ok(mut rooms) = hub().rooms.lock() {
        rooms.insert(0, room);
        rooms.truncate(MAX_ROOMS);
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "room": summary }),
    )
}

async fn close_room(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut removed_tok = None;
    if let Ok(mut rooms) = hub().rooms.lock()
        && let Some(pos) = rooms.iter().position(|r| r.id == id)
    {
        removed_tok = Some(rooms.remove(pos).token);
    }
    if let Some(tok) = removed_tok {
        let _ = hub().tx.send(tok);
    }
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}

#[derive(Debug, Deserialize)]
struct SyncThreadReq {
    #[serde(default)]
    messages: Vec<HostEntryInput>,
    #[serde(default)]
    refresh_tour: bool,
}

async fn sync_host_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<SyncThreadReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let range_opt = hub()
        .rooms
        .lock()
        .ok()
        .and_then(|rooms| rooms.iter().find(|r| r.id == id).map(|r| r.range.clone()));
    let Some(range) = range_opt else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    let new_tour = if req.refresh_tour {
        file_tour_api::generate_tour_for_project(&state, &range, false)
            .await
            .ok()
    } else {
        None
    };

    let mut notify_tok = None;
    let now = now_unix();
    if let Ok(mut rooms) = hub().rooms.lock()
        && let Some(room) = rooms.iter_mut().find(|r| r.id == id)
    {
        if !req.messages.is_empty() {
            let pending: Vec<SharedMessage> = room
                .messages
                .iter()
                .filter(|m| m.pending_steer)
                .cloned()
                .collect();
            let mut synced: Vec<SharedMessage> = req
                .messages
                .into_iter()
                .take(60)
                .enumerate()
                .map(|(i, m)| SharedMessage {
                    id: format!("s_{now}_{i}"),
                    author: if m.role == "user" {
                        "Host".into()
                    } else {
                        "Recodeing".into()
                    },
                    role: m.role,
                    text: redact_string(&m.text).0.chars().take(2400).collect(),
                    created_unix: now,
                    pending_steer: false,
                })
                .collect();
            synced.extend(pending);
            room.messages = synced;
        }
        if let Some(t) = new_tour {
            room.tour = Some(t);
        }
        notify_tok = Some(room.token.clone());
    }
    if let Some(tok) = notify_tok {
        let _ = hub().tx.send(tok);
    }
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}

async fn ack_steer_messages(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let mut tok = None;
    if let Ok(mut rooms) = hub().rooms.lock()
        && let Some(room) = rooms.iter_mut().find(|r| r.id == id)
    {
        for m in &mut room.messages {
            m.pending_steer = false;
        }
        tok = Some(room.token.clone());
    }
    if let Some(t) = tok {
        let _ = hub().tx.send(t);
    }
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}

async fn get_public_room(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
) -> Response {
    let found = hub().rooms.lock().ok().and_then(|rooms| {
        rooms
            .iter()
            .find(|r| r.token == token)
            .map(|r| room_summary_json(r, false))
    });
    match found {
        Some(data) => json_response(&state, StatusCode::OK, data),
        None => status_response(&state, StatusCode::NOT_FOUND),
    }
}

async fn stream_room_events(
    AxumPath(token): AxumPath<String>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let mut rx = hub().tx.subscribe();
    let stream = async_stream_loop(token, &mut rx);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

fn async_stream_loop(
    token: String,
    rx: &mut broadcast::Receiver<String>,
) -> impl futures_util::Stream<Item = Result<Event, Infallible>> + use<> {
    let owned_rx = rx.resubscribe();
    futures_util::stream::unfold((token, owned_rx, true), |(tok, mut r, first)| async move {
        if first {
            return Some((Ok(Event::default().data("sync")), (tok, r, false)));
        }
        loop {
            match r.recv().await {
                Ok(changed_tok) if changed_tok == tok => {
                    return Some((Ok(Event::default().data("sync")), (tok, r, false)));
                }
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    return Some((Ok(Event::default().data("sync")), (tok, r, false)));
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

#[derive(Debug, Deserialize)]
struct PresenceReq {
    name: String,
}

async fn post_presence(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    body: Bytes,
) -> Response {
    let Ok(req) = serde_json::from_slice::<PresenceReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let clean_name: String = req
        .name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(36)
        .collect();
    if clean_name.is_empty() {
        return status_response(&state, StatusCode::BAD_REQUEST);
    }
    let mut ok = false;
    if let Ok(mut rooms) = hub().rooms.lock()
        && let Some(room) = rooms.iter_mut().find(|r| r.token == token)
    {
        if room.peers.len() < 32 || room.peers.contains_key(&clean_name) {
            room.peers.insert(clean_name, now_unix());
        }
        ok = true;
    }
    if !ok {
        return status_response(&state, StatusCode::NOT_FOUND);
    }
    let _ = hub().tx.send(token);
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}

#[derive(Debug, Deserialize)]
struct CommentReq {
    author: String,
    path: String,
    #[serde(default)]
    line: usize,
    #[serde(default)]
    chapter: String,
    body: String,
}

async fn post_comment(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    body: Bytes,
) -> Response {
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<CommentReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let text = req.body.trim();
    if text.is_empty() || text.len() > 2000 {
        return status_response(&state, StatusCode::BAD_REQUEST);
    }
    let author: String = req
        .author
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(36)
        .collect();
    let comment = TourComment {
        id: random_token("c", 5),
        author: if author.is_empty() {
            "Teammate".into()
        } else {
            author.clone()
        },
        path: req.path.trim().chars().take(240).collect(),
        line: req.line.max(1),
        chapter: req.chapter.trim().chars().take(60).collect(),
        body: redact_string(text).0,
        resolved: false,
        created_unix: now_unix(),
    };
    let mut added = false;
    if let Ok(mut rooms) = hub().rooms.lock()
        && let Some(room) = rooms.iter_mut().find(|r| r.token == token)
    {
        if !author.is_empty() && room.peers.len() < 32 {
            room.peers.insert(author, now_unix());
        }
        room.comments.push(comment.clone());
        if room.comments.len() > MAX_COMMENTS {
            room.comments.remove(0);
        }
        added = true;
    }
    if !added {
        return status_response(&state, StatusCode::NOT_FOUND);
    }
    let _ = hub().tx.send(token);
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "comment": comment }),
    )
}

#[derive(Debug, Deserialize)]
struct CoSteerReq {
    author: String,
    text: String,
}

async fn post_co_steer(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    body: Bytes,
) -> Response {
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<CoSteerReq>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    let text = req.text.trim();
    if text.is_empty() || text.len() > 2000 {
        return status_response(&state, StatusCode::BAD_REQUEST);
    }
    let author: String = req
        .author
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(36)
        .collect();
    let msg = SharedMessage {
        id: random_token("cs", 5),
        author: if author.is_empty() {
            "Teammate".into()
        } else {
            author
        },
        role: "co_steer".into(),
        text: redact_string(text).0,
        created_unix: now_unix(),
        pending_steer: true,
    };
    let mut allowed = None;
    if let Ok(mut rooms) = hub().rooms.lock()
        && let Some(room) = rooms.iter_mut().find(|r| r.token == token)
    {
        if room.permission != "co_steer" {
            allowed = Some(false);
        } else {
            room.messages.push(msg.clone());
            if room.messages.len() > MAX_MESSAGES {
                room.messages.remove(0);
            }
            allowed = Some(true);
        }
    }
    match allowed {
        None => status_response(&state, StatusCode::NOT_FOUND),
        Some(false) => json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({ "error": "comment_only", "message": "This room is set to Observer + Comment." }),
        ),
        Some(true) => {
            let _ = hub().tx.send(token);
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "message": msg }),
            )
        }
    }
}
