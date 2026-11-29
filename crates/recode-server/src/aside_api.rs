//! First-party safe Agent Browser ("Recode Aside") via isolated Chrome CDP + Google WebMCP.

use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use url::Url;

const MAX_MEMORY_BYTES: usize = 64 * 1024;
const MAX_ROUTINES: usize = 32;
const VIEWPORT_WIDTH: f64 = 1280.0;
const VIEWPORT_HEIGHT: f64 = 800.0;

type CdpWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Preload script injected via `Page.addScriptToEvaluateOnNewDocument` so every
/// page tracks imperative `navigator.modelContext` tool registrations while keeping
/// native browser WebMCP intact if present.
const WEBMCP_PRELOAD_SCRIPT: &str = r#"(() => {
  if (window.__recodeWebMcpHooked) return;
  window.__recodeWebMcpHooked = true;
  const registry = new Map();
  window.__recodeWebMcpRegistry = registry;
  const recordTool = (def) => {
    if (!def || typeof def.name !== "string" || !def.name) return;
    registry.set(def.name, {
      name: def.name,
      description: typeof def.description === "string" ? def.description : "",
      inputSchema: def.inputSchema && typeof def.inputSchema === "object" ? def.inputSchema : { type: "object", properties: {} },
      execute: typeof def.execute === "function" ? def.execute : null,
      readOnlyHint: Boolean(def.annotations && def.annotations.readOnlyHint)
    });
  };
  const native = navigator.modelContext;
  if (native && typeof native === "object") {
    const origRegister = typeof native.registerTool === "function" ? native.registerTool.bind(native) : null;
    const origUnregister = typeof native.unregisterTool === "function" ? native.unregisterTool.bind(native) : null;
    const origProvide = typeof native.provideContext === "function" ? native.provideContext.bind(native) : null;
    const origClear = typeof native.clearContext === "function" ? native.clearContext.bind(native) : null;
    if (origRegister) {
      native.registerTool = (def) => { recordTool(def); return origRegister(def); };
    }
    if (origUnregister) {
      native.unregisterTool = (name) => { registry.delete(String(name || "")); return origUnregister(name); };
    }
    if (origProvide) {
      native.provideContext = (ctx) => {
        registry.clear();
        if (ctx && Array.isArray(ctx.tools)) ctx.tools.forEach(recordTool);
        return origProvide(ctx);
      };
    }
    if (origClear) {
      native.clearContext = () => { registry.clear(); return origClear(); };
    }
  } else {
    try {
      Object.defineProperty(navigator, "modelContext", {
        configurable: true,
        enumerable: true,
        value: {
          registerTool(def) { recordTool(def); },
          unregisterTool(name) { registry.delete(String(name || "")); },
          provideContext(ctx) {
            registry.clear();
            if (ctx && Array.isArray(ctx.tools)) ctx.tools.forEach(recordTool);
          },
          clearContext() { registry.clear(); }
        }
      });
    } catch {
      // Ignore read-only navigator environments.
    }
  }
})();"#;

/// Discover page title, text excerpt, WebMCP imperative/declarative tools, and interactive elements.
const DISCOVER_SCRIPT: &str = r#"(() => {
  const url = String(location.href || "");
  const title = String(document.title || "");
  const rawText = document.body ? String(document.body.innerText || "") : "";
  const excerpt = rawText.replace(/\s+/g, " ").trim().slice(0, 1800);
  const tools = [];
  const seen = new Set();
  if (window.__recodeWebMcpRegistry && typeof window.__recodeWebMcpRegistry.forEach === "function") {
    window.__recodeWebMcpRegistry.forEach((t) => {
      seen.add(t.name);
      tools.push({
        name: t.name,
        description: t.description || "",
        source: "imperative",
        read_only: Boolean(t.readOnlyHint),
        input_schema: t.inputSchema || { type: "object", properties: {} }
      });
    });
  }
  document.querySelectorAll("form[toolname]").forEach((form) => {
    const name = String(form.getAttribute("toolname") || "").trim();
    if (!name || seen.has(name)) return;
    seen.add(name);
    const props = {};
    const required = [];
    form.querySelectorAll("input, select, textarea").forEach((el) => {
      const fieldName = el.getAttribute("name") || el.getAttribute("id");
      if (!fieldName) return;
      const typeAttr = String(el.getAttribute("type") || "text").toLowerCase();
      if (typeAttr === "submit" || typeAttr === "button" || typeAttr === "hidden") return;
      props[fieldName] = {
        type: typeAttr === "number" || typeAttr === "range" ? "number" : typeAttr === "checkbox" ? "boolean" : "string",
        description: el.getAttribute("tooldescription") || el.getAttribute("aria-label") || el.getAttribute("placeholder") || fieldName
      };
      if (el.hasAttribute("required")) required.push(fieldName);
    });
    tools.push({
      name,
      description: String(form.getAttribute("tooldescription") || "Declarative HTML WebMCP form"),
      source: "declarative",
      read_only: String(form.getAttribute("method") || "get").toLowerCase() === "get",
      input_schema: { type: "object", properties: props, required }
    });
  });
  const interactive = [];
  document.querySelectorAll("a[href], button, input:not([type=hidden]), select, textarea").forEach((el) => {
    if (interactive.length >= 20) return;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const label = String(
      el.innerText || el.getAttribute("aria-label") || el.getAttribute("placeholder") || el.getAttribute("name") || el.tagName
    ).replace(/\s+/g, " ").trim().slice(0, 64);
    if (!label) return;
    interactive.push({
      tag: el.tagName.toLowerCase(),
      label,
      x: Math.round(rect.left + rect.width / 2),
      y: Math.round(rect.top + rect.height / 2)
    });
  });
  return { url, title, excerpt, webmcp_tools: tools, interactive };
})();"#;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WebMcpToolView {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) source: String,
    pub(crate) read_only: bool,
    pub(crate) input_schema: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RoutineStep {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) args: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AsideRoutine {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) steps: Vec<RoutineStep>,
}

/// Strict URL validator allowing only `http`/`https` and blocking link-local/cloud metadata targets.
pub(crate) fn validate_safe_url(raw: &str) -> Result<Url, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err("URL must be between 1 and 2048 characters.");
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Invalid URL format.")?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err("Only `http://` and `https://` URLs are allowed in Recode Aside.");
    }
    let Some(host) = parsed.host_str() else {
        return Err("URL must include a hostname.");
    };
    let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if lower == "metadata.google.internal"
        || lower == "metadata.goog"
        || lower.ends_with(".internal") && lower.contains("metadata")
    {
        return Err("Cloud metadata hosts are blocked in Recode Aside.");
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                let oct = v4.octets();
                if v4 == Ipv4Addr::new(169, 254, 169, 254) || (oct[0] == 169 && oct[1] == 254) {
                    return Err("Link-local and cloud metadata IPs are blocked.");
                }
            }
            IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                if (seg0 & 0xffc0) == 0xfe80 {
                    return Err("IPv6 link-local addresses are blocked.");
                }
            }
        }
    }
    Ok(parsed)
}

fn origin_of(url: &str) -> String {
    match Url::parse(url) {
        Ok(u) if !u.origin().ascii_serialization().is_empty() && u.origin().ascii_serialization() != "null" => {
            u.origin().ascii_serialization()
        }
        _ => String::new(),
    }
}

fn find_chrome_binary() -> Option<PathBuf> {
    if let Ok(override_path) = std::env::var("CHROME_BIN") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.exists() {
                return Some(p);
            }
        }
    }
    let mac_candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
    for c in mac_candidates {
        let p = Path::new(c);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    for name in ["google-chrome", "chromium", "chromium-browser"] {
        if let Ok(found) = which::which(name) {
            return Some(found);
        }
    }
    None
}

struct AsideSession {
    child: Child,
    ws: CdpWs,
    next_id: u64,
    profile_dir: PathBuf,
    url: String,
    title: String,
    excerpt: String,
    control_mode: String,
    screenshot: Option<String>,
    webmcp_tools: Vec<WebMcpToolView>,
    interactive: Vec<Value>,
}

impl AsideSession {
    async fn cdp_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id = self.next_id.saturating_add(1);
        let req_id = self.next_id;
        let msg = json!({
            "id": req_id,
            "method": method,
            "params": params
        });
        self.ws
            .send(WsMessage::Text(msg.to_string().into()))
            .await
            .map_err(|e| format!("CDP send error ({method}): {e}"))?;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(12);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("Timed out waiting for CDP `{method}` response."));
            }
            let next_msg = tokio::time::timeout(remaining, self.ws.next())
                .await
                .map_err(|_| format!("Timed out reading CDP `{method}`."))?;
            let Some(frame_res) = next_msg else {
                return Err(format!("CDP WebSocket closed during `{method}`."));
            };
            let frame = frame_res.map_err(|e| format!("CDP read error: {e}"))?;
            let text = match frame {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Ping(p) => {
                    let _ = self.ws.send(WsMessage::Pong(p)).await;
                    continue;
                }
                WsMessage::Close(_) => return Err("Chrome target closed.".to_string()),
                _ => continue,
            };
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if val.get("id").and_then(Value::as_u64) == Some(req_id) {
                if let Some(err) = val.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("CDP command error");
                    return Err(msg.to_string());
                }
                return Ok(val.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    async fn refresh_state(&mut self) -> Result<(), String> {
        let _ = self
            .cdp_call(
                "Runtime.evaluate",
                json!({
                    "expression": WEBMCP_PRELOAD_SCRIPT,
                    "returnByValue": true
                }),
            )
            .await;

        let eval = self
            .cdp_call(
                "Runtime.evaluate",
                json!({
                    "expression": DISCOVER_SCRIPT,
                    "awaitPromise": true,
                    "returnByValue": true
                }),
            )
            .await?;

        if let Some(val) = eval.get("result").and_then(|r| r.get("value")) {
            if let Some(u) = val.get("url").and_then(Value::as_str) {
                self.url = u.to_string();
            }
            if let Some(t) = val.get("title").and_then(Value::as_str) {
                self.title = t.to_string();
            }
            if let Some(ex) = val.get("excerpt").and_then(Value::as_str) {
                self.excerpt = ex.to_string();
            }
            self.webmcp_tools = val
                .get("webmcp_tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            Some(WebMcpToolView {
                                name: item.get("name")?.as_str()?.to_string(),
                                description: item
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                source: item
                                    .get("source")
                                    .and_then(Value::as_str)
                                    .unwrap_or("imperative")
                                    .to_string(),
                                read_only: item
                                    .get("read_only")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                input_schema: item
                                    .get("input_schema")
                                    .cloned()
                                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            self.interactive = val
                .get("interactive")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
        }

        let shot = self
            .cdp_call(
                "Page.captureScreenshot",
                json!({
                    "format": "jpeg",
                    "quality": 78
                }),
            )
            .await?;
        if let Some(b64) = shot.get("data").and_then(Value::as_str) {
            self.screenshot = Some(format!("data:image/jpeg;base64,{b64}"));
        }
        Ok(())
    }
}

#[derive(Default)]
struct AsideInner {
    session: Option<AsideSession>,
    domain_policies: HashMap<String, String>,
    last_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct AsideManager {
    inner: Mutex<AsideInner>,
}

async fn spawn_chrome_once(bin: &Path) -> Result<AsideSession, String> {
    let mut rand_bytes = [0_u8; 6];
    let _ = getrandom::fill(&mut rand_bytes);
    let profile_dir = std::env::temp_dir().join(format!("recode-aside-{}", hex::encode(rand_bytes)));
    std::fs::create_dir_all(&profile_dir)
        .map_err(|e| format!("Failed creating isolated Aside profile: {e}"))?;

    let mut child = Command::new(bin)
        .arg("--headless=new")
        .arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-gpu")
        .arg("--disable-background-networking")
        .arg(format!(
            "--window-size={},{}",
            VIEWPORT_WIDTH as u32, VIEWPORT_HEIGHT as u32
        ))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not spawn Chrome: {e}"))?;

    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill().await;
        let _ = std::fs::remove_dir_all(&profile_dir);
        return Err("Could not read Chrome DevTools output.".to_string());
    };

    let mut lines = BufReader::new(stderr).lines();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut ws_browser_url: Option<String> = None;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(400), lines.next_line()).await {
            Ok(Ok(Some(line))) => {
                if let Some(pos) = line.find("DevTools listening on ") {
                    let candidate = line[pos + "DevTools listening on ".len()..].trim();
                    if candidate.starts_with("ws://") {
                        ws_browser_url = Some(candidate.to_string());
                        break;
                    }
                }
            }
            Ok(Ok(None)) => break,
            Ok(Err(_)) => break,
            Err(_) => {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
            }
        }
    }

    let Some(browser_ws) = ws_browser_url else {
        let _ = child.kill().await;
        let _ = std::fs::remove_dir_all(&profile_dir);
        return Err("Chrome exited before exposing DevTools endpoint.".to_string());
    };

    let parsed_ws = Url::parse(&browser_ws).map_err(|_| "Invalid Chrome DevTools URL.".to_string())?;
    let port = parsed_ws
        .port()
        .ok_or_else(|| "Chrome DevTools URL missing port.".to_string())?;
    let targets_url = format!("http://127.0.0.1:{port}/json");

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let targets: Value = client
        .get(&targets_url)
        .send()
        .await
        .map_err(|e| format!("Failed listing Chrome targets: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Invalid Chrome target JSON: {e}"))?;

    let page_ws = targets
        .as_array()
        .and_then(|arr| {
            arr.iter().find(|t| {
                t.get("type").and_then(Value::as_str) == Some("page")
                    && t.get("webSocketDebuggerUrl").and_then(Value::as_str).is_some()
            })
        })
        .and_then(|t| t.get("webSocketDebuggerUrl").and_then(Value::as_str))
        .map(ToString::to_string)
        .ok_or_else(|| "Chrome did not expose an inspectable page target.".to_string())?;

    let (ws, _) = connect_async(&page_ws)
        .await
        .map_err(|e| format!("Could not connect to Chrome page WebSocket: {e}"))?;

    let mut session = AsideSession {
        child,
        ws,
        next_id: 0,
        profile_dir,
        url: "about:blank".to_string(),
        title: "New Agent Tab".to_string(),
        excerpt: String::new(),
        control_mode: "agent".to_string(),
        screenshot: None,
        webmcp_tools: Vec::new(),
        interactive: Vec::new(),
    };

    session.cdp_call("Page.enable", json!({})).await?;
    session.cdp_call("Runtime.enable", json!({})).await?;
    session
        .cdp_call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": WEBMCP_PRELOAD_SCRIPT }),
        )
        .await?;
    let _ = session.refresh_state().await;
    Ok(session)
}

impl AsideManager {
    pub(crate) async fn stop(&self) {
        let session = {
            let mut guard = self.inner.lock().await;
            guard.session.take()
        };
        if let Some(mut s) = session {
            let _ = s.ws.close(None).await;
            let _ = s.child.kill().await;
            let _ = s.child.wait().await;
            let _ = std::fs::remove_dir_all(&s.profile_dir);
        }
    }

    async fn ensure_started(&self) -> Result<(), String> {
        {
            let mut guard = self.inner.lock().await;
            if let Some(ref mut s) = guard.session {
                if let Ok(None) = s.child.try_wait() {
                    return Ok(());
                }
                let dead = guard.session.take();
                if let Some(d) = dead {
                    let _ = std::fs::remove_dir_all(&d.profile_dir);
                }
            }
        }
        let Some(bin) = find_chrome_binary() else {
            return Err("Google Chrome / Chromium was not found on this machine.".to_string());
        };
        let mut last_err = String::new();
        for _attempt in 0..2 {
            match spawn_chrome_once(&bin).await {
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

    async fn snapshot_with_global_policy(&self, global_policy: &str) -> Value {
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
            json!({
                "running": true,
                "chrome_available": chrome_available,
                "url": s.url,
                "origin": origin,
                "title": s.title,
                "excerpt": s.excerpt,
                "control_mode": s.control_mode,
                "origin_policy": policy,
                "screenshot": s.screenshot,
                "webmcp_tools": s.webmcp_tools,
                "interactive": s.interactive,
                "last_error": guard.last_error
            })
        } else {
            json!({
                "running": false,
                "chrome_available": chrome_available,
                "url": "",
                "origin": "",
                "title": "Recode Aside",
                "excerpt": "",
                "control_mode": "idle",
                "origin_policy": global_policy,
                "screenshot": Value::Null,
                "webmcp_tools": [],
                "interactive": [],
                "last_error": guard.last_error
            })
        }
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

fn aside_dir(state: &Shared) -> PathBuf {
    state.current_project().join(".recode").join("aside")
}

fn memory_path(state: &Shared) -> PathBuf {
    aside_dir(state).join("memory.md")
}

fn routines_path(state: &Shared) -> PathBuf {
    aside_dir(state).join("routines.json")
}

fn read_memory_file(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn read_routines_file(path: &Path) -> Vec<AsideRoutine> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<AsideRoutine>>(&raw).unwrap_or_default()
}

fn write_routines_file(path: &Path, routines: &[AsideRoutine]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Failed creating .recode/aside: {e}"))?;
    }
    let body = serde_json::to_string_pretty(routines)
        .map_err(|e| format!("Failed serializing routines: {e}"))?;
    std::fs::write(path, body).map_err(|e| format!("Failed writing routines: {e}"))
}

pub(crate) async fn get_status(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let policy = global_browser_policy(&state);
    Json(state.aside_manager.snapshot_with_global_policy(&policy).await).into_response()
}

#[derive(Deserialize)]
pub(crate) struct StartOrNavigateRequest {
    #[serde(default)]
    url: String,
}

pub(crate) async fn start_browser(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Option<Json<StartOrNavigateRequest>>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Err(err) = state.aside_manager.ensure_started().await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    if let Some(Json(req)) = body
        && !req.url.trim().is_empty()
    {
        return navigate_to_url(&state, &req.url).await;
    }
    let policy = global_browser_policy(&state);
    Json(state.aside_manager.snapshot_with_global_policy(&policy).await).into_response()
}

pub(crate) async fn stop_browser(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    state.aside_manager.stop().await;
    let policy = global_browser_policy(&state);
    Json(state.aside_manager.snapshot_with_global_policy(&policy).await).into_response()
}

async fn navigate_to_url(state: &Shared, raw_url: &str) -> Response {
    let valid_url = match validate_safe_url(raw_url) {
        Ok(u) => u,
        Err(msg) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response(),
    };
    let origin = valid_url.origin().ascii_serialization();
    let global = global_browser_policy(state);
    {
        let guard = state.aside_manager.inner.lock().await;
        if let Some(p) = guard.domain_policies.get(&origin)
            && p == "deny"
        {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": format!("Navigation blocked by origin policy (`deny`) for {origin}.") })),
            )
                .into_response();
        }
    }
    if let Err(err) = state.aside_manager.ensure_started().await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    {
        let mut guard = state.aside_manager.inner.lock().await;
        if let Some(ref mut s) = guard.session {
            if let Err(err) = s.cdp_call("Page.navigate", json!({ "url": valid_url.as_str() })).await
            {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": err })),
                )
                    .into_response();
            }
            tokio::time::sleep(std::time::Duration::from_millis(650)).await;
            if let Err(err) = s.refresh_state().await {
                guard.last_error = Some(err);
            }
        }
    }
    Json(
        state
            .aside_manager
            .snapshot_with_global_policy(&global)
            .await,
    )
    .into_response()
}

pub(crate) async fn navigate_browser(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<StartOrNavigateRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    navigate_to_url(&state, &body.url).await
}

#[derive(Deserialize)]
pub(crate) struct ActionRequest {
    action: String,
    x: Option<f64>,
    y: Option<f64>,
    delta_y: Option<f64>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    press_enter: bool,
}

pub(crate) async fn perform_action(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<ActionRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let global = global_browser_policy(&state);
    let act = body.action.trim().to_ascii_lowercase();
    {
        let mut guard = state.aside_manager.inner.lock().await;
        let Some(ref mut s) = guard.session else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Recode Aside browser is not started." })),
            )
                .into_response();
        };
        let res: Result<(), String> = async {
            match act.as_str() {
                "takeover" => {
                    s.control_mode = "takeover".to_string();
                    Ok(())
                }
                "release" | "resume" => {
                    s.control_mode = "agent".to_string();
                    Ok(())
                }
                "pause" => {
                    s.control_mode = "paused".to_string();
                    Ok(())
                }
                "reload" => {
                    s.cdp_call("Page.reload", json!({})).await?;
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    s.refresh_state().await
                }
                "back" | "forward" => {
                    let delta = if act == "back" { -1 } else { 1 };
                    s.cdp_call(
                        "Runtime.evaluate",
                        json!({ "expression": format!("history.go({delta}); true") }),
                    )
                    .await?;
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    s.refresh_state().await
                }
                "snapshot" => s.refresh_state().await,
                "click" => {
                    let x = body.x.unwrap_or(640.0).clamp(0.0, VIEWPORT_WIDTH);
                    let y = body.y.unwrap_or(400.0).clamp(0.0, VIEWPORT_HEIGHT);
                    s.cdp_call(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                    )
                    .await?;
                    s.cdp_call(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                    )
                    .await?;
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    s.refresh_state().await
                }
                "scroll" => {
                    let dy = body.delta_y.unwrap_or(320.0).clamp(-4000.0, 4000.0);
                    s.cdp_call(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseWheel", "x": 640.0, "y": 400.0, "deltaX": 0.0, "deltaY": dy }),
                    )
                    .await?;
                    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                    s.refresh_state().await
                }
                "type" => {
                    if !body.text.is_empty() {
                        s.cdp_call("Input.insertText", json!({ "text": body.text })).await?;
                    }
                    if body.press_enter {
                        s.cdp_call(
                            "Input.dispatchKeyEvent",
                            json!({ "type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13 }),
                        )
                        .await?;
                        s.cdp_call(
                            "Input.dispatchKeyEvent",
                            json!({ "type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13 }),
                        )
                        .await?;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                    s.refresh_state().await
                }
                _ => Err("Unsupported browser action.".to_string()),
            }
        }
        .await;
        if let Err(err) = res {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
        }
    }
    Json(
        state
            .aside_manager
            .snapshot_with_global_policy(&global)
            .await,
    )
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct PolicyRequest {
    origin: Option<String>,
    policy: String,
}

pub(crate) async fn set_origin_policy(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<PolicyRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let norm = match body.policy.trim().to_ascii_lowercase().as_str() {
        "ask" => "ask",
        "allow" | "allow_all" => "allow",
        "deny" | "block" => "deny",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Unsupported origin policy (use `ask`, `allow`, or `deny`)." })),
            )
                .into_response();
        }
    };
    let origin = body.origin.unwrap_or_default().trim().to_string();
    {
        let mut guard = state.aside_manager.inner.lock().await;
        let resolved_origin = if !origin.is_empty() {
            origin
        } else if let Some(ref s) = guard.session {
            origin_of(&s.url)
        } else {
            String::new()
        };
        if resolved_origin.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Open an http(s) site first or specify an origin." })),
            )
                .into_response();
        }
        guard
            .domain_policies
            .insert(resolved_origin, norm.to_string());
    }
    let global = global_browser_policy(&state);
    Json(
        state
            .aside_manager
            .snapshot_with_global_policy(&global)
            .await,
    )
    .into_response()
}

pub(crate) async fn get_webmcp(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    {
        let mut guard = state.aside_manager.inner.lock().await;
        if let Some(ref mut s) = guard.session {
            let _ = s.refresh_state().await;
        }
    }
    let global = global_browser_policy(&state);
    Json(
        state
            .aside_manager
            .snapshot_with_global_policy(&global)
            .await,
    )
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct WebMcpCallRequest {
    tool: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    approved: bool,
}

async fn execute_webmcp_inner(
    state: &Shared,
    tool_name: &str,
    args: &Value,
    approved: bool,
) -> Result<Value, (StatusCode, String)> {
    let global = global_browser_policy(state);
    let (origin, policy, control_mode) = state
        .aside_manager
        .effective_policy_for_current(&global)
        .await;

    if policy == "deny" {
        return Err((
            StatusCode::FORBIDDEN,
            format!("WebMCP tool execution blocked by `deny` policy for {origin}."),
        ));
    }
    if policy == "ask" && !approved && control_mode != "takeover" {
        return Ok(json!({
            "ok": false,
            "requires_approval": true,
            "origin": origin,
            "tool": tool_name,
            "message": format!("Approve invoking `{tool_name}` on {origin}?")
        }));
    }

    let tool_json = serde_json::to_string(tool_name).unwrap_or_else(|_| "\"\"".to_string());
    let args_json = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string());
    let expr = format!(
        r#"(async () => {{
          const toolName = {tool_json};
          const args = {args_json} || {{}};
          const reg = window.__recodeWebMcpRegistry;
          if (reg && reg.has(toolName)) {{
            const entry = reg.get(toolName);
            if (typeof entry.execute === "function") {{
              const res = await entry.execute(args);
              return {{ ok: true, source: "imperative", output: res === undefined ? null : res }};
            }}
          }}
          const forms = Array.from(document.querySelectorAll("form[toolname]"));
          const targetForm = forms.find((f) => String(f.getAttribute("toolname") || "").trim() === toolName);
          if (targetForm) {{
            Object.entries(args).forEach(([k, v]) => {{
              const field = targetForm.elements.namedItem(k);
              if (field && "value" in field) {{
                if (field.type === "checkbox") field.checked = Boolean(v);
                else field.value = String(v ?? "");
                field.dispatchEvent(new Event("input", {{ bubbles: true }}));
                field.dispatchEvent(new Event("change", {{ bubbles: true }}));
              }}
            }});
            if (typeof targetForm.requestSubmit === "function") targetForm.requestSubmit();
            else targetForm.submit();
            return {{ ok: true, source: "declarative", submitted: true }};
          }}
          return {{ ok: false, error: "WebMCP tool not found on active page: " + toolName }};
        }})()"#
    );

    let mut guard = state.aside_manager.inner.lock().await;
    let Some(ref mut s) = guard.session else {
        return Err((
            StatusCode::BAD_REQUEST,
            "Recode Aside browser is not running.".to_string(),
        ));
    };
    let eval = s
        .cdp_call(
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "awaitPromise": true,
                "returnByValue": true
            }),
        )
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let _ = s.refresh_state().await;

    let call_val = eval
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or_else(|| json!({ "ok": true }));
    Ok(json!({
        "ok": call_val.get("ok").and_then(Value::as_bool).unwrap_or(true),
        "result": call_val,
        "url": s.url,
        "title": s.title,
        "screenshot": s.screenshot
    }))
}

pub(crate) async fn call_webmcp(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<WebMcpCallRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let tool_name = body.tool.trim();
    if tool_name.is_empty() || tool_name.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid WebMCP tool name." })),
        )
            .into_response();
    }
    match execute_webmcp_inner(&state, tool_name, &body.args, body.approved).await {
        Ok(payload) => Json(payload).into_response(),
        Err((code, msg)) => (code, Json(json!({ "error": msg }))).into_response(),
    }
}

pub(crate) async fn get_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = memory_path(&state);
    let content = read_memory_file(&path);
    Json(json!({
        "path": path.display().to_string(),
        "content": content
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct SaveMemoryRequest {
    content: String,
    #[serde(default)]
    append: bool,
}

pub(crate) async fn save_memory(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<SaveMemoryRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = memory_path(&state);
    let next_content = if body.append {
        let existing = read_memory_file(&path);
        if existing.trim().is_empty() {
            body.content
        } else {
            format!("{}\n{}", existing.trim_end(), body.content)
        }
    } else {
        body.content
    };
    if next_content.len() > MAX_MEMORY_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Memory file exceeds 64 KiB limit." })),
        )
            .into_response();
    }
    if let Some(parent) = path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed creating aside directory: {err}") })),
        )
            .into_response();
    }
    if let Err(err) = std::fs::write(&path, &next_content) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed writing memory.md: {err}") })),
        )
            .into_response();
    }
    Json(json!({
        "path": path.display().to_string(),
        "content": next_content
    }))
    .into_response()
}

pub(crate) async fn get_routines(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = routines_path(&state);
    let routines = read_routines_file(&path);
    Json(json!({
        "path": path.display().to_string(),
        "routines": routines
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct SaveRoutineRequest {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    steps: Vec<RoutineStep>,
}

pub(crate) async fn save_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<SaveRoutineRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let name = body.name.trim();
    if name.is_empty() || name.len() > 80 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Routine name must be between 1 and 80 characters." })),
        )
            .into_response();
    }
    if body.steps.is_empty() || body.steps.len() > 16 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Routine must contain 1 to 16 steps." })),
        )
            .into_response();
    }
    for step in &body.steps {
        if step.action == "navigate"
            && let Err(err) = validate_safe_url(&step.target)
        {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
        }
    }

    let id = if body.id.trim().is_empty() {
        let mut slug: String = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        slug.truncate(32);
        slug.trim_matches('-').to_string()
    } else {
        body.id.trim().to_string()
    };

    let path = routines_path(&state);
    let mut routines = read_routines_file(&path);
    let entry = AsideRoutine {
        id: if id.is_empty() {
            "routine".to_string()
        } else {
            id
        },
        name: name.to_string(),
        description: body.description.trim().to_string(),
        steps: body.steps,
    };
    if let Some(pos) = routines.iter().position(|r| r.id == entry.id) {
        routines[pos] = entry;
    } else {
        if routines.len() >= MAX_ROUTINES {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Maximum saved routines limit (32) reached." })),
            )
                .into_response();
        }
        routines.push(entry);
    }
    if let Err(err) = write_routines_file(&path, &routines) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response();
    }
    Json(json!({
        "path": path.display().to_string(),
        "routines": routines
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct RoutineIdRequest {
    id: String,
    #[serde(default)]
    approved: bool,
}

pub(crate) async fn delete_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<RoutineIdRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let path = routines_path(&state);
    let mut routines = read_routines_file(&path);
    routines.retain(|r| r.id != body.id.trim());
    if let Err(err) = write_routines_file(&path, &routines) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err })),
        )
            .into_response();
    }
    Json(json!({ "routines": routines })).into_response()
}

pub(crate) async fn run_routine(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<RoutineIdRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let routines = read_routines_file(&routines_path(&state));
    let Some(routine) = routines.into_iter().find(|r| r.id == body.id.trim()) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Routine not found." })),
        )
            .into_response();
    };
    if let Err(err) = state.aside_manager.ensure_started().await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    let mut logs = Vec::new();
    for step in routine.steps {
        match step.action.as_str() {
            "navigate" => {
                let valid = match validate_safe_url(&step.target) {
                    Ok(u) => u,
                    Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
                };
                let mut guard = state.aside_manager.inner.lock().await;
                if let Some(ref mut s) = guard.session {
                    let _ = s
                        .cdp_call("Page.navigate", json!({ "url": valid.as_str() }))
                        .await;
                    tokio::time::sleep(std::time::Duration::from_millis(650)).await;
                    let _ = s.refresh_state().await;
                    logs.push(json!({ "action": "navigate", "url": s.url, "title": s.title }));
                }
            }
            "snapshot" => {
                let mut guard = state.aside_manager.inner.lock().await;
                if let Some(ref mut s) = guard.session {
                    let _ = s.refresh_state().await;
                    logs.push(json!({ "action": "snapshot", "url": s.url, "title": s.title }));
                }
            }
            "webmcp_call" => {
                match execute_webmcp_inner(&state, &step.target, &step.args, body.approved).await {
                    Ok(res) => logs.push(json!({ "action": "webmcp_call", "tool": step.target, "result": res })),
                    Err((code, err)) => return (code, Json(json!({ "error": err }))).into_response(),
                }
            }
            other => {
                logs.push(json!({ "action": other, "skipped": true }));
            }
        }
    }
    let global = global_browser_policy(&state);
    let mut snap = state
        .aside_manager
        .snapshot_with_global_policy(&global)
        .await;
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("routine_logs".to_string(), Value::Array(logs));
    }
    Json(snap).into_response()
}
