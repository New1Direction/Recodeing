//! Loopback Dev-Server Auto-Detector, Lifecycle Launcher, and Same-Origin Reverse Proxy
//! (`/api/dev-servers`, `/api/dev-servers/start`, `/api/dev-servers/stop`, `/dev-proxy/{port}/*`).
//!
//! Lets Live Split App Preview, Tap-to-Edit, Closed-Loop Runtime Error Telemetry, and QR
//! Phone Pairing attach seamlessly to live Vite (`:5173`), Next.js (`:3000`), Astro (`:4321`),
//! FastAPI/Django (`:8000`), or custom `127.0.0.1:{port}` dev servers.

use crate::bots_cloud_api::app_creator_api::{
    RUNTIME_TELEMETRY_HEAD_BRIDGE, TAP_TO_COMMENT_BRIDGE,
};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use recode_gate::programs::Program;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::process::Command;

#[path = "dev_server_logs.rs"]
pub(crate) mod dev_server_logs;

const CANDIDATE_PORTS: &[(u16, &str)] = &[
    (5173, "Vite"),
    (3000, "Next.js / Node"),
    (4321, "Astro"),
    (5174, "Vite"),
    (3001, "Node / React"),
    (4173, "Vite Preview"),
    (8000, "Python / FastAPI"),
    (8080, "Local Web"),
    (8787, "Cloudflare Worker"),
    (8888, "Local Server"),
];

const MAX_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;

struct ManagedDevChild {
    project: PathBuf,
    command_label: String,
    child: Program,
}

fn managed_slot() -> &'static Mutex<Option<ManagedDevChild>> {
    static SLOT: OnceLock<Mutex<Option<ManagedDevChild>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn loopback_client() -> Result<reqwest::Client, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let cached = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(12))
            .build()
            .ok()
    });
    cached
        .clone()
        .ok_or_else(|| "could not initialize loopback HTTP client".to_owned())
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DetectedDevServer {
    pub port: u16,
    pub hint: String,
    pub proxy_url: String,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/dev-servers", get(get_dev_servers))
        .route("/api/dev-servers/start", post(post_start_dev_server))
        .route("/api/dev-servers/stop", post(post_stop_dev_server))
        .route("/dev-proxy/{port}", any(proxy_root_no_slash))
        .route("/dev-proxy/{port}/", any(proxy_root))
        .route("/dev-proxy/{port}/{*rest}", any(proxy_path))
        .merge(dev_server_logs::routes())
}

fn dashboard_self_port(state: &Shared) -> Option<u16> {
    state
        .host
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
}

fn detect_project_dev_script(project: &Path) -> Option<(String, Vec<String>, String)> {
    let pkg_path = project.join("package.json");
    let raw = std::fs::read_to_string(&pkg_path).ok()?;
    if raw.len() > 512 * 1024 {
        return None;
    }
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let scripts = parsed.get("scripts")?.as_object()?;
    let script_name = if scripts.contains_key("dev") {
        "dev"
    } else if scripts.contains_key("start") {
        "start"
    } else {
        return None;
    };
    if project.join("pnpm-lock.yaml").is_file() {
        return Some((
            "pnpm".into(),
            vec![script_name.into()],
            format!("pnpm {script_name}"),
        ));
    }
    if project.join("bun.lock").is_file() || project.join("bun.lockb").is_file() {
        return Some((
            "bun".into(),
            vec!["run".into(), script_name.into()],
            format!("bun run {script_name}"),
        ));
    }
    if project.join("yarn.lock").is_file() {
        return Some((
            "yarn".into(),
            vec![script_name.into()],
            format!("yarn {script_name}"),
        ));
    }
    Some((
        "npm".into(),
        vec!["run".into(), script_name.into()],
        format!("npm run {script_name}"),
    ))
}

async fn probe_port(port: u16, default_hint: &'static str) -> Option<DetectedDevServer> {
    let addr = format!("127.0.0.1:{port}");
    let connected = tokio::time::timeout(Duration::from_millis(55), TcpStream::connect(&addr))
        .await
        .ok()?
        .ok()?;
    drop(connected);
    Some(DetectedDevServer {
        port,
        hint: format!("{default_hint} (:{port})"),
        proxy_url: format!("/dev-proxy/{port}/"),
    })
}

async fn scan_listening_ports(self_port: Option<u16>) -> Vec<DetectedDevServer> {
    let mut handles = Vec::with_capacity(CANDIDATE_PORTS.len());
    for &(port, hint) in CANDIDATE_PORTS {
        if Some(port) == self_port {
            continue;
        }
        handles.push(tokio::spawn(probe_port(port, hint)));
    }
    let mut found = Vec::new();
    for h in handles {
        if let Ok(Some(srv)) = h.await {
            found.push(srv);
        }
    }
    found
}

fn managed_status(project: &Path) -> (bool, Option<String>) {
    let Ok(mut guard) = managed_slot().lock() else {
        return (false, None);
    };
    if let Some(entry) = guard.as_mut() {
        if entry.child.try_wait().ok().flatten().is_some() {
            *guard = None;
            return (false, None);
        }
        if entry.project == project {
            return (true, Some(entry.command_label.clone()));
        }
    }
    (false, None)
}

async fn get_dev_servers(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let project = state.current_project();
    let self_port = dashboard_self_port(&state);
    let servers = scan_listening_ports(self_port).await;
    let dev_script = detect_project_dev_script(&project);
    let has_static_index = project.join("index.html").is_file();
    let (managed_running, managed_cmd) = managed_status(&project);
    let (log_count, error_log_count) = dev_server_logs::log_counts();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "servers": servers,
            "has_static_index": has_static_index,
            "can_start_dev": dev_script.is_some(),
            "dev_command": dev_script.map(|(_, _, label)| label),
            "managed_running": managed_running,
            "managed_command": managed_cmd,
            "log_count": log_count,
            "error_log_count": error_log_count,
        }),
    )
}

/// Stops the dev server that the dashboard started, with what it started. Whether there was one.
pub(crate) async fn stop_managed() -> bool {
    let held = managed_slot().lock().ok().and_then(|mut slot| slot.take());
    let Some(mut held) = held else { return false };
    held.child.stop().await;
    true
}

async fn post_start_dev_server(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let project = state.current_project();
    let Some((bin, args, label)) = detect_project_dev_script(&project) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "No `scripts.dev` or `scripts.start` found in workspace package.json" }),
        );
    };

    // The new one is likely to want the same port.
    stop_managed().await;
    {
        let Ok(mut guard) = managed_slot().lock() else {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "dev server lock poisoned" }),
            );
        };
        dev_server_logs::clear_logs();
        let mut command = Command::new(&bin);
        command
            .args(&args)
            .current_dir(&project)
            .env("HOST", "127.0.0.1")
            .env("BROWSER", "none")
            .env("CI", "true")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // Held open and never written to: some dev servers end when there is nothing more to read.
        match Program::start(&mut command, std::process::Stdio::piped()) {
            Ok(mut child) => {
                dev_server_logs::attach_child_pipes(&mut child);
                *guard = Some(ManagedDevChild {
                    project: project.clone(),
                    command_label: label.clone(),
                    child,
                });
            }
            Err(e) => {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("Failed to start `{label}`: {e}") }),
                );
            }
        }
    }

    let self_port = dashboard_self_port(&state);
    let mut servers = Vec::new();
    for _ in 0..14 {
        tokio::time::sleep(Duration::from_millis(220)).await;
        servers = scan_listening_ports(self_port).await;
        if !servers.is_empty() {
            break;
        }
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "started_command": label,
            "servers": servers,
        }),
    )
}

async fn post_stop_dev_server(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let stopped = stop_managed().await;
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "stopped": stopped }),
    )
}

pub(crate) fn rewrite_proxied_html(raw_html: &str, port: u16) -> String {
    let prefix = format!("/dev-proxy/{port}/");
    let mut html = raw_html
        .replace("href=\"/", &format!("href=\"{prefix}"))
        .replace("src=\"/", &format!("src=\"{prefix}"))
        .replace("href='/", &format!("href='{prefix}"))
        .replace("src='/", &format!("src='{prefix}"));
    // Restore protocol-relative URLs (`//...`) and Recodeing's own SDK/telemetry paths.
    html = html
        .replace(&format!("href=\"{prefix}/"), "href=\"//")
        .replace(&format!("src=\"{prefix}/"), "src=\"//")
        .replace(&format!("{prefix}recode-app-sdk.js"), "/recode-app-sdk.js")
        .replace(
            &format!("{prefix}api/runtime/telemetry"),
            "/api/runtime/telemetry",
        );

    let base_and_bridge = if html.to_ascii_lowercase().contains("<base ") {
        RUNTIME_TELEMETRY_HEAD_BRIDGE.to_owned()
    } else {
        format!("<base href=\"{prefix}\">{RUNTIME_TELEMETRY_HEAD_BRIDGE}")
    };
    if let Some(pos) = html.find("<head>") {
        html.insert_str(pos + "<head>".len(), &base_and_bridge);
    } else {
        html.insert_str(0, &base_and_bridge);
    }
    if let Some(pos) = html.rfind("</body>") {
        html.insert_str(pos, TAP_TO_COMMENT_BRIDGE);
    } else {
        html.push_str(TAP_TO_COMMENT_BRIDGE);
    }
    html
}

async fn proxy_root_no_slash(
    State(state): State<Arc<Shared>>,
    AxumPath(port): AxumPath<u16>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_dev_proxy(&state, port, "", query.as_deref(), method, &headers, body).await
}

async fn proxy_root(
    State(state): State<Arc<Shared>>,
    AxumPath(port): AxumPath<u16>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_dev_proxy(&state, port, "", query.as_deref(), method, &headers, body).await
}

async fn proxy_path(
    State(state): State<Arc<Shared>>,
    AxumPath((port, rest)): AxumPath<(u16, String)>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_dev_proxy(
        &state,
        port,
        &rest,
        query.as_deref(),
        method,
        &headers,
        body,
    )
    .await
}

async fn forward_dev_proxy(
    state: &Shared,
    port: u16,
    rest: &str,
    query: Option<&str>,
    method: Method,
    headers: &HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(refused) = crate::preview_origin::refuse(&method, headers, state) {
        return refused;
    }
    if port < 1024 || Some(port) == dashboard_self_port(state) {
        return json_response(
            state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "port must be a non-privileged local dev-server port (1024..65535)" }),
        );
    }
    if body.len() > MAX_PROXY_BODY_BYTES {
        return status_response(state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let client = match loopback_client() {
        Ok(c) => c,
        Err(msg) => {
            return json_response(
                state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": msg }),
            );
        }
    };
    let clean_rest = rest.trim_start_matches('/');
    let mut target_url = format!("http://127.0.0.1:{port}/{clean_rest}");
    if let Some(q) = query.filter(|s| !s.is_empty()) {
        target_url.push('?');
        target_url.push_str(q);
    }

    let req_method =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut req = client.request(req_method, &target_url);
    if let Some(ct) = headers.get(header::CONTENT_TYPE) {
        req = req.header(header::CONTENT_TYPE, ct);
    }
    if let Some(acc) = headers.get(header::ACCEPT) {
        req = req.header(header::ACCEPT, acc);
    }
    // Ask uncompressed upstream bytes so HTML bridge injection works cleanly.
    req = req.header(header::ACCEPT_ENCODING, "identity");
    if !body.is_empty() {
        req = req.body(body.to_vec());
    }

    let upstream = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            return json_response(
                state,
                StatusCode::BAD_GATEWAY,
                json!({
                    "error": format!("Local dev server on 127.0.0.1:{port} is not responding ({e})")
                }),
            );
        }
    };

    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let is_html = content_type.to_ascii_lowercase().contains("text/html");

    let bytes = match upstream.bytes().await {
        Ok(b) if b.len() <= MAX_PROXY_BODY_BYTES => b.to_vec(),
        Ok(_) => return status_response(state, StatusCode::PAYLOAD_TOO_LARGE),
        Err(e) => {
            return json_response(
                state,
                StatusCode::BAD_GATEWAY,
                json!({ "error": format!("Upstream read error: {e}") }),
            );
        }
    };

    let out_bytes = if is_html {
        let text = String::from_utf8_lossy(&bytes);
        rewrite_proxied_html(&text, port).into_bytes()
    } else {
        bytes
    };

    let mut response = (
        status,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        out_bytes,
    )
        .into_response();
    let (name, value) = crate::preview_origin::who_may_frame_a_preview(state);
    response.headers_mut().insert(name, value);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_proxied_html_injects_bridges_and_rewrites_root_assets() {
        let src = "<!doctype html><html><head><link rel=\"stylesheet\" href=\"/src/app.css\"></head><body><script type=\"module\" src=\"/@vite/client\"></script><script src=\"//cdn.example.com/x.js\"></script></body></html>";
        let out = rewrite_proxied_html(src, 5173);
        assert!(out.contains("<base href=\"/dev-proxy/5173/\">"));
        assert!(out.contains("href=\"/dev-proxy/5173/src/app.css\""));
        assert!(out.contains("src=\"/dev-proxy/5173/@vite/client\""));
        assert!(out.contains("src=\"//cdn.example.com/x.js\""));
        assert!(out.contains("recode-runtime-error"));
        assert!(out.contains("recode-element-picked"));
    }
}
