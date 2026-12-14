//! Authenticated reverse proxy for Live Portals (`/portal/{id}/*`) and Always-On Boxes
//! (`/box/{slug}/*`) with HTML Tap-to-Comment overlay injection and local dev-port discovery.

use crate::bots_api::{blocking, guard, parse, read_allowed};
use crate::{Shared, host_matches, json_response, origin_matches, secret_eq};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use recode_bots::commands;
use recode_bots::store::{bots, boxes, portals};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

const SESSION_COOKIE: &str = "recode_cloud_session";
const MAX_HTML_INJECT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROXY_BODY_BYTES: usize = 8 * 1024 * 1024;
const PROXY_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Deserialize, Default)]
pub(crate) struct TokenQuery {
    #[serde(default)]
    token: Option<String>,
}

fn cookie_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for pair in raw.split(';') {
        let trimmed = pair.trim();
        if let Some(val) = trimmed.strip_prefix(&format!("{SESSION_COOKIE}="))
            && !val.is_empty()
        {
            return Some(val);
        }
    }
    None
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

pub(crate) fn portal_session_authenticated(headers: &HeaderMap, state: &Shared) -> bool {
    if !host_matches(headers, state) {
        return false;
    }
    if bearer_token(headers).is_some_and(|cand| secret_eq(cand, &state.token)) {
        return true;
    }
    cookie_token(headers).is_some_and(|cand| secret_eq(cand, &state.token))
}

fn is_https_request(headers: &HeaderMap, state: &Shared) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.eq_ignore_ascii_case("https"))
        || !state.cloud_access.allowed_origins.is_empty()
}

fn mint_session_redirect(state: &Shared, headers: &HeaderMap, redirect_to: &str) -> Response {
    let secure = if is_https_request(headers, state) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax{secure}",
        state.token
    );
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    if let Ok(val) = HeaderValue::from_str(redirect_to) {
        resp.headers_mut().insert(header::LOCATION, val);
    }
    resp
}

fn escape_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Inject `<base href="...">` (if absent) and the lightweight Tap-to-Comment overlay script into
/// proxied HTML pages so mobile/desktop users can tap any element and comment straight to the Bot.
pub(crate) fn inject_overlay_html(
    html: &str,
    prefix: &str,
    kind: &str,
    target_id: &str,
    bot_id: &str,
    name: &str,
) -> String {
    let script = format!(
        "<script src=\"/portal-overlay.js\" data-kind=\"{}\" data-target-id=\"{}\" data-bot-id=\"{}\" data-name=\"{}\" data-prefix=\"{}\" defer></script>",
        escape_attr(kind),
        escape_attr(target_id),
        escape_attr(bot_id),
        escape_attr(name),
        escape_attr(prefix),
    );
    let mut out = html.to_owned();
    let lower = out.to_ascii_lowercase();
    if !lower.contains("<base ")
        && let Some(head_pos) = lower.find("<head>")
    {
        let insert_at = head_pos + "<head>".len();
        let base_tag = format!("<base href=\"{}/\">", escape_attr(prefix));
        out.insert_str(insert_at, &base_tag);
    }
    let lower_after = out.to_ascii_lowercase();
    if let Some(body_end) = lower_after.rfind("</body>") {
        out.insert_str(body_end, &script);
    } else {
        out.push_str(&script);
    }
    out
}

fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
            | "content-encoding"
            | "accept-encoding"
    )
}

struct UpstreamTarget {
    host: String,
    port: u16,
    prefix: String,
    kind: &'static str,
    target_id: String,
    bot_id: String,
    name: String,
}

async fn forward_to_upstream(
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
    rest: &str,
    target: UpstreamTarget,
) -> Response {
    let Ok((validated_host, validated_port)) =
        portals::validate_target(Some(&target.host), target.port)
    else {
        return (StatusCode::FORBIDDEN, "upstream target denied by policy").into_response();
    };
    let clean_rest = rest.trim_start_matches('/');
    let query = uri
        .query()
        .filter(|q| !q.is_empty())
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let host_part = if validated_host.contains(':') {
        format!("[{validated_host}]")
    } else {
        validated_host
    };
    let upstream_url = format!("http://{host_part}:{validated_port}/{clean_rest}{query}");
    let Ok(client) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PROXY_TIMEOUT)
        .build()
    else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "proxy client init failed",
        )
            .into_response();
    };
    let Ok(req_method) = reqwest::Method::from_bytes(method.as_str().as_bytes()) else {
        return (StatusCode::BAD_REQUEST, "unsupported HTTP method").into_response();
    };
    let mut req = client.request(req_method, &upstream_url);
    req = req.header("accept-encoding", "identity");
    for (k, v) in &headers {
        let name = k.as_str().to_ascii_lowercase();
        if is_hop_by_hop(&name) || name == "cookie" || name == "authorization" {
            continue;
        }
        if let Ok(val) = v.to_str() {
            req = req.header(k.as_str(), val);
        }
    }
    if !body.is_empty() {
        req = req.body(body);
    }
    let upstream = match req.send().await {
        Ok(res) => res,
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("Portal upstream unreachable ({upstream_url}): {err}"),
            )
                .into_response();
        }
    };
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let upstream_headers = upstream.headers().clone();
    let raw_bytes = match upstream.bytes().await {
        Ok(b) if b.len() <= MAX_PROXY_BODY_BYTES => b,
        Ok(_) => return (StatusCode::BAD_GATEWAY, "upstream response too large").into_response(),
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("upstream read failed: {err}"),
            )
                .into_response();
        }
    };

    let final_bytes = if content_type.to_ascii_lowercase().contains("text/html")
        && raw_bytes.len() <= MAX_HTML_INJECT_BYTES
        && let Ok(text) = std::str::from_utf8(&raw_bytes)
    {
        Bytes::from(inject_overlay_html(
            text,
            &target.prefix,
            target.kind,
            &target.target_id,
            &target.bot_id,
            &target.name,
        ))
    } else {
        raw_bytes
    };

    let mut resp = Response::new(axum::body::Body::from(final_bytes));
    *resp.status_mut() = status;
    for (k, v) in &upstream_headers {
        let name = k.as_str().to_ascii_lowercase();
        if is_hop_by_hop(&name) || name == "content-security-policy" || name == "x-frame-options" {
            continue;
        }
        if let (Ok(hk), Ok(hv)) = (
            HeaderName::from_bytes(k.as_str().as_bytes()),
            HeaderValue::from_bytes(v.as_bytes()),
        ) {
            resp.headers_mut().append(hk, hv);
        }
    }
    resp
}

pub(crate) async fn proxy_portal_root(
    State(state): State<Arc<Shared>>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<TokenQuery>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_portal_inner(state, id, String::new(), query, method, uri, headers, body).await
}

pub(crate) async fn proxy_portal_path(
    State(state): State<Arc<Shared>>,
    AxumPath((id, rest)): AxumPath<(String, String)>,
    Query(query): Query<TokenQuery>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_portal_inner(state, id, rest, query, method, uri, headers, body).await
}

#[allow(clippy::too_many_arguments)]
async fn proxy_portal_inner(
    state: Arc<Shared>,
    id: String,
    rest: String,
    query: TokenQuery,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(tok) = query.token.as_deref() {
        if !host_matches(&headers, &state) || !secret_eq(tok.trim(), &state.token) {
            return (StatusCode::FORBIDDEN, "forbidden").into_response();
        }
        let target = if rest.is_empty() {
            format!("/portal/{id}/")
        } else {
            format!("/portal/{id}/{rest}")
        };
        return mint_session_redirect(&state, &headers, &target);
    }
    if !portal_session_authenticated(&headers, &state) {
        return (
            StatusCode::FORBIDDEN,
            "Portal access requires an authenticated Recodeing Cloud session.",
        )
            .into_response();
    }
    let Some(runtime) = state.bots.clone() else {
        return (StatusCode::NOT_FOUND, "bots disabled").into_response();
    };
    let portal_id = id.clone();
    let portal = match tokio::task::spawn_blocking(move || {
        let conn = runtime.open()?;
        portals::get(&conn, &portal_id)
    })
    .await
    {
        Ok(Ok(p)) if p.state == "active" => p,
        Ok(Ok(_)) => return (StatusCode::GONE, "portal is stopped").into_response(),
        _ => return (StatusCode::NOT_FOUND, "portal not found").into_response(),
    };
    forward_to_upstream(
        method,
        uri,
        headers,
        body,
        &rest,
        UpstreamTarget {
            host: portal.target_host,
            port: portal.target_port,
            prefix: format!("/portal/{id}"),
            kind: "portal",
            target_id: portal.id,
            bot_id: portal.bot_id,
            name: portal.name,
        },
    )
    .await
}

pub(crate) async fn proxy_box_root(
    State(state): State<Arc<Shared>>,
    AxumPath(slug): AxumPath<String>,
    Query(query): Query<TokenQuery>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_box_inner(
        state,
        slug,
        String::new(),
        query,
        method,
        uri,
        headers,
        body,
    )
    .await
}

pub(crate) async fn proxy_box_path(
    State(state): State<Arc<Shared>>,
    AxumPath((slug, rest)): AxumPath<(String, String)>,
    Query(query): Query<TokenQuery>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_box_inner(state, slug, rest, query, method, uri, headers, body).await
}

#[allow(clippy::too_many_arguments)]
async fn proxy_box_inner(
    state: Arc<Shared>,
    slug: String,
    rest: String,
    query: TokenQuery,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(tok) = query.token.as_deref() {
        if !host_matches(&headers, &state) || !secret_eq(tok.trim(), &state.token) {
            return (StatusCode::FORBIDDEN, "forbidden").into_response();
        }
        let target = if rest.is_empty() {
            format!("/box/{slug}/")
        } else {
            format!("/box/{slug}/{rest}")
        };
        return mint_session_redirect(&state, &headers, &target);
    }
    if !portal_session_authenticated(&headers, &state) {
        return (
            StatusCode::FORBIDDEN,
            "Box access requires an authenticated Recodeing Cloud session.",
        )
            .into_response();
    }
    let Some(runtime) = state.bots.clone() else {
        return (StatusCode::NOT_FOUND, "bots disabled").into_response();
    };
    let lookup_slug = slug.clone();
    let record = match tokio::task::spawn_blocking(move || {
        let conn = runtime.open()?;
        boxes::get_by_slug(&conn, &lookup_slug)
    })
    .await
    {
        Ok(Ok(b)) if b.state == "running" || b.state == "starting" => b,
        Ok(Ok(_)) => return (StatusCode::SERVICE_UNAVAILABLE, "box is stopped").into_response(),
        _ => return (StatusCode::NOT_FOUND, "box not found").into_response(),
    };
    forward_to_upstream(
        method,
        uri,
        headers,
        body,
        &rest,
        UpstreamTarget {
            host: "127.0.0.1".into(),
            port: record.port,
            prefix: format!("/box/{slug}"),
            kind: "box",
            target_id: record.slug,
            bot_id: record.bot_id,
            name: record.name,
        },
    )
    .await
}

// ---- Portal CRUD & Feedback API ------------------------------------------------------------

#[derive(Deserialize)]
struct CreatePortalBody {
    name: String,
    target_port: u16,
    #[serde(default)]
    target_host: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
}

pub(crate) async fn list_portals(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        let items = portals::list_for_bot(conn, &id)?;
        Ok(json!({ "portals": items }))
    })
    .await
}

pub(crate) async fn create_portal(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let req: CreatePortalBody = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        let portal = portals::create(
            conn,
            &portals::NewPortal {
                bot_id: id,
                task_id: req.task_id,
                name: req.name,
                target_host: req.target_host,
                target_port: req.target_port,
            },
        )?;
        let url = format!("/portal/{}/", portal.id);
        Ok(json!({ "portal": portal, "url": url }))
    })
    .await
}

pub(crate) async fn stop_portal(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, portal_id)): AxumPath<(String, String)>,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        let portal = portals::set_state(conn, &portal_id, "stopped")?;
        Ok(json!({ "portal": portal }))
    })
    .await
}

pub(crate) async fn delete_portal(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, portal_id)): AxumPath<(String, String)>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    if !origin_matches(&headers, &state) {
        return json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({ "error": "forbidden" }),
        );
    }
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        portals::delete(conn, &portal_id)?;
        Ok(json!({ "deleted": portal_id }))
    })
    .await
}

#[derive(Deserialize)]
struct PortalFeedbackBody {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    target_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    viewport: String,
    #[serde(default)]
    selector: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    text: String,
    comment: String,
}

/// Receive a Tap-to-Comment annotation from `/portal-overlay.js` and route it straight to the Bot.
pub(crate) async fn submit_portal_feedback(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    if !portal_session_authenticated(&headers, &state) || !origin_matches(&headers, &state) {
        return json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({ "error": "portal feedback requires an authenticated same-origin session" }),
        );
    }
    if body.len() > 16 * 1024 {
        return json_response(
            &state,
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "feedback body too large" }),
        );
    }
    let req: PortalFeedbackBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid feedback JSON: {err}") }),
            );
        }
    };
    let comment = req.comment.trim();
    if comment.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "comment cannot be empty" }),
        );
    }
    let kind_label = if req.kind == "box" { "Box" } else { "Portal" };
    let title = if req.name.trim().is_empty() {
        req.target_id.trim()
    } else {
        req.name.trim()
    };
    let mut lines = vec![format!(
        "[{kind_label} feedback on \"{title}\" ({} · {})]",
        req.path.trim(),
        req.viewport.trim()
    )];
    if !req.tag.trim().is_empty() || !req.text.trim().is_empty() {
        let snippet: String = req.text.trim().chars().take(120).collect();
        lines.push(format!("Element: <{}> \"{}\"", req.tag.trim(), snippet));
    }
    if !req.selector.trim().is_empty() {
        lines.push(format!("Selector: {}", req.selector.trim()));
    }
    lines.push(format!("Comment: {comment}"));
    let formatted = lines.join("\n");
    blocking(&state, move |conn| {
        let seq = commands::send_message(conn, &id, &formatted)?;
        Ok(json!({ "ok": true, "seq": seq, "bot_id": id }))
    })
    .await
}

/// Discover listening unprivileged local TCP dev ports so users can open a Portal in 1 tap.
pub(crate) async fn discover_ports(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    guard!(read_allowed(&state, &headers));
    let self_port = state
        .host
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
        .unwrap_or(0);
    let ports = tokio::task::spawn_blocking(move || scan_listening_ports(self_port))
        .await
        .unwrap_or_default();
    json_response(&state, StatusCode::OK, json!({ "ports": ports }))
}

fn scan_listening_ports(self_port: u16) -> Vec<Value> {
    let mut found = BTreeSet::new();
    let skip = |p: u16| p < 1024 || p == self_port || p == 7700 || p == 7720 || p == 7842;
    if cfg!(target_os = "linux")
        && let Ok(out) = Command::new("ss")
            .args(["-tlnH"])
            .stdin(Stdio::null())
            .output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if let Some(local) = cols.get(3)
                && let Some((_, port_s)) = local.rsplit_once(':')
                && let Ok(port) = port_s.parse::<u16>()
                && !skip(port)
            {
                found.insert(port);
            }
        }
    } else if let Ok(out) = Command::new("lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fn"])
        .stdin(Stdio::null())
        .output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(addr) = line.strip_prefix('n')
                && let Some((_, port_s)) = addr.rsplit_once(':')
                && let Ok(port) = port_s.parse::<u16>()
                && !skip(port)
            {
                found.insert(port);
            }
        }
    }
    found
        .into_iter()
        .take(24)
        .map(|port| json!({ "port": port, "host": "127.0.0.1" }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_base_and_overlay_script_into_html() {
        let html = "<!doctype html><html><head><title>App</title></head><body><button>Pay</button></body></html>";
        let out = inject_overlay_html(
            html,
            "/portal/p-1",
            "portal",
            "p-1",
            "bot_1",
            "Checkout \"v1\"",
        );
        assert!(out.contains("<base href=\"/portal/p-1/\">"));
        assert!(out.contains("src=\"/portal-overlay.js\""));
        assert!(out.contains("data-bot-id=\"bot_1\""));
        assert!(out.contains("data-name=\"Checkout &quot;v1&quot;\""));
        let script_pos = out.find("/portal-overlay.js").unwrap();
        let body_pos = out.rfind("</body>").unwrap();
        assert!(script_pos < body_pos);
    }
}
