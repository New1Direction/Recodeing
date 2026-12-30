//! Ephemeral Pocket Remote HTTP listener (`phone_bridge.rs`) spawned on-demand by `phone_pair_api`.
//!
//! Enforces single-use 5-minute pairing tickets (`/pair/{ticket}`) and per-device `HttpOnly`
//! `recode_phone_session` cookies on every route, proxying `/app-preview/*`, `/app-db/*`, and
//! `/shared/*` safely to the loopback dashboard.

use super::{BRIDGE_TTL_SECS, PairedPhoneDevice, PhoneInboxPrompt, bridges, now_unix, random_hex};
use crate::stop_signal::StopSignal;
use crate::{Shared, secret_eq};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use recode_ext::own_servers::Record;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

const SESSION_COOKIE: &str = "recode_phone_session";
const PHONE_REMOTE_JS: &[u8] = include_bytes!("../ui/phone-remote.js");

#[derive(Clone)]
struct BridgeAppState {
    dashboard: Arc<Shared>,
    key: String,
}

/// The record keeps commands from the listener for as long as the bridge runs.
pub(super) fn spawn_bridge_server(
    (listener, record): (TcpListener, Option<Record>),
    dashboard: Arc<Shared>,
    key: String,
    shutdown: Arc<StopSignal>,
) {
    let app_state = BridgeAppState { dashboard, key };
    let router = Router::new()
        .route("/", get(bridge_root))
        .route("/pair/{ticket}", get(redeem_ticket))
        .route("/mobile", get(serve_mobile_shell))
        .route("/phone-remote.js", get(serve_phone_remote_js))
        .route("/remote-api/pulse", get(remote_pulse))
        .route("/remote-api/prompt", post(remote_prompt))
        .route("/remote-api/pins-verify", post(remote_verify_pins))
        .route("/recode-app-sdk.js", get(proxy_to_loopback))
        .route("/app-preview", any(proxy_to_loopback))
        .route("/app-preview/", any(proxy_to_loopback))
        .route("/app-preview/{*rest}", any(proxy_to_loopback))
        .route("/dev-proxy/{port}", any(proxy_to_loopback))
        .route("/dev-proxy/{port}/", any(proxy_to_loopback))
        .route("/dev-proxy/{port}/{*rest}", any(proxy_to_loopback))
        .route("/app-db/{*rest}", any(proxy_to_loopback))
        .route("/api/runtime/telemetry", post(proxy_to_loopback))
        .route("/shared/{*rest}", get(proxy_to_loopback))
        .route("/api/multiplayer/public/{*rest}", any(proxy_to_loopback))
        .with_state(app_state);

    tokio::spawn(async move {
        let _record = record;
        let svc = router.into_make_service_with_connect_info::<SocketAddr>();
        let _ = axum::serve(listener, svc)
            .with_graceful_shutdown(async move {
                tokio::select! {
                    _ = shutdown.stopped() => {}
                    _ = tokio::time::sleep(Duration::from_secs(BRIDGE_TTL_SECS)) => {}
                }
            })
            .await;
    });
}

fn extract_phone_cookie(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    let prefix = format!("{SESSION_COOKIE}=");
    for part in raw.split(';') {
        if let Some(val) = part.trim().strip_prefix(&prefix)
            && val.len() >= 32
        {
            return Some(val.to_owned());
        }
    }
    None
}

fn authenticate_phone(key: &str, headers: &HeaderMap) -> Option<String> {
    let token = extract_phone_cookie(headers)?;
    let now = now_unix();
    let mut guard = bridges().lock().ok()?;
    let sess = guard.get_mut(key)?;
    if now >= sess.expires_unix {
        return None;
    }
    for dev in &mut sess.devices {
        if secret_eq(&dev.session_token, &token) {
            dev.last_seen_unix = now;
            return Some(dev.label.clone());
        }
    }
    None
}

fn same_host_origin(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let origin_host = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .unwrap_or("");
    origin_host.eq_ignore_ascii_case(host)
}

fn friendly_device_label(headers: &HeaderMap) -> String {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if ua.contains("iPhone") {
        "iPhone".into()
    } else if ua.contains("iPad") {
        "iPad".into()
    } else if ua.contains("Android") {
        "Android Phone".into()
    } else if ua.contains("Macintosh") {
        "Mac Browser".into()
    } else {
        "Paired Phone".into()
    }
}

async fn bridge_root(State(st): State<BridgeAppState>, headers: HeaderMap) -> Response {
    if authenticate_phone(&st.key, &headers).is_some() {
        (StatusCode::SEE_OTHER, [(header::LOCATION, "/mobile")]).into_response()
    } else {
        (
            StatusCode::FORBIDDEN,
            "This phone is not connected. Scan a new code: in Recodeing, open More, then Connect a phone.",
        )
            .into_response()
    }
}

async fn redeem_ticket(
    State(st): State<BridgeAppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(ticket): AxumPath<String>,
) -> Response {
    let now = now_unix();
    let session_secret = random_hex(32);
    let label = friendly_device_label(&headers);
    let redeemed = if let Ok(mut guard) = bridges().lock()
        && let Some(sess) = guard.get_mut(&st.key)
        && now < sess.expires_unix
        && now < sess.ticket_expires_unix
        && sess
            .active_ticket
            .as_deref()
            .is_some_and(|expected| secret_eq(expected, &ticket))
    {
        sess.active_ticket = None;
        let id = format!("ph_{}", random_hex(6));
        sess.devices.push(PairedPhoneDevice {
            id,
            session_token: session_secret.clone(),
            label,
            remote_ip: peer.ip().to_string(),
            paired_unix: now,
            last_seen_unix: now,
        });
        true
    } else {
        false
    };

    if !redeemed {
        return (
            StatusCode::FORBIDDEN,
            "Pairing QR expired or already used. Tap 'New QR' in Recodeing on your Mac.",
        )
            .into_response();
    }

    let cookie = format!("{SESSION_COOKIE}={session_secret}; Path=/; HttpOnly; SameSite=Lax");
    let mut resp = (StatusCode::SEE_OTHER, [(header::LOCATION, "/mobile")]).into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp
}

async fn serve_mobile_shell(State(st): State<BridgeAppState>, headers: HeaderMap) -> Response {
    if authenticate_phone(&st.key, &headers).is_none() {
        return (StatusCode::FORBIDDEN, "Phone session expired or revoked.").into_response();
    }
    let html = concat!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"/>",
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\"/>",
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:\"/>",
        "<meta name=\"theme-color\" content=\"#0b0c10\"/>",
        "<title>Recodeing</title>",
        "<style>",
        "*{box-sizing:border-box}body{margin:0;background:#0b0c10;color:#eceef2;font-family:-apple-system,BlinkMacSystemFont,'Space Grotesk',system-ui,sans-serif;padding:env(safe-area-inset-top,16px) 16px calc(env(safe-area-inset-bottom,16px) + 24px)}",
        ".top{display:flex;align-items:center;justify-content:space-between;padding:12px 0;border-bottom:1px solid rgba(255,255,255,.09)}",
        ".pill{font-size:12px;padding:4px 10px;border-radius:999px;background:rgba(74,222,128,.14);color:#4ade80;font-weight:600}",
        ".card{margin-top:14px;padding:14px;border-radius:14px;background:#14151c;border:1px solid rgba(255,255,255,.09)}",
        ".card h2{margin:0 0 8px;font-size:14px;color:#9aa0ad;text-transform:uppercase;letter-spacing:.04em}",
        ".row{display:flex;gap:8px;flex-wrap:wrap;align-items:center}",
        ".btn{appearance:none;border:1px solid rgba(255,255,255,.14);background:#1d202b;color:#eceef2;padding:10px 14px;border-radius:10px;font:inherit;font-size:14px;font-weight:600;text-decoration:none;display:inline-flex;align-items:center;gap:6px;cursor:pointer}",
        ".btn.primary{background:#4ade80;color:#08120c;border-color:#4ade80}",
        "textarea{width:100%;min-height:88px;border-radius:10px;border:1px solid rgba(255,255,255,.14);background:#0f1016;color:#eceef2;padding:10px;font:inherit;font-size:15px;resize:vertical}",
        ".stat{font-size:13px;color:#9aa0ad;margin:4px 0}.ok{color:#4ade80}.err{color:#f87171}",
        "</style><script src=\"/phone-remote.js\" defer></script></head>",
        "<body><div id=\"remote-root\"></div></body></html>"
    );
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

async fn serve_phone_remote_js(State(st): State<BridgeAppState>, headers: HeaderMap) -> Response {
    if authenticate_phone(&st.key, &headers).is_none() {
        return StatusCode::FORBIDDEN.into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        PHONE_REMOTE_JS,
    )
        .into_response()
}

/// Ask the dashboard, as its owner. `None` when it could not be reached or did not answer in JSON.
async fn ask_dashboard(
    dashboard: &Shared,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Option<(StatusCode, Value)> {
    let url = format!("{}{}", dashboard.origin, path);
    let mut req = dashboard
        .http_client
        .request(method, url)
        .header(header::AUTHORIZATION, format!("Bearer {}", dashboard.token))
        .header(header::ORIGIN, &dashboard.origin);
    if let Some(b) = body {
        req = req.json(&b);
    }
    let answer = req.send().await.ok()?;
    let status = answer.status();
    // A refusal can come without a body. It is an answer all the same.
    Some((status, answer.json().await.unwrap_or(Value::Null)))
}

/// The dashboard's reason for not doing something, or its status when it gave none.
fn refusal((status, said): (StatusCode, Value)) -> (StatusCode, Value) {
    if said["message"].is_string() {
        return (status, said);
    }
    let message = format!(
        "The dashboard on your Mac refused, with status {}.",
        status.as_u16()
    );
    (
        status,
        json!({ "error": "dashboard_refused", "message": message }),
    )
}

/// What the dashboard has at `path`; null when it could not be read.
async fn read_dashboard(dashboard: &Shared, path: &str) -> Value {
    match ask_dashboard(dashboard, Method::GET, path, None).await {
        Some((status, found)) if status.is_success() => found,
        _ => Value::Null,
    }
}

/// What the phone's status line is made of, each part as the dashboard gave it or null.
#[derive(Default)]
struct Pulse {
    ship: Value,
    pins: Value,
    orbs: Value,
    telemetry: Value,
    rooms: Value,
}

impl Pulse {
    /// A part that was not read stays null, so that the phone never shows it as zero.
    fn to_json(&self, device_label: &str) -> Value {
        let count = |list: &Value| list.as_array().map(Vec::len);
        // Outside a Git project the dashboard fills in `main` and no changes.
        let in_git = self.ship["is_git_repo"] == true;
        json!({
            "device_label": device_label,
            "project_name": self.ship["project_name"],
            "branch": in_git.then(|| &self.ship["branch"]),
            "changed_files": in_git.then(|| count(&self.ship["changed_files"])).flatten(),
            "has_web_app": self.ship["is_web_app"],
            "pins_count": count(&self.pins["pins"]),
            "orbs_count": count(&self.orbs["orbs"]),
            "runtime_errors": self.telemetry["count"],
            "shared_room": self.rooms["rooms"].get(0),
        })
    }
}

async fn remote_pulse(State(st): State<BridgeAppState>, headers: HeaderMap) -> Response {
    let Some(device_label) = authenticate_phone(&st.key, &headers) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let pulse = Pulse {
        ship: read_dashboard(&st.dashboard, "/api/ship/preflight").await,
        pins: read_dashboard(&st.dashboard, "/api/pins").await,
        orbs: read_dashboard(&st.dashboard, "/api/orbs").await,
        telemetry: read_dashboard(&st.dashboard, "/api/runtime/telemetry").await,
        rooms: read_dashboard(&st.dashboard, "/api/multiplayer/rooms").await,
    };
    let body = serde_json::to_vec(&pulse.to_json(&device_label)).unwrap_or_default();
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// What the phone hears after asking for a remote agent: that the Mac is starting it, or why not. Of
/// the agent it gets the id only: the record names folders and the address of the repository.
fn remote_agent_answer(answer: Option<(StatusCode, Value)>) -> (StatusCode, Value) {
    match answer {
        Some((status, started)) if status.is_success() => (
            StatusCode::OK,
            json!({ "ok": true, "dispatched": "orb", "orb": { "id": started["orb"]["id"] } }),
        ),
        Some(refused) => refusal(refused),
        None => (
            StatusCode::BAD_GATEWAY,
            json!({
                "error": "dashboard_unreachable",
                "message": "The dashboard on your Mac did not answer, so it is not known whether the agent started. Look there before you try again.",
            }),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct RemotePromptReq {
    prompt: String,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    auto_send: Option<bool>,
}

async fn remote_prompt(
    State(st): State<BridgeAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(device_label) = authenticate_phone(&st.key, &headers) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !same_host_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Origin mismatch").into_response();
    }
    let Ok(req) = serde_json::from_slice::<RemotePromptReq>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let prompt = req.prompt.trim();
    if prompt.is_empty() || prompt.len() > 8000 {
        return StatusCode::BAD_REQUEST.into_response();
    }

    if req.mode.as_deref() == Some("orb") {
        // On this Mac: a phone never picks a place that costs money to run.
        let task = json!({
            "title": format!("📱 {}", prompt.chars().take(48).collect::<String>()),
            "prompt": prompt,
            "driver": "local_orb",
        });
        let path = "/api/orbs/launch";
        let answer = ask_dashboard(&st.dashboard, Method::POST, path, Some(task)).await;
        let (status, said) = remote_agent_answer(answer);
        return (
            status,
            [(header::CONTENT_TYPE, "application/json")],
            serde_json::to_vec(&said).unwrap_or_default(),
        )
            .into_response();
    }

    let item = PhoneInboxPrompt {
        id: format!("msg_{}", random_hex(6)),
        prompt: prompt.to_owned(),
        auto_send: req.auto_send.unwrap_or(true),
        from_device: device_label,
        created_unix: now_unix(),
    };
    if let Ok(mut guard) = bridges().lock()
        && let Some(sess) = guard.get_mut(&st.key)
    {
        if sess.inbox.len() >= 32 {
            sess.inbox.remove(0);
        }
        sess.inbox.push(item.clone());
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_vec(&json!({ "ok": true, "dispatched": "mac_chat", "item": item }))
            .unwrap_or_default(),
    )
        .into_response()
}

async fn remote_verify_pins(State(st): State<BridgeAppState>, headers: HeaderMap) -> Response {
    if authenticate_phone(&st.key, &headers).is_none() || !same_host_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let path = "/api/pins/verify";
    let answer = ask_dashboard(&st.dashboard, Method::POST, path, Some(json!({}))).await;
    let (status, said) = match answer {
        Some((status, said)) if status.is_success() => (status, said),
        Some(refused) => refusal(refused),
        None => {
            let message = "The dashboard on your Mac did not answer in time. It may still be checking the pins: look there.";
            let said = json!({ "error": "dashboard_unreachable", "message": message });
            (StatusCode::BAD_GATEWAY, said)
        }
    };
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_vec(&said).unwrap_or_default(),
    )
        .into_response()
}

async fn proxy_to_loopback(
    State(st): State<BridgeAppState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if authenticate_phone(&st.key, &headers).is_none() {
        return StatusCode::FORBIDDEN.into_response();
    }
    if method != Method::GET && method != Method::HEAD && !same_host_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let pq = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let target = format!("{}{}", st.dashboard.origin, pq);
    // A previewed app answers on the preview origin; shared rooms answer on the dashboard's.
    let (as_host, as_origin) = if crate::preview_origin::is_preview_path(uri.path()) {
        let dashboard = &st.dashboard;
        (
            crate::preview_origin::host(dashboard),
            crate::preview_origin::origin(dashboard),
        )
    } else {
        (st.dashboard.host.clone(), st.dashboard.origin.clone())
    };
    let mut req = st
        .dashboard
        .http_client
        .request(method, target)
        .header(header::HOST, &as_host)
        .header(header::ORIGIN, &as_origin)
        .header(
            header::REFERER,
            format!("{as_origin}/app-preview/index.html"),
        );
    if let Some(ct) = headers.get(header::CONTENT_TYPE) {
        req = req.header(header::CONTENT_TYPE, ct);
    }
    if !body.is_empty() {
        req = req.body(body);
    }
    let Ok(upstream) = req.send().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let status = upstream.status();
    let ct = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let bytes = upstream.bytes().await.unwrap_or_default();
    (status, [(header::CONTENT_TYPE, ct.as_str())], bytes).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_bridge_that_is_stopped_right_after_its_start_ends() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(StopSignal::default());
        let state = crate::tests::test_state("demo", None);
        spawn_bridge_server((listener, None), state, "key".into(), Arc::clone(&stop));

        // The server has not had its turn yet.
        stop.stop();

        let ended = async {
            while tokio::net::TcpStream::connect(address).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let ended = tokio::time::timeout(Duration::from_secs(10), ended).await;
        ended.expect("nobody answers there any more");
    }

    #[test]
    fn a_start_that_was_refused_is_not_reported_as_done() {
        let refused = json!({ "error": "launch_failed", "message": "No room left." });
        let (code, said) = remote_agent_answer(Some((StatusCode::BAD_REQUEST, refused.clone())));
        assert_eq!((code, said), (StatusCode::BAD_REQUEST, refused));
        let empty = remote_agent_answer(Some((StatusCode::FORBIDDEN, Value::Null)));
        assert_eq!(empty.0, StatusCode::FORBIDDEN);
        assert!(empty.1["message"].as_str().unwrap().contains("403"));
        let (code, said) = remote_agent_answer(None);
        assert_eq!(code, StatusCode::BAD_GATEWAY);
        assert_eq!(said["error"], "dashboard_unreachable");
        assert_eq!(said.get("ok"), None);
    }

    #[test]
    fn the_phone_is_not_told_where_the_code_is() {
        let record = json!({ "id": "orb_1", "repo": "https://u:secret@host/app.git" });
        let (_, said) = remote_agent_answer(Some((StatusCode::OK, json!({ "orb": record }))));
        assert_eq!(said["orb"], json!({ "id": "orb_1" }));
    }

    #[test]
    fn a_folder_outside_git_has_no_branch_and_no_count() {
        let ship = json!({ "is_git_repo": false, "branch": "main", "changed_files": [] });
        let pulse = Pulse {
            ship,
            ..Pulse::default()
        }
        .to_json("iPhone");
        assert_eq!(
            (&pulse["branch"], &pulse["changed_files"]),
            (&Value::Null, &Value::Null)
        );
        let ship = json!({ "is_git_repo": true, "branch": "dev", "changed_files": ["a"] });
        let pulse = Pulse {
            ship,
            ..Pulse::default()
        }
        .to_json("iPhone");
        assert_eq!(
            (&pulse["branch"], &pulse["changed_files"]),
            (&json!("dev"), &json!(1))
        );
    }

    #[test]
    fn what_could_not_be_read_is_unknown_and_not_zero() {
        let nothing = Pulse::default().to_json("iPhone");
        for key in [
            "changed_files",
            "pins_count",
            "orbs_count",
            "runtime_errors",
        ] {
            assert_eq!(nothing[key], Value::Null, "{key}");
        }
        let read = Pulse {
            pins: json!({ "pins": [] }),
            orbs: json!({ "orbs": [{}, {}] }),
            ..Pulse::default()
        };
        assert_eq!(read.to_json("iPhone")["pins_count"], 0);
        assert_eq!(read.to_json("iPhone")["orbs_count"], 2);
    }
}
