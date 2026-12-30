//! `📱 QR Phone Pairing` Owner API (`/api/phone-pair/*`).
//!
//! Keeps `recode dashboard` strictly loopback-only (`127.0.0.1`) by default while letting the owner
//! open a time-boxed, 1-click revocable LAN/Tailscale Phone Bridge (`phone_bridge.rs`) gated by a
//! single-use 5-minute QR ticket (`/pair/{ticket}`).

use crate::stop_signal::StopSignal;
use crate::{Shared, api_authenticated, host_matches, json_response, secret_eq, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use recode_core::Coded;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::process::Command;

#[path = "phone_bridge.rs"]
mod phone_bridge;
#[path = "qr_svg.rs"]
pub(crate) mod qr_svg;

const TICKET_TTL_SECS: u64 = 300;
pub(super) const BRIDGE_TTL_SECS: u64 = 3600;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PairCandidate {
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) host: String,
    pub(crate) pair_url: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PairedPhoneDevice {
    pub(crate) id: String,
    #[serde(skip_serializing)]
    pub(super) session_token: String,
    pub(crate) label: String,
    pub(crate) remote_ip: String,
    pub(crate) paired_unix: u64,
    pub(crate) last_seen_unix: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PhoneInboxPrompt {
    pub(crate) id: String,
    pub(crate) prompt: String,
    pub(crate) auto_send: bool,
    pub(crate) from_device: String,
    pub(crate) created_unix: u64,
}

pub(super) struct BridgeSession {
    pub(super) bridge_port: u16,
    pub(super) started_unix: u64,
    pub(super) expires_unix: u64,
    pub(super) active_ticket: Option<String>,
    pub(super) ticket_expires_unix: u64,
    pub(super) candidates: Vec<PairCandidate>,
    pub(super) devices: Vec<PairedPhoneDevice>,
    pub(super) inbox: Vec<PhoneInboxPrompt>,
    pub(super) shutdown: Arc<StopSignal>,
}

static BRIDGES: OnceLock<Mutex<HashMap<String, BridgeSession>>> = OnceLock::new();

pub(super) fn bridges() -> &'static Mutex<HashMap<String, BridgeSession>> {
    BRIDGES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn state_key(state: &Shared) -> String {
    state.origin.clone()
}

pub(super) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(super) fn random_hex(n_bytes: usize) -> String {
    let mut buf = vec![0u8; n_bytes];
    if let Ok(mut f) = fs::File::open("/dev/urandom")
        && f.read_exact(&mut buf).is_ok()
    {
        return hex::encode(buf);
    }
    format!("{:016x}", now_unix())
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            "/api/phone-pair",
            get(get_status).post(start_pairing).delete(stop_bridge),
        )
        .route("/api/phone-pair/qr.svg", get(get_qr_svg))
        .route("/api/phone-pair/inbox", get(drain_inbox))
        .route("/api/phone-pair/devices/{id}", delete(revoke_device))
}

#[derive(Debug, Deserialize, Default)]
struct QrQuery {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    token: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct StartPairReq {
    #[serde(default)]
    bind_loopback_only: bool,
}

pub(crate) fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((Ipv4Addr::new(192, 0, 2, 1), 80)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

pub(crate) async fn detect_tailscale_hosts() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for bin in [
        "tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ] {
        let fut = Command::new(bin)
            .args(["status", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();
        let Ok(Ok(res)) = tokio::time::timeout(Duration::from_millis(750), fut).await else {
            continue;
        };
        if !res.status.success() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&res.stdout) else {
            continue;
        };
        if v.get("BackendState").and_then(Value::as_str) != Some("Running") {
            break;
        }
        if let Some(dns) = v
            .pointer("/Self/DNSName")
            .and_then(Value::as_str)
            .map(|s| s.trim_end_matches('.').trim())
            .filter(|s| !s.is_empty())
        {
            out.push(("Tailscale MagicDNS".to_string(), dns.to_string()));
        }
        if let Some(ips) = v.pointer("/Self/TailscaleIPs").and_then(Value::as_array) {
            for ip in ips {
                if let Some(s) = ip.as_str()
                    && s.chars().all(|c| c.is_ascii_digit() || c == '.')
                {
                    out.push(("Tailscale IPv4".to_string(), s.to_string()));
                    break;
                }
            }
        }
        break;
    }
    out
}

fn build_candidates(port: u16, ticket: &str, ts_hosts: &[(String, String)]) -> Vec<PairCandidate> {
    let mut list = Vec::new();
    for (label, host) in ts_hosts {
        list.push(PairCandidate {
            kind: "tailscale".into(),
            label: label.clone(),
            host: format!("{host}:{port}"),
            pair_url: format!("http://{host}:{port}/pair/{ticket}"),
        });
    }
    if let Some(lan_ip) = detect_lan_ipv4() {
        list.push(PairCandidate {
            kind: "lan".into(),
            label: "Same Wi-Fi (LAN)".into(),
            host: format!("{lan_ip}:{port}"),
            pair_url: format!("http://{lan_ip}:{port}/pair/{ticket}"),
        });
    }
    list.push(PairCandidate {
        kind: "loopback".into(),
        label: "This Mac (Simulator / Local)".into(),
        host: format!("127.0.0.1:{port}"),
        pair_url: format!("http://127.0.0.1:{port}/pair/{ticket}"),
    });
    list
}

fn snapshot_json(sess: &BridgeSession) -> Value {
    let now = now_unix();
    let active = now < sess.expires_unix;
    let ticket_valid = sess.active_ticket.is_some() && now < sess.ticket_expires_unix;
    let selected = sess
        .candidates
        .first()
        .map(|c| c.pair_url.clone())
        .unwrap_or_default();
    json!({
        "active": active,
        "bridge_port": sess.bridge_port,
        "started_unix": sess.started_unix,
        "expires_unix": sess.expires_unix,
        "ticket_active": ticket_valid,
        "ticket_expires_unix": sess.ticket_expires_unix,
        "selected_url": selected,
        "candidates": sess.candidates,
        "paired_devices": sess.devices,
        "pending_prompts": sess.inbox.len(),
    })
}

async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let key = state_key(&state);
    let payload = if let Ok(guard) = bridges().lock()
        && let Some(sess) = guard.get(&key)
        && now_unix() < sess.expires_unix
    {
        snapshot_json(sess)
    } else {
        json!({
            "active": false,
            "bridge_port": null,
            "ticket_active": false,
            "selected_url": "",
            "candidates": [],
            "paired_devices": [],
            "pending_prompts": 0,
        })
    };
    json_response(&state, StatusCode::OK, payload)
}

async fn start_pairing(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let req = if body.is_empty() {
        StartPairReq::default()
    } else {
        serde_json::from_slice::<StartPairReq>(&body).unwrap_or_default()
    };

    let ts_hosts = if req.bind_loopback_only {
        Vec::new()
    } else {
        detect_tailscale_hosts().await
    };
    let now = now_unix();
    let ticket = format!("t_{}", random_hex(12));
    let key = state_key(&state);

    let existing_port = bridges().lock().ok().and_then(|g| {
        g.get(&key)
            .filter(|s| now < s.expires_unix)
            .map(|s| s.bridge_port)
    });

    let port = if let Some(p) = existing_port {
        p
    } else {
        let bind_ip = if req.bind_loopback_only {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        let listener = match TcpListener::bind((bind_ip, 0)).await {
            Ok(l) => l,
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "bridge_bind_failed", "message": e.to_string() }),
                );
            }
        };
        let local_port = match listener.local_addr() {
            Ok(a) => a.port(),
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "bridge_addr_failed", "message": e.to_string() }),
                );
            }
        };
        let record = match state.note_server(local_port) {
            Ok(record) => record,
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": e.code(), "message": e.to_string() }),
                );
            }
        };
        let shutdown = Arc::new(StopSignal::default());
        phone_bridge::spawn_bridge_server(
            (listener, record),
            Arc::clone(&state),
            key.clone(),
            Arc::clone(&shutdown),
        );

        if let Ok(mut guard) = bridges().lock() {
            guard.insert(
                key.clone(),
                BridgeSession {
                    bridge_port: local_port,
                    started_unix: now,
                    expires_unix: now + BRIDGE_TTL_SECS,
                    active_ticket: None,
                    ticket_expires_unix: 0,
                    candidates: Vec::new(),
                    devices: Vec::new(),
                    inbox: Vec::new(),
                    shutdown,
                },
            );
        }
        local_port
    };

    let candidates = if req.bind_loopback_only {
        vec![PairCandidate {
            kind: "loopback".into(),
            label: "This Mac (Loopback)".into(),
            host: format!("127.0.0.1:{port}"),
            pair_url: format!("http://127.0.0.1:{port}/pair/{ticket}"),
        }]
    } else {
        build_candidates(port, &ticket, &ts_hosts)
    };

    let payload = if let Ok(mut guard) = bridges().lock()
        && let Some(sess) = guard.get_mut(&key)
    {
        sess.expires_unix = now + BRIDGE_TTL_SECS;
        sess.active_ticket = Some(ticket);
        sess.ticket_expires_unix = now + TICKET_TTL_SECS;
        sess.candidates = candidates;
        snapshot_json(sess)
    } else {
        json!({ "error": "bridge_state_unavailable" })
    };

    json_response(&state, StatusCode::OK, payload)
}

async fn get_qr_svg(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<QrQuery>,
) -> Response {
    // The page shows the QR in an `img`, which cannot send a header, so the token may come in
    // the address. It still has to be asked of the dashboard's own host name.
    let token_in_address = q
        .token
        .as_deref()
        .is_some_and(|t| secret_eq(t, &state.token));
    let authed = api_authenticated(&headers, &state, false)
        || (host_matches(&headers, &state) && token_in_address);
    if !authed {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let key = state_key(&state);
    let target_url = if let Ok(guard) = bridges().lock()
        && let Some(sess) = guard.get(&key)
    {
        if let Some(ref requested) = q.url
            && sess.candidates.iter().any(|c| &c.pair_url == requested)
        {
            Some(requested.clone())
        } else {
            sess.candidates.first().map(|c| c.pair_url.clone())
        }
    } else {
        None
    };

    let Some(url) = target_url else {
        return status_response(&state, StatusCode::NOT_FOUND);
    };
    match qr_svg::encode_svg(&url) {
        Ok(svg) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            svg,
        )
            .into_response(),
        Err(msg) => json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg })),
    }
}

async fn drain_inbox(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let key = state_key(&state);
    let items = if let Ok(mut guard) = bridges().lock()
        && let Some(sess) = guard.get_mut(&key)
    {
        std::mem::take(&mut sess.inbox)
    } else {
        Vec::new()
    };
    json_response(&state, StatusCode::OK, json!({ "prompts": items }))
}

async fn revoke_device(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let key = state_key(&state);
    let mut removed = false;
    let payload = if let Ok(mut guard) = bridges().lock()
        && let Some(sess) = guard.get_mut(&key)
    {
        let before = sess.devices.len();
        sess.devices.retain(|d| d.id != id);
        removed = sess.devices.len() < before;
        snapshot_json(sess)
    } else {
        json!({ "active": false })
    };
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "removed": removed, "status": payload }),
    )
}

async fn stop_bridge(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let key = state_key(&state);
    if let Ok(mut guard) = bridges().lock()
        && let Some(sess) = guard.remove(&key)
    {
        sess.shutdown.stop();
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "active": false }),
    )
}
