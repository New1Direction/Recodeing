//! Unified Coordinator Rail, Worktree Kanban Board, Human-Action Inbox, and Inline Diff Review API.
//!
//! Routes:
//! - `GET /api/coordinator/board` — Normalized Kanban view projecting Worktree Threads, Swarms,
//!   Walk Away runs, Field browser blockers, and pending plugin grants into 7 canonical lanes.
//! - `GET /api/coordinator/stream` — Live authenticated SSE stream notifying clients of board/inbox updates.
//! - `GET /api/inbox` & `POST /api/inbox/{id}/resolve` — Unified human-action queue across subsystems.
//! - `GET /api/changes/comments`, `POST /api/changes/comments`,
//!   `POST /api/changes/comments/{id}/resolve`, `DELETE /api/changes/comments/{id}` — Persisted
//!   `@file:line` inline diff review comments for `"workspace"` or any worktree thread.
//! - `POST /api/threads/{id}/send-back` — Sends unresolved `@file:line` review comments back to
//!   a fresh follow-up agent revision thread.
//! - `GET /coordinator.js` & `GET /coordinator.css` — Docked Coordinator Board & Review UI assets.

#[cfg(test)]
mod tests;

use crate::worktree_api::store::{WorktreeStore, WorktreeStoreError};
use crate::{
    CachedAsset, Shared, api_authenticated, asset_cached, json_response, labs, status_response,
    worktree_api,
};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use recode_core::Coded;
use recode_press::plugin::PluginRegistry;
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const MAX_BODY_BYTES: usize = 64 * 1024;

static BOARD_BUS: OnceLock<broadcast::Sender<String>> = OnceLock::new();

fn board_bus() -> &'static broadcast::Sender<String> {
    BOARD_BUS.get_or_init(|| {
        let (tx, _) = broadcast::channel(128);
        tx
    })
}

pub(crate) fn notify_board_change(kind: &str, id: &str) {
    let payload = json!({
        "kind": kind,
        "id": id,
        "ts_ms": now_ms(),
    })
    .to_string();
    let _ = board_bus().send(payload);
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/coordinator/board", get(get_board))
        .route("/api/coordinator/stream", get(stream_board))
        .route("/api/inbox", get(get_inbox))
        .route("/api/inbox/{id}/resolve", post(resolve_inbox_item))
        .route(
            "/api/changes/comments",
            get(list_comments).post(create_comment),
        )
        .route("/api/changes/comments/{id}/resolve", post(resolve_comment))
        .route("/api/changes/comments/{id}", delete(delete_comment))
        .route("/api/threads/{id}/send-back", post(send_back_thread))
        .route("/coordinator.js", get(coordinator_js))
        .route("/coordinator.css", get(coordinator_css))
}

fn open_wt_store(state: &Shared) -> Result<WorktreeStore, WorktreeStoreError> {
    let dirs = state.resolve_dirs().ok_or_else(|| {
        WorktreeStoreError::Invalid("Recodeing data directory is unavailable".to_owned())
    })?;
    WorktreeStore::open(&dirs.data)
}

fn store_err_response(state: &Shared, err: &WorktreeStoreError) -> Response {
    let status = match err {
        WorktreeStoreError::NotFound(_) => StatusCode::NOT_FOUND,
        WorktreeStoreError::Invalid(_) | WorktreeStoreError::Limit(_) => StatusCode::BAD_REQUEST,
        WorktreeStoreError::Io(_) | WorktreeStoreError::Sqlite(_) | WorktreeStoreError::Json(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    json_response(
        state,
        status,
        json!({ "ok": false, "error": err.code(), "message": err.to_string() }),
    )
}

fn worktree_lane(status: &str) -> &'static str {
    match status {
        "queued" | "pending" => "queued",
        "running" => "working",
        "verifying" => "verifying",
        "verified_ready" | "needs_review" | "completed" => "ready_review",
        "merged" => "merged",
        "rejected" | "cancelled" | "failed" | "interrupted" => "rejected",
        _ => "working",
    }
}

async fn collect_board_and_inbox(state: &Shared) -> (Vec<Value>, Vec<Value>) {
    state.worktree_manager.ensure_hydrated(state);
    let mut cards: Vec<Value> = Vec::new();
    let mut inbox: Vec<Value> = Vec::new();

    // 1. Worktree threads (persisted + live).
    let threads = state.worktree_manager.snapshot();
    let comment_counts = open_wt_store(state)
        .ok()
        .and_then(|s| s.list_comments(None, true).ok())
        .unwrap_or_default();

    for t in &threads {
        let lane = worktree_lane(&t.status);
        let open_comments = comment_counts
            .iter()
            .filter(|c| c.target_id == t.id)
            .count();
        cards.push(json!({
            "id": format!("worktree:{}", t.id),
            "item_id": t.id,
            "source": "worktree",
            "lane": lane,
            "title": t.title,
            "subtitle": format!("{} · +{} -{} ({} files)", t.branch, t.diff_added, t.diff_removed, t.diff_files),
            "status": t.status,
            "verify_status": t.verify_status,
            "review_status": t.review_status,
            "model": t.model,
            "branch": t.branch,
            "open_comments": open_comments,
            "updated_ms": t.updated_at_ms,
        }));
        if lane == "ready_review" {
            inbox.push(json!({
                "id": format!("worktree_review:{}", t.id),
                "kind": "worktree_review",
                "target_id": t.id,
                "title": format!("Review worktree: {}", t.title),
                "detail": format!("{} (+{} -{} across {} file(s), verify={})", t.branch, t.diff_added, t.diff_removed, t.diff_files, t.verify_status),
                "actions": ["merge", "reject", "inspect_diff"],
                "created_ms": t.updated_at_ms,
            }));
        }
    }

    // 2. Unresolved inline diff comments across workspace & worktrees.
    for c in &comment_counts {
        inbox.push(json!({
            "id": format!("diff_comment:{}", c.id),
            "kind": "diff_comment",
            "target_id": c.target_id,
            "comment_id": c.id,
            "title": format!("@{}:{}", c.file_path, c.line_num),
            "detail": c.body,
            "actions": ["resolve", "send_back"],
            "created_ms": c.created_ms,
        }));
    }

    // 3. Swarms.
    let (_active_swarm, swarms) = state.swarm_manager.list_summaries(state, false);
    for sw in swarms {
        let lane = if sw.working_count > 0 {
            "working"
        } else if sw.tasks_total > 0 && sw.tasks_done >= sw.tasks_total {
            "ready_review"
        } else {
            "queued"
        };
        cards.push(json!({
            "id": format!("swarm:{}", sw.id),
            "item_id": sw.id,
            "source": "swarm",
            "lane": lane,
            "title": sw.title,
            "subtitle": format!("{} working · {}/{} tasks", sw.working_count, sw.tasks_done, sw.tasks_total),
            "status": if sw.working_count > 0 { "working" } else { "idle" },
            "updated_ms": sw.updated_at_ms,
        }));
    }

    // 4. Walk Away runs (labs-feature safe via labs::walkaway_board_cards).
    for card in labs::walkaway_board_cards(state) {
        if card.get("lane").and_then(Value::as_str) == Some("needs_human") {
            inbox.push(json!({
                "id": format!("walkaway:{}", card["item_id"].as_str().unwrap_or("")),
                "kind": "walkaway_fuse",
                "target_id": card["item_id"],
                "title": format!("Walk Away needs attention: {}", card["title"].as_str().unwrap_or("")),
                "detail": card["subtitle"].as_str().unwrap_or(""),
                "actions": ["open_walkaway"],
                "created_ms": card["updated_ms"],
            }));
        }
        cards.push(card);
    }

    // 5. Pending plugin capability grants.
    if let Some(dirs) = state.resolve_dirs()
        && let Ok(reg) = PluginRegistry::open(&dirs.data)
        && let Ok(plugins) = reg.list()
    {
        for p in plugins {
            let pending = p.pending_capabilities();
            if !pending.is_empty() {
                let cap_list = pending.join(", ");
                cards.push(json!({
                    "id": format!("plugin:{}", p.id),
                    "item_id": p.id,
                    "source": "plugin",
                    "lane": "needs_human",
                    "title": format!("Plugin approval: {}", p.manifest.title),
                    "subtitle": format!("Requests: {cap_list}"),
                    "status": "needs_approval",
                    "updated_ms": p.updated_ms,
                }));
                inbox.push(json!({
                    "id": format!("plugin_grants:{}", p.id),
                    "kind": "plugin_grants",
                    "target_id": p.id,
                    "pending_capabilities": pending,
                    "title": format!("Approve capabilities for {}", p.manifest.title),
                    "detail": format!("Bundle {} requests: {cap_list}", &p.bundle_sha256[..p.bundle_sha256.len().min(12)]),
                    "actions": ["approve", "disable"],
                    "created_ms": p.updated_ms,
                }));
            }
        }
    }

    // 6. Field browser blockers.
    let field_snap = state
        .field_manager
        .snapshot_with_global_policy(&state.http_client, "ask")
        .await;
    if field_snap.get("running").and_then(Value::as_bool) == Some(true) {
        let mode = field_snap
            .get("control_mode")
            .and_then(Value::as_str)
            .unwrap_or("agent");
        let lane =
            if mode == "needs_human" || field_snap.get("blocker").is_some_and(|b| !b.is_null()) {
                "needs_human"
            } else {
                "working"
            };
        let url = field_snap.get("url").and_then(Value::as_str).unwrap_or("");
        let title = field_snap
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Field Browser");
        cards.push(json!({
            "id": "field:active",
            "item_id": "active",
            "source": "browser",
            "lane": lane,
            "title": title,
            "subtitle": format!("{mode} · {url}"),
            "status": mode,
            "updated_ms": now_ms(),
        }));
        if lane == "needs_human" {
            inbox.push(json!({
                "id": "field_blocker:active",
                "kind": "field_blocker",
                "target_id": "active",
                "title": format!("Browser needs human action: {title}"),
                "detail": url,
                "actions": ["open_browser"],
                "created_ms": now_ms(),
            }));
        }
    }

    (cards, inbox)
}

async fn get_board(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let (cards, inbox) = collect_board_and_inbox(&state).await;
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "lanes": ["queued", "working", "needs_human", "verifying", "ready_review", "merged", "rejected"],
            "cards": cards,
            "inbox_count": inbox.len(),
            "generated_ms": now_ms(),
        }),
    )
}

async fn stream_board(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let rx = board_bus().subscribe();
    let stream = futures_util::stream::unfold((rx, true), |(mut rx, first)| async move {
        if first {
            let ready = Event::default()
                .event("ready")
                .data(json!({ "ok": true }).to_string());
            return Some((Ok::<Event, Infallible>(ready), (rx, false)));
        }
        match rx.recv().await {
            Ok(payload) => {
                let ev = Event::default().event("board").data(payload);
                Some((Ok::<Event, Infallible>(ev), (rx, false)))
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let ev = Event::default().event("resync").data("{}");
                Some((Ok::<Event, Infallible>(ev), (rx, false)))
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
        .into_response()
}

async fn get_inbox(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let (_cards, inbox) = collect_board_and_inbox(&state).await;
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "items": inbox, "count": inbox.len() }),
    )
}

#[derive(Debug, Default, Deserialize)]
struct ResolveInboxReq {
    #[serde(default)]
    action: String,
}

async fn resolve_inbox_item(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req: ResolveInboxReq = if body.is_empty() {
        ResolveInboxReq::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    let Some((kind, target)) = id.split_once(':') else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_inbox_id" }),
        );
    };
    match kind {
        "plugin_grants" => {
            let Some(dirs) = state.resolve_dirs() else {
                return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
            };
            let Ok(reg) = PluginRegistry::open(&dirs.data) else {
                return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
            };
            let res = if req.action == "disable" {
                reg.set_enabled(target, false).map(|_| ())
            } else {
                reg.get(target).and_then(|p| {
                    let pending = p.pending_capabilities();
                    reg.update_grants(target, &pending, &[], Some(true))
                        .map(|_| ())
                })
            };
            match res {
                Ok(()) => {
                    notify_board_change("inbox_resolved", &id);
                    json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
                }
                Err(e) => json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "ok": false, "error": e.code(), "message": e.to_string() }),
                ),
            }
        }
        "diff_comment" => {
            let store = match open_wt_store(&state) {
                Ok(s) => s,
                Err(e) => return store_err_response(&state, &e),
            };
            if let Err(e) = store.set_comment_resolved(target, true) {
                return store_err_response(&state, &e);
            }
            notify_board_change("comment_resolved", target);
            json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
        }
        _ => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "unsupported_inbox_kind", "kind": kind }),
        ),
    }
}

#[derive(Debug, Default, Deserialize)]
struct CommentsQuery {
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    unresolved_only: bool,
}

async fn list_comments(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(query): Query<CommentsQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let store = match open_wt_store(&state) {
        Ok(s) => s,
        Err(e) => return store_err_response(&state, &e),
    };
    match store.list_comments(query.target_id.as_deref(), query.unresolved_only) {
        Ok(comments) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "comments": comments }),
        ),
        Err(e) => store_err_response(&state, &e),
    }
}

#[derive(Debug, Deserialize)]
struct CreateCommentReq {
    #[serde(default = "default_workspace_target")]
    target_id: String,
    file_path: String,
    #[serde(default)]
    line_num: u32,
    body: String,
}

fn default_workspace_target() -> String {
    "workspace".to_owned()
}

async fn create_comment(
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
    let Ok(req) = serde_json::from_slice::<CreateCommentReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let store = match open_wt_store(&state) {
        Ok(s) => s,
        Err(e) => return store_err_response(&state, &e),
    };
    match store.add_comment(&req.target_id, &req.file_path, req.line_num, &req.body) {
        Ok(comment) => {
            notify_board_change("comment_created", &comment.id);
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "comment": comment }),
            )
        }
        Err(e) => store_err_response(&state, &e),
    }
}

async fn resolve_comment(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let store = match open_wt_store(&state) {
        Ok(s) => s,
        Err(e) => return store_err_response(&state, &e),
    };
    match store.set_comment_resolved(&id, true) {
        Ok(()) => {
            notify_board_change("comment_resolved", &id);
            json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
        }
        Err(e) => store_err_response(&state, &e),
    }
}

async fn delete_comment(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let store = match open_wt_store(&state) {
        Ok(s) => s,
        Err(e) => return store_err_response(&state, &e),
    };
    match store.delete_comment(&id) {
        Ok(()) => {
            notify_board_change("comment_deleted", &id);
            json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
        }
        Err(e) => store_err_response(&state, &e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct SendBackReq {
    #[serde(default)]
    note: String,
    #[serde(default)]
    dry_run: bool,
}

async fn send_back_thread(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req: SendBackReq = if body.is_empty() {
        SendBackReq::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    state.worktree_manager.ensure_hydrated(&state);
    let Some(orig) = state
        .worktree_manager
        .snapshot()
        .into_iter()
        .find(|t| t.id == id)
    else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "ok": false, "error": "thread_not_found" }),
        );
    };
    let store = match open_wt_store(&state) {
        Ok(s) => s,
        Err(e) => return store_err_response(&state, &e),
    };
    let comments = store.list_comments(Some(&id), true).unwrap_or_default();
    if comments.is_empty() && req.note.trim().is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "no_feedback", "message": "Add at least one inline diff comment or reviewer note before sending back." }),
        );
    }
    let mut lines = vec![
        format!(
            "Revise worktree `{}` (branch `{}`) to address these inline review comments:",
            orig.title, orig.branch
        ),
        String::new(),
    ];
    for (idx, c) in comments.iter().enumerate() {
        lines.push(format!(
            "{}. @{}:{} — {}",
            idx + 1,
            c.file_path,
            c.line_num,
            c.body
        ));
    }
    if !req.note.trim().is_empty() {
        lines.push(String::new());
        lines.push(format!("Additional reviewer note: {}", req.note.trim()));
    }
    let prompt = lines.join("\n");
    if req.dry_run {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "prompt": prompt, "comment_count": comments.len() }),
        );
    }
    let title = format!("Revise: {}", orig.title);
    match worktree_api::spawn_plugin_thread(
        &state,
        prompt.clone(),
        Some(title),
        orig.isolated_worktree,
        orig.verify_command.clone(),
    )
    .await
    {
        Ok(new_thread) => {
            let _ = store.resolve_all_for_target(&id);
            notify_board_change("thread_sent_back", &new_thread.id);
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "ok": true,
                    "prompt": prompt,
                    "resolved_comments": comments.len(),
                    "thread": new_thread,
                }),
            )
        }
        Err(e) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": e.code(), "message": e.to_string() }),
        ),
    }
}

async fn coordinator_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset =
        CachedAsset::new("coordinator.js", include_bytes!("../ui/coordinator.js"));
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &ASSET)
}

async fn coordinator_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset =
        CachedAsset::new("coordinator.css", include_bytes!("../ui/coordinator.css"));
    asset_cached(&headers, &state, "text/css; charset=utf-8", &ASSET)
}
