//! Co-op Live Browser WebSocket stream, viewport presets, and Click-to-Annotate element hit-testing.
//!
//! Routes:
//! - `GET /api/field/stream` — Authenticated WebSocket streaming live JPEG frames & receiving
//!   direct pointer/wheel/keyboard/viewport commands.
//! - `POST /api/field/viewport` — Switch Chrome viewport (`desktop` 1280×800, `tablet` 768×1024,
//!   `mobile` 390×844, or bounded custom dimensions).
//! - `POST /api/field/inspect-point` — Hit-test `(x, y)` inside the live page and return a unique
//!   CSS selector, bounding rect, computed styles, and text snippet for Click-to-Annotate pins.
//! - `GET /coop-browser.js` & `GET /coop-browser.css` — Co-op Live Browser & Annotate UI assets.

use super::actions::{ActionRequest, execute_session_action};
use super::{FieldSession, global_browser_policy};
use crate::request_auth::{RESUME_PROTOCOL_PREFIX, WsAuth, authenticate_ws};
use crate::{CachedAsset, Shared, api_authenticated, asset_cached, json_response, status_response};
use axum::Router;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use recode_tape::redact::redact_string;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const MAX_WS_MSG: usize = 32 * 1024;
const MAX_CONCURRENT_STREAMS: usize = 4;
const FRAME_INTERVAL: Duration = Duration::from_millis(240);

static ACTIVE_STREAMS: AtomicUsize = AtomicUsize::new(0);

struct StreamSlotGuard;

impl StreamSlotGuard {
    fn acquire() -> Option<Self> {
        let mut cur = ACTIVE_STREAMS.load(Ordering::SeqCst);
        loop {
            if cur >= MAX_CONCURRENT_STREAMS {
                return None;
            }
            match ACTIVE_STREAMS.compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return Some(Self),
                Err(next) => cur = next,
            }
        }
    }
}

impl Drop for StreamSlotGuard {
    fn drop(&mut self) {
        ACTIVE_STREAMS.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn deny_policy_reason(state: &Shared) -> Option<String> {
    let global = global_browser_policy(state);
    let (origin, policy, _) = state
        .field_manager
        .effective_policy_for_current(&global)
        .await;
    (policy == "deny")
        .then(|| format!("Browser actions are blocked by policy (`deny`) for {origin}."))
}

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/field/stream", get(stream_upgrade))
        .route("/api/field/viewport", post(set_viewport))
        .route("/api/field/inspect-point", post(inspect_point))
        .route("/coop-browser.js", get(coop_browser_js))
        .route("/coop-browser.css", get(coop_browser_css))
}

#[derive(Debug, Deserialize)]
struct ViewportRequest {
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

fn resolve_viewport(req: &ViewportRequest) -> Result<(u32, u32, bool), &'static str> {
    if let Some(preset) = req.preset.as_deref().map(str::trim) {
        match preset.to_ascii_lowercase().as_str() {
            "desktop" => return Ok((1280, 800, false)),
            "tablet" => return Ok((768, 1024, true)),
            "mobile" => return Ok((390, 844, true)),
            "" => {}
            _ => return Err("unknown viewport preset (use desktop, tablet, or mobile)"),
        }
    }
    let w = req.width.unwrap_or(1280);
    let h = req.height.unwrap_or(800);
    if !(320..=2560).contains(&w) || !(320..=1600).contains(&h) {
        return Err("viewport dimensions must be within 320..=2560 x 320..=1600");
    }
    Ok((w, h, w <= 820))
}

async fn apply_viewport(
    s: &mut FieldSession,
    width: u32,
    height: u32,
    mobile: bool,
) -> Result<(), String> {
    s.cdp_call(
        "Emulation.setDeviceMetricsOverride",
        json!({
            "width": width,
            "height": height,
            "deviceScaleFactor": 1,
            "mobile": mobile,
        }),
    )
    .await?;
    s.viewport_w = f64::from(width);
    s.viewport_h = f64::from(height);
    s.refresh_state().await
}

async fn set_viewport(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<ViewportRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Some(reason) = deny_policy_reason(&state).await {
        return json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({ "ok": false, "error": reason }),
        );
    }
    let (width, height, mobile) = match resolve_viewport(&req) {
        Ok(dims) => dims,
        Err(msg) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "ok": false, "error": msg }),
            );
        }
    };
    let applied = {
        let mut guard = state.field_manager.inner.lock().await;
        if let Some(ref mut sess) = guard.session {
            apply_viewport(sess, width, height, mobile).await
        } else {
            Err("Field browser is not running.".to_owned())
        }
    };
    if let Err(err) = applied {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": err }),
        );
    }
    let policy = global_browser_policy(&state);
    let snap = state
        .field_manager
        .snapshot_with_global_policy(&state.http_client, &policy)
        .await;
    json_response(&state, StatusCode::OK, snap)
}

#[derive(Debug, Deserialize)]
struct InspectPointRequest {
    x: f64,
    y: f64,
}

const INSPECT_POINT_SCRIPT: &str = r#"((x, y) => {
  const el = document.elementFromPoint(x, y);
  if (!el) return null;
  const cssEscape = (s) => (window.CSS && CSS.escape ? CSS.escape(s) : String(s).replace(/([^a-zA-Z0-9_-])/g, '\\$1'));
  const buildSelector = (node) => {
    if (node.id) return '#' + cssEscape(node.id);
    const parts = [];
    let cur = node;
    let depth = 0;
    while (cur && cur.nodeType === 1 && depth < 5) {
      let seg = cur.tagName.toLowerCase();
      if (cur.id) {
        parts.unshift('#' + cssEscape(cur.id));
        break;
      }
      const cls = Array.from(cur.classList || []).filter((c) => c && !c.startsWith('rc-')).slice(0, 2);
      if (cls.length) seg += '.' + cls.map(cssEscape).join('.');
      const parent = cur.parentElement;
      if (parent) {
        const siblings = Array.from(parent.children).filter((s) => s.tagName === cur.tagName);
        if (siblings.length > 1) {
          seg += `:nth-of-type(${siblings.indexOf(cur) + 1})`;
        }
      }
      parts.unshift(seg);
      cur = parent;
      depth++;
    }
    return parts.join(' > ');
  };
  const rect = el.getBoundingClientRect();
  const cs = window.getComputedStyle(el);
  const text = String(el.innerText || el.textContent || el.value || '').replace(/\s+/g, ' ').trim().slice(0, 180);
  const html = String(el.outerHTML || '').replace(/\s+/g, ' ').slice(0, 260);
  return {
    selector: buildSelector(el),
    tag: el.tagName.toLowerCase(),
    id: el.id || '',
    classes: Array.from(el.classList || []).slice(0, 8),
    role: el.getAttribute('role') || '',
    aria_label: el.getAttribute('aria-label') || '',
    text,
    html_snippet: html,
    rect: {
      x: Math.round(rect.left),
      y: Math.round(rect.top),
      width: Math.round(rect.width),
      height: Math.round(rect.height),
    },
    styles: {
      color: cs.color,
      backgroundColor: cs.backgroundColor,
      fontSize: cs.fontSize,
      fontFamily: cs.fontFamily,
      fontWeight: cs.fontWeight,
      padding: cs.padding,
      margin: cs.margin,
      display: cs.display,
      borderRadius: cs.borderRadius,
    },
  };
})"#;

async fn inspect_point_in_session(s: &mut FieldSession, x: f64, y: f64) -> Result<Value, String> {
    if !x.is_finite() || !y.is_finite() {
        return Err("Coordinates must be finite numbers.".to_owned());
    }
    let cx = x.clamp(0.0, s.viewport_w);
    let cy = y.clamp(0.0, s.viewport_h);
    let expr = format!("({INSPECT_POINT_SCRIPT})({cx}, {cy})");
    let eval = s
        .cdp_call(
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
        )
        .await?;
    let mut hit = eval
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or(Value::Null);
    if hit.is_null() {
        return Err("No DOM element found at that coordinate.".to_owned());
    }
    if let Some(obj) = hit.as_object_mut() {
        for field in ["text", "html_snippet", "aria_label"] {
            if let Some(raw) = obj.get(field).and_then(Value::as_str) {
                let clean = redact_string(raw).0;
                obj.insert(field.to_owned(), Value::String(clean));
            }
        }
        obj.insert("url".to_owned(), Value::String(redact_string(&s.url).0));
        obj.insert("title".to_owned(), Value::String(redact_string(&s.title).0));
        obj.insert(
            "viewport".to_owned(),
            json!({ "width": s.viewport_w as u32, "height": s.viewport_h as u32 }),
        );
    }
    Ok(hit)
}

async fn inspect_point(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<InspectPointRequest>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if let Some(reason) = deny_policy_reason(&state).await {
        return json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({ "ok": false, "error": reason }),
        );
    }
    let result = {
        let mut guard = state.field_manager.inner.lock().await;
        if let Some(ref mut sess) = guard.session {
            inspect_point_in_session(sess, req.x, req.y).await
        } else {
            Err("Field browser is not running.".to_owned())
        }
    };
    match result {
        Ok(element) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "element": element }),
        ),
        Err(err) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": err }),
        ),
    }
}

async fn stream_upgrade(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(auth_mode) = authenticate_ws(&headers, &state) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some(slot) = StreamSlotGuard::acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let selected_protocol = match auth_mode {
        WsAuth::TokenProtocol => state.protocol.clone(),
        WsAuth::ResumeProtocol => format!("{RESUME_PROTOCOL_PREFIX}{}", state.token),
    };
    ws.max_message_size(MAX_WS_MSG)
        .max_frame_size(MAX_WS_MSG)
        .protocols([selected_protocol])
        .on_upgrade(move |socket| handle_field_stream(socket, state, slot))
}

async fn capture_live_frame(state: &Shared) -> Option<Value> {
    let mut guard = state.field_manager.inner.lock().await;
    let sess = guard.session.as_mut()?;
    if let Ok(shot) = sess
        .cdp_call(
            "Page.captureScreenshot",
            json!({ "format": "jpeg", "quality": 72 }),
        )
        .await
        && let Some(b64) = shot.get("data").and_then(Value::as_str)
    {
        sess.screenshot = Some(format!("data:image/jpeg;base64,{b64}"));
    }
    Some(json!({
        "type": "frame",
        "running": true,
        "url": sess.url,
        "title": sess.title,
        "control_mode": sess.control_mode,
        "viewport": { "width": sess.viewport_w as u32, "height": sess.viewport_h as u32 },
        "screenshot": sess.screenshot,
        "console_errors": sess.console_errors,
        "network_errors": sess.network_errors,
        "blocker": sess.blocker,
    }))
}

async fn handle_ws_command(state: &Shared, text: &str) -> Option<Value> {
    if let Some(reason) = deny_policy_reason(state).await {
        return Some(json!({ "type": "policy_denied", "ok": false, "error": reason }));
    }
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return None;
    };
    let kind = val.get("type").and_then(Value::as_str)?;
    let mut guard = state.field_manager.inner.lock().await;
    let sess = guard.session.as_mut()?;
    match kind {
        "viewport" => {
            if let Ok(req) = serde_json::from_value::<ViewportRequest>(val)
                && let Ok((w, h, m)) = resolve_viewport(&req)
            {
                let _ = apply_viewport(sess, w, h, m).await;
            }
            None
        }
        "inspect_point" => {
            let x = val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = val.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            match inspect_point_in_session(sess, x, y).await {
                Ok(el) => Some(json!({ "type": "inspect_result", "ok": true, "element": el })),
                Err(err) => Some(json!({ "type": "inspect_result", "ok": false, "error": err })),
            }
        }
        _ => {
            if let Ok(act) = serde_json::from_value::<ActionRequest>(json!({
                "action": kind,
                "x": val.get("x"),
                "y": val.get("y"),
                "delta_y": val.get("delta_y"),
                "text": val.get("text").and_then(Value::as_str).unwrap_or(""),
                "press_enter": val.get("press_enter").and_then(Value::as_bool).unwrap_or(false),
                "key": val.get("key"),
                "direction": val.get("direction"),
            })) {
                let _ = execute_session_action(sess, &act).await;
            }
            None
        }
    }
}

async fn handle_field_stream(mut socket: WebSocket, state: Arc<Shared>, _slot: StreamSlotGuard) {
    let mut ticker = tokio::time::interval(FRAME_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_digest: Option<[u8; 32]> = None;

    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if let Some(frame) = capture_live_frame(&state).await {
                    let payload = frame.to_string();
                    let digest: [u8; 32] = Sha256::digest(payload.as_bytes()).into();
                    if last_digest != Some(digest) {
                        last_digest = Some(digest);
                        if socket.send(Message::Text(payload.into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            msg = socket.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(reply) = handle_ws_command(&state, &text).await {
                            let _ = socket.send(Message::Text(reply.to_string().into())).await;
                        }
                        last_digest = None; // Force immediate frame push after input.
                    }
                    Some(Ok(Message::Ping(p)))
                        if socket.send(Message::Pong(p.clone())).await.is_err() =>
                    {
                        break;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}

async fn coop_browser_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset = CachedAsset::new(
        "coop-browser.js",
        include_bytes!("../../ui/coop-browser.js"),
    );
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &ASSET)
}

async fn coop_browser_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset = CachedAsset::new(
        "coop-browser.css",
        include_bytes!("../../ui/coop-browser.css"),
    );
    asset_cached(&headers, &state, "text/css; charset=utf-8", &ASSET)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{spawn_test_server, test_state};

    #[test]
    fn resolves_viewport_presets_and_rejects_out_of_bounds() {
        assert_eq!(
            resolve_viewport(&ViewportRequest {
                preset: Some("desktop".into()),
                width: None,
                height: None,
            }),
            Ok((1280, 800, false))
        );
        assert_eq!(
            resolve_viewport(&ViewportRequest {
                preset: Some("mobile".into()),
                width: None,
                height: None,
            }),
            Ok((390, 844, true))
        );
        assert!(
            resolve_viewport(&ViewportRequest {
                preset: None,
                width: Some(100),
                height: Some(800),
            })
            .is_err()
        );
    }

    #[tokio::test]
    async fn viewport_and_inspect_point_require_auth_and_running_session() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let unauth = client
            .post(format!("{base}/api/field/viewport"))
            .header("Origin", &base)
            .json(&json!({ "preset": "mobile" }))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), reqwest::StatusCode::FORBIDDEN);

        let no_browser = client
            .post(format!("{base}/api/field/inspect-point"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({ "x": 100, "y": 100 }))
            .send()
            .await
            .unwrap();
        assert_eq!(no_browser.status(), reqwest::StatusCode::BAD_REQUEST);

        let js = client
            .get(format!("{base}/coop-browser.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(js.status(), reqwest::StatusCode::OK);

        server.abort();
    }
}
