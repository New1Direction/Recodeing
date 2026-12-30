//! Field, the dashboard's agent browser: an isolated Chrome driven over CDP, with Google WebMCP.
//! The name: a field recording is made outside the studio, and this browser is where the agent
//! works outside the project.
//!
//! Provides deep DOM / Shadow-DOM `@ref` targeting, multi-tab management, smart readiness,
//! non-blocking JS dialog handling, live console/network diagnostics, structured extraction,
//! optional visible/persistent sessions, and automatic HITL handoff on auth/human-verification gates.

use crate::Shared;
use axum::Json;
use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio::process::Child;
use tokio::sync::Mutex;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use url::Url;

mod actions;
mod browsing;
mod chrome;
mod folder;
mod memory;
mod page_scripts;
mod routine_run;
mod routines;
mod session;
mod stream;
mod tabs;
mod webmcp;

pub(crate) use browsing::validate_safe_url;
use chrome::{fetch_chrome_targets, find_chrome_binary, spawn_chrome_once};
use folder::field_dir;
pub(crate) use routines::store;

const VIEWPORT_WIDTH: f64 = 1280.0;
const VIEWPORT_HEIGHT: f64 = 800.0;

type CdpWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WebMcpToolView {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) source: String,
    pub(crate) read_only: bool,
    pub(crate) input_schema: Value,
}

fn origin_of(url: &str) -> String {
    match Url::parse(url) {
        Ok(u)
            if !u.origin().ascii_serialization().is_empty()
                && u.origin().ascii_serialization() != "null" =>
        {
            u.origin().ascii_serialization()
        }
        _ => String::new(),
    }
}

/// The folder of what Chrome keeps, which also decides what it does.
enum Profile {
    /// In the project, for the next session.
    Kept(PathBuf),
    /// Where no command can write. It goes with the session.
    Fresh(tempfile::TempDir),
}

impl Profile {
    fn fresh(state: &Shared) -> Result<Self, String> {
        let dirs = state.resolve_dirs();
        let dirs = dirs.ok_or("there is no folder for its profile: HOME is not set")?;
        let made = recode_gate::work_folder(&dirs.browser_profiles(), "recode-field-");
        let made = made.map_err(|e| format!("Failed creating the Field Chrome profile: {e}"))?;
        Ok(Self::Fresh(made))
    }

    fn path(&self) -> &Path {
        match self {
            Self::Kept(folder) => folder,
            Self::Fresh(folder) => folder.path(),
        }
    }

    fn is_kept(&self) -> bool {
        matches!(self, Self::Kept(_))
    }
}

struct FieldSession {
    child: Child,
    ws: CdpWs,
    next_id: u64,
    cdp_port: u16,
    active_target_id: String,
    profile: Profile,
    /// Keeps commands from the browser's DevTools port.
    _record: Option<recode_ext::own_servers::Record>,
    visible: bool,
    url: String,
    title: String,
    excerpt: String,
    control_mode: String,
    screenshot: Option<String>,
    webmcp_tools: Vec<WebMcpToolView>,
    interactive: Vec<Value>,
    headings: Vec<String>,
    links_count: usize,
    forms_count: usize,
    scroll: Value,
    blocker: Option<Value>,
    console_errors: Vec<Value>,
    network_errors: Vec<Value>,
    dialogs: Vec<Value>,
    last_extract: Option<Value>,
    viewport_w: f64,
    viewport_h: f64,
}

#[derive(Default)]
struct FieldInner {
    session: Option<FieldSession>,
    domain_policies: HashMap<String, String>,
    last_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct FieldManager {
    inner: Mutex<FieldInner>,
}

impl FieldManager {
    pub(crate) async fn latest_screenshot_data_url(&self) -> Option<String> {
        let mut guard = self.inner.lock().await;
        let session = guard.session.as_mut()?;
        if session.screenshot.is_none() {
            let _ = session.refresh_state().await;
        }
        session.screenshot.clone()
    }

    pub(crate) async fn stop(&self) {
        let session = {
            let mut guard = self.inner.lock().await;
            guard.session.take()
        };
        if let Some(mut s) = session {
            let _ = s.ws.close(None).await;
            let _ = s.child.kill().await;
            let _ = s.child.wait().await;
        }
    }

    /// `kept` is the folder of a profile that stays. Without one the session gets a fresh one.
    async fn ensure_started_with_opts(
        &self,
        state: &Shared,
        visible: bool,
        kept: Option<PathBuf>,
        restart_on_mismatch: bool,
    ) -> Result<(), String> {
        let need_restart = {
            let mut guard = self.inner.lock().await;
            if let Some(ref mut s) = guard.session {
                if let Ok(None) = s.child.try_wait() {
                    if restart_on_mismatch
                        && (s.visible != visible || s.profile.is_kept() != kept.is_some())
                    {
                        true
                    } else {
                        return Ok(());
                    }
                } else {
                    guard.session = None;
                    false
                }
            } else {
                false
            }
        };
        if need_restart {
            self.stop().await;
        }
        let Some(bin) = find_chrome_binary() else {
            return Err("Google Chrome / Chromium was not found on this machine.".to_string());
        };
        let mut last_err = String::new();
        for _attempt in 0..2 {
            let profile = match &kept {
                Some(folder) => Profile::Kept(folder.clone()),
                None => Profile::fresh(state)?,
            };
            match spawn_chrome_once(state, &bin, profile, visible).await {
                Ok(sess) => {
                    let mut guard = self.inner.lock().await;
                    guard.session = Some(sess);
                    guard.last_error = None;
                    return Ok(());
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }
        let mut guard = self.inner.lock().await;
        guard.last_error = Some(last_err.clone());
        Err(last_err)
    }

    async fn ensure_started(&self, state: &Shared) -> Result<(), String> {
        self.ensure_started_with_opts(state, false, None, false)
            .await
    }

    pub(crate) async fn snapshot_with_global_policy(
        &self,
        client: &reqwest::Client,
        global_policy: &str,
    ) -> Value {
        let (running, cdp_port, active_tid, base_payload) = {
            let guard = self.inner.lock().await;
            let chrome_available = find_chrome_binary().is_some();
            if let Some(ref s) = guard.session {
                let origin = origin_of(&s.url);
                let policy = if !origin.is_empty() {
                    guard
                        .domain_policies
                        .get(&origin)
                        .cloned()
                        .unwrap_or_else(|| global_policy.to_string())
                } else {
                    global_policy.to_string()
                };
                let val = json!({
                    "running": true,
                    "chrome_available": chrome_available,
                    "visible": s.visible,
                    "persistent_profile": s.profile.is_kept(),
                    "active_target_id": s.active_target_id,
                    "url": s.url,
                    "origin": origin,
                    "title": s.title,
                    "excerpt": s.excerpt,
                    "headings": s.headings,
                    "links_count": s.links_count,
                    "forms_count": s.forms_count,
                    "scroll": s.scroll,
                    "blocker": s.blocker,
                    "control_mode": s.control_mode,
                    "origin_policy": policy,
                    "screenshot": s.screenshot,
                    "webmcp_tools": s.webmcp_tools,
                    "interactive": s.interactive,
                    "console_errors": s.console_errors,
                    "network_errors": s.network_errors,
                    "dialogs": s.dialogs,
                    "extract": s.last_extract,
                    "viewport": { "width": s.viewport_w as u32, "height": s.viewport_h as u32 },
                    "last_error": guard.last_error
                });
                (true, s.cdp_port, s.active_target_id.clone(), val)
            } else {
                let val = json!({
                    "running": false,
                    "chrome_available": chrome_available,
                    "visible": false,
                    "persistent_profile": false,
                    "active_target_id": "",
                    "url": "",
                    "origin": "",
                    "title": "Field",
                    "excerpt": "",
                    "headings": [],
                    "links_count": 0,
                    "forms_count": 0,
                    "scroll": { "x": 0, "y": 0, "max_x": 0, "max_y": 0, "viewport_h": 800 },
                    "blocker": Value::Null,
                    "control_mode": "idle",
                    "origin_policy": global_policy,
                    "screenshot": Value::Null,
                    "webmcp_tools": [],
                    "interactive": [],
                    "tabs": [],
                    "console_errors": [],
                    "network_errors": [],
                    "dialogs": [],
                    "extract": Value::Null,
                    "last_error": guard.last_error
                });
                (false, 0, String::new(), val)
            }
        };

        let mut payload = base_payload;
        if running && cdp_port > 0 {
            let tabs = open_tabs(client, cdp_port, &active_tid).await;
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("tabs".to_string(), Value::Array(tabs));
            }
        }
        payload
    }

    async fn effective_policy_for_current(&self, global_policy: &str) -> (String, String, String) {
        let guard = self.inner.lock().await;
        if let Some(ref s) = guard.session {
            let origin = origin_of(&s.url);
            let policy = if !origin.is_empty() {
                guard
                    .domain_policies
                    .get(&origin)
                    .cloned()
                    .unwrap_or_else(|| global_policy.to_string())
            } else {
                global_policy.to_string()
            };
            (origin, policy, s.control_mode.clone())
        } else {
            (String::new(), global_policy.to_string(), "idle".to_string())
        }
    }
}

async fn open_tabs(client: &reqwest::Client, cdp_port: u16, active_tid: &str) -> Vec<Value> {
    fetch_chrome_targets(client, cdp_port)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
        .map(|t| {
            let tid = t
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            json!({
                "id": tid,
                "title": t.get("title").and_then(Value::as_str).unwrap_or("Tab"),
                "url": t.get("url").and_then(Value::as_str).unwrap_or(""),
                "active": tid == active_tid
            })
        })
        .collect()
}

fn global_browser_policy(state: &Shared) -> String {
    state
        .permission_state
        .lock()
        .map(|g| match g.browser_policy.as_str() {
            "allow_all" => "allow".to_string(),
            "deny" => "deny".to_string(),
            _ => "ask".to_string(),
        })
        .unwrap_or_else(|_| "ask".to_string())
}

/// The response when the project's Field folder cannot be had.
fn folder_error(err: String) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err })),
    )
        .into_response()
}

fn persistent_profile_dir(state: &Shared) -> Result<PathBuf, String> {
    field_dir(state).map(|dir| dir.join("chrome-profile"))
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/field/status", get(browsing::get_status))
        .route("/api/field/start", post(browsing::start_browser))
        .route("/api/field/stop", post(browsing::stop_browser))
        .route("/api/field/navigate", post(browsing::navigate_browser))
        .route("/api/field/action", post(actions::perform_action))
        .route(
            "/api/field/tabs",
            get(tabs::list_tabs).post(tabs::manage_tabs),
        )
        .route("/api/field/policy", post(browsing::set_origin_policy))
        .route("/api/field/webmcp", get(webmcp::get_webmcp))
        .route("/api/field/webmcp/call", post(webmcp::call_webmcp))
        .route(
            "/api/field/memory",
            get(memory::get_memory).post(memory::save_memory),
        )
        .route(
            "/api/field/routines",
            get(routines::get_routines).post(routines::save_routine),
        )
        .route("/api/field/routines/delete", post(routines::delete_routine))
        .route("/api/field/routines/run", post(routine_run::run_routine))
        .merge(stream::routes())
}
