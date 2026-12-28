//! Capability-gated full-stack plugins API (`/api/plugins/*`, `/plugin-frame/*`, `/plugin/*`).
//!
//! Each plugin bundle is content-addressed by SHA-256 and runs in an opaque-origin double-iframe
//! sandbox ([`recode_press::csp::plugin_policy`]). The outer dashboard host authenticates API
//! requests and forwards sandboxed `postMessage` JSON-RPC calls to `POST /api/plugins/{id}/rpc`,
//! where every operation is fail-closed checked against the plugin's SHA-256-bound capability
//! grants.

mod rpc;
#[cfg(test)]
mod tests;

use crate::{
    CachedAsset, Shared, api_authenticated, asset_cached, host_matches, json_response,
    status_response,
};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use recode_core::Coded;
use recode_press::plugin::{
    InstalledPlugin, PluginError, PluginRegistry, describe_capability, pressing_plugin_manifest,
    validate_plugin_id,
};
use recode_press::plugin_store::PluginStore;
use recode_press::read::ListFilter;
use recode_press::{Press, PressingId, csp, serve};
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_OFFERS: usize = 24;

#[derive(Clone, Debug)]
struct PluginEvent {
    plugin_id: String,
    payload: String,
}

static PLUGIN_BUS: OnceLock<broadcast::Sender<PluginEvent>> = OnceLock::new();

fn event_bus() -> &'static broadcast::Sender<PluginEvent> {
    PLUGIN_BUS.get_or_init(|| {
        let (tx, _) = broadcast::channel(256);
        tx
    })
}

pub(super) fn emit_plugin_event(plugin_id: &str, kind: &str, detail: Value) {
    let payload = json!({
        "plugin_id": plugin_id,
        "kind": kind,
        "detail": detail,
        "ts_ms": now_ms(),
    })
    .to_string();
    let _ = event_bus().send(PluginEvent {
        plugin_id: plugin_id.to_owned(),
        payload,
    });
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/plugins", get(list_plugins))
        .route("/api/plugins/install", post(install_plugin))
        .route("/api/plugins/{id}/grants", post(update_grants))
        .route("/api/plugins/{id}/reload", post(reload_plugin))
        .route("/api/plugins/{id}/rpc", post(plugin_rpc))
        .route("/api/plugins/{id}/events", get(plugin_events))
        .route("/api/plugins/{id}", delete(remove_plugin))
        .route("/plugins.js", get(plugins_js))
        .route("/plugins.css", get(plugins_css))
        .route("/plugin-frame/{id}/{sha}/", get(plugin_frame))
        .route("/plugin/{id}/{sha}/", get(plugin_index))
        .route("/plugin/{id}/{sha}/{*path}", get(plugin_file))
}

pub(super) fn open_registry(state: &Shared) -> Result<PluginRegistry, PluginError> {
    let dirs = state
        .resolve_dirs()
        .ok_or_else(|| PluginError::Store("Recodeing data directory is unavailable".to_owned()))?;
    PluginRegistry::open(&dirs.data)
}

fn open_press_if_present(state: &Shared) -> Option<Press> {
    if state.config.intro.mode == "demo" {
        return None;
    }
    let dirs = state.resolve_dirs()?;
    let folder = recode_press::instance::paths(&dirs.data).dir;
    if !folder.join("pressings.db").is_file() {
        return None;
    }
    Press::open(&dirs.data).ok()
}

fn plugin_err_response(state: &Shared, err: &PluginError) -> Response {
    let status = match err {
        PluginError::NotFound(_) => StatusCode::NOT_FOUND,
        PluginError::CapabilityDenied { .. } | PluginError::Disabled(_) => StatusCode::FORBIDDEN,
        PluginError::InvalidManifest(_)
        | PluginError::InvalidId(_)
        | PluginError::InvalidCapability(_)
        | PluginError::Limit(_)
        | PluginError::Json(_) => StatusCode::BAD_REQUEST,
        PluginError::Io(_) | PluginError::Store(_) | PluginError::Press(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    json_response(
        state,
        status,
        json!({
            "ok": false,
            "error": err.code(),
            "message": err.to_string(),
        }),
    )
}

fn describe_caps(caps: &[String]) -> Vec<Value> {
    caps.iter()
        .map(|cap| json!({ "name": cap, "description": describe_capability(cap) }))
        .collect()
}

fn plugin_view(reg: &PluginRegistry, plugin: &InstalledPlugin) -> Value {
    let effective = plugin.effective_capabilities();
    let pending = plugin.pending_capabilities();
    let stats = if plugin.has_capability("storage") {
        PluginStore::open(reg, &plugin.id)
            .ok()
            .and_then(|s| s.stats().ok())
    } else {
        None
    };
    let frame_url = plugin
        .manifest
        .ui
        .as_ref()
        .map(|_| format!("/plugin-frame/{}/{}/", plugin.id, plugin.bundle_sha256));
    json!({
        "id": plugin.id,
        "manifest": plugin.manifest,
        "bundle_sha256": plugin.bundle_sha256,
        "bundle_sha_short": &plugin.bundle_sha256[..plugin.bundle_sha256.len().min(12)],
        "source": plugin.source,
        "enabled": plugin.enabled,
        "effective_capabilities": describe_caps(&effective),
        "pending_capabilities": describe_caps(&pending),
        "needs_approval": !pending.is_empty(),
        "frame_url": frame_url,
        "storage_stats": stats,
        "installed_ms": plugin.installed_ms,
        "updated_ms": plugin.updated_ms,
    })
}

fn scan_pressing_offers(state: &Shared, installed: &[InstalledPlugin]) -> Vec<Value> {
    let Some(press) = open_press_if_present(state) else {
        return Vec::new();
    };
    let filter = ListFilter {
        limit: MAX_OFFERS,
        ..ListFilter::default()
    };
    let Ok(list) = press.list(&filter) else {
        return Vec::new();
    };
    let mut offers = Vec::new();
    for summary in list {
        let Ok(Some(manifest)) = pressing_plugin_manifest(&press, &summary.id, summary.version)
        else {
            continue;
        };
        let already = installed.iter().any(|p| p.id == manifest.id);
        offers.push(json!({
            "pressing_id": summary.id.to_string(),
            "pressing_version": summary.version,
            "plugin_id": manifest.id,
            "title": manifest.title,
            "description": manifest.description,
            "capabilities": describe_caps(&manifest.capabilities),
            "installed": already,
        }));
    }
    offers
}

async fn list_plugins(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let st = Arc::clone(&state);
    let result = tokio::task::spawn_blocking(move || -> Result<Value, PluginError> {
        let reg = open_registry(&st)?;
        let plugins = reg.list()?;
        let views: Vec<Value> = plugins.iter().map(|p| plugin_view(&reg, p)).collect();
        let offers = scan_pressing_offers(&st, &plugins);
        Ok(json!({
            "ok": true,
            "plugins": views,
            "offers": offers,
        }))
    })
    .await;
    match result {
        Ok(Ok(body)) => json_response(&state, StatusCode::OK, body),
        Ok(Err(err)) => plugin_err_response(&state, &err),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Debug, Deserialize)]
struct InstallPluginReq {
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    pressing_id: Option<String>,
    #[serde(default)]
    approve: Vec<String>,
    #[serde(default = "default_true")]
    enable: bool,
}

fn default_true() -> bool {
    true
}

async fn install_plugin(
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
            json!({ "ok": false, "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<InstallPluginReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let st = Arc::clone(&state);
    let result = tokio::task::spawn_blocking(move || -> Result<(String, Value), PluginError> {
        let reg = open_registry(&st)?;
        let installed = if let Some(pid_raw) = req.pressing_id.as_deref().filter(|s| !s.is_empty())
        {
            let press = open_press_if_present(&st).ok_or_else(|| {
                PluginError::Store("pressings database is not available".to_owned())
            })?;
            let pid = PressingId::parse(pid_raw)?;
            reg.install_from_pressing(&press, &pid, &req.approve, req.enable)?
        } else if let Some(dir_raw) = req.dir.as_deref().filter(|s| !s.is_empty()) {
            let path = PathBuf::from(dir_raw);
            reg.install_from_dir(&path, &req.approve, req.enable)?
        } else {
            return Err(PluginError::InvalidManifest(
                "provide `dir` or `pressing_id`".to_owned(),
            ));
        };
        let view = plugin_view(&reg, &installed);
        Ok((installed.id, view))
    })
    .await;
    match result {
        Ok(Ok((id, view))) => {
            emit_plugin_event(&id, "installed", json!({ "id": id }));
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "plugin": view }),
            )
        }
        Ok(Err(err)) => plugin_err_response(&state, &err),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Debug, Default, Deserialize)]
struct UpdateGrantsReq {
    #[serde(default)]
    approve: Vec<String>,
    #[serde(default)]
    revoke: Vec<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn update_grants(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "ok": false, "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<UpdateGrantsReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let st = Arc::clone(&state);
    let pid = id.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, PluginError> {
        let reg = open_registry(&st)?;
        let updated = reg.update_grants(&pid, &req.approve, &req.revoke, req.enabled)?;
        Ok(plugin_view(&reg, &updated))
    })
    .await;
    match result {
        Ok(Ok(view)) => {
            emit_plugin_event(&id, "grants_updated", json!({ "id": id }));
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "plugin": view }),
            )
        }
        Ok(Err(err)) => plugin_err_response(&state, &err),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn reload_plugin(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let st = Arc::clone(&state);
    let pid = id.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, PluginError> {
        let reg = open_registry(&st)?;
        let press = open_press_if_present(&st);
        let reloaded = reg.reload(&pid, press.as_ref())?;
        Ok(plugin_view(&reg, &reloaded))
    })
    .await;
    match result {
        Ok(Ok(view)) => {
            emit_plugin_event(&id, "reloaded", json!({ "id": id }));
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "plugin": view }),
            )
        }
        Ok(Err(err)) => plugin_err_response(&state, &err),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Debug, Default, Deserialize)]
struct RemoveQuery {
    #[serde(default)]
    purge_data: bool,
}

async fn remove_plugin(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<RemoveQuery>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let st = Arc::clone(&state);
    let pid = id.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
        let reg = open_registry(&st)?;
        reg.remove(&pid, query.purge_data)
    })
    .await;
    match result {
        Ok(Ok(())) => {
            emit_plugin_event(&id, "removed", json!({ "id": id }));
            json_response(&state, StatusCode::OK, json!({ "ok": true, "id": id }))
        }
        Ok(Err(err)) => plugin_err_response(&state, &err),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Debug, Deserialize)]
struct RpcRequest {
    method: String,
    #[serde(default)]
    params: Value,
}

async fn plugin_rpc(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "ok": false, "error": "body_too_large" }),
        );
    }
    let Ok(req) = serde_json::from_slice::<RpcRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    match rpc::dispatch_rpc(Arc::clone(&state), id, req.method, req.params).await {
        Ok(result) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "result": result }),
        ),
        Err(err) => plugin_err_response(&state, &err),
    }
}

async fn plugin_events(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if validate_plugin_id(&id).is_err() {
        return status_response(&state, StatusCode::BAD_REQUEST);
    }
    let rx = event_bus().subscribe();
    let stream =
        futures_util::stream::unfold((rx, id, true), |(mut rx, target, first)| async move {
            if first {
                let ready = Event::default()
                    .event("ready")
                    .data(json!({ "plugin_id": target }).to_string());
                return Some((Ok::<Event, Infallible>(ready), (rx, target, false)));
            }
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.plugin_id == target => {
                        let msg = Event::default().event("plugin").data(ev.payload);
                        return Some((Ok::<Event, Infallible>(msg), (rx, target, false)));
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let resync = Event::default().event("resync").data("{}");
                        return Some((Ok::<Event, Infallible>(resync), (rx, target, false)));
                    }
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
        .into_response()
}

fn is_valid_sha256(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn request_origin(headers: &HeaderMap, state: &Shared) -> String {
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        for (h, orig) in state
            .cloud_access
            .allowed_hosts
            .iter()
            .zip(state.cloud_access.allowed_origins.iter())
        {
            if h.eq_ignore_ascii_case(host) {
                return orig.clone();
            }
        }
    }
    state.origin.clone()
}

/// Outer frame page isolating the plugin inside a nested opaque-origin sandbox iframe.
async fn plugin_frame(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, sha)): AxumPath<(String, String)>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Response {
    if !host_matches(&headers, &state) || validate_plugin_id(&id).is_err() || !is_valid_sha256(&sha)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let st = Arc::clone(&state);
    let pid = id.clone();
    let psha = sha.clone();
    let active = tokio::task::spawn_blocking(move || {
        open_registry(&st)
            .ok()
            .and_then(|r| r.get(&pid).ok())
            .is_some_and(|p| p.enabled && p.bundle_sha256 == psha && p.manifest.ui.is_some())
    })
    .await
    .unwrap_or(false);
    if !active {
        return StatusCode::NOT_FOUND.into_response();
    }
    let theme = serve::theme_of(query.as_deref()).unwrap_or("dark");
    let origin = request_origin(&headers, &state);
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Plugin</title><style>\
         html,body{{margin:0;height:100%;overflow:hidden;background:transparent;color-scheme:{theme}}}\
         iframe{{display:block;width:100%;height:100%;border:0;color-scheme:light}}</style></head><body>\
         <iframe title=\"Plugin\" sandbox=\"allow-scripts\" src=\"/plugin/{id}/{sha}/?theme={theme}\">\
         </iframe></body></html>"
    );
    let policy = format!(
        "default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; frame-src {origin}/plugin/{id}/{sha}/; \
         base-uri 'none'; form-action 'none'; frame-ancestors {origin}"
    );
    let Ok(policy) = HeaderValue::from_str(&policy) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    sandbox_response(
        page.into_bytes(),
        HeaderValue::from_static("text/html; charset=utf-8"),
        policy,
    )
}

async fn plugin_index(
    state: State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, sha)): AxumPath<(String, String)>,
    query: axum::extract::RawQuery,
) -> Response {
    if !host_matches(&headers, &state.0)
        || validate_plugin_id(&id).is_err()
        || !is_valid_sha256(&sha)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let st = Arc::clone(&state.0);
    let pid = id.clone();
    let entry = tokio::task::spawn_blocking(move || {
        open_registry(&st)
            .ok()
            .and_then(|r| r.get(&pid).ok())
            .and_then(|p| p.manifest.ui.map(|u| u.entry))
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| "index.html".to_owned());
    plugin_file(state, headers, AxumPath((id, sha, entry)), query).await
}

async fn plugin_file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, sha, path)): AxumPath<(String, String, String)>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Response {
    if !host_matches(&headers, &state) || validate_plugin_id(&id).is_err() || !is_valid_sha256(&sha)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let st = Arc::clone(&state);
    let pid = id.clone();
    let psha = sha.clone();
    let ppath = path.clone();
    let loaded = tokio::task::spawn_blocking(move || -> Option<(String, Vec<u8>, Vec<String>)> {
        let reg = open_registry(&st).ok()?;
        let plugin = reg.get(&pid).ok()?;
        if !plugin.enabled || plugin.bundle_sha256 != psha {
            return None;
        }
        let hosts = plugin.allowed_network_hosts();
        if ppath == "_sdk.js" {
            return Some((
                "text/javascript; charset=utf-8".to_owned(),
                include_bytes!("../ui/plugin-sdk.js").to_vec(),
                hosts,
            ));
        }
        let (media, bytes) = reg.read_bundle_file(&pid, &psha, &ppath).ok()?;
        Some((media, bytes, hosts))
    })
    .await
    .ok()
    .flatten();

    let Some((media_type, bytes, allowed_hosts)) = loaded else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let origin = request_origin(&headers, &state);
    let own_files = format!("{origin}/plugin/{id}/{sha}/");
    let policy_str = csp::plugin_policy(&own_files, &origin, &allowed_hosts);
    let Ok(policy) = HeaderValue::from_str(&policy_str) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let body = match serve::theme_of(query.as_deref()) {
        Some(theme) if media_type.starts_with("text/html") => serve::with_theme(bytes, theme),
        _ => bytes,
    };
    let ct = HeaderValue::from_str(&media_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let mut response = sandbox_response(body, ct, policy);
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

fn sandbox_response(body: Vec<u8>, media_type: HeaderValue, policy: HeaderValue) -> Response {
    let mut response = body.into_response();
    let out = response.headers_mut();
    out.insert(header::CONTENT_TYPE, media_type);
    out.insert(header::CONTENT_SECURITY_POLICY, policy);
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_DNS_PREFETCH_CONTROL, "off"),
    ] {
        out.insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn plugins_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset = CachedAsset::new("plugins.js", include_bytes!("../ui/plugins.js"));
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &ASSET)
}

async fn plugins_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset =
        CachedAsset::new("plugins.css", include_bytes!("../ui/plugins.css"));
    asset_cached(&headers, &state, "text/css; charset=utf-8", &ASSET)
}
