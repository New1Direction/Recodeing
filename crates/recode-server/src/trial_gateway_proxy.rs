//! Same-Origin CSP-Safe Proxy (`POST /api/cloud-gateway/request`) for `Recodeing.app` and
//! `recode dashboard` to talk to the Hosted Cloudflare Free-Trial, 1-Click Site Publish, and
//! Stripe Billing Gateway without loosening `recode-server`'s strict `connect-src 'self'` CSP.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

const MAX_PROXY_BODY_BYTES: usize = 1600 * 1024;

#[derive(Debug, Deserialize)]
struct GatewayProxyReq {
    gateway_url: String,
    path: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    license_token: Option<String>,
    #[serde(default)]
    payload: Option<Value>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new().route("/api/cloud-gateway/request", post(proxy_gateway_request))
}

fn is_allowed_gateway_path(path: &str) -> bool {
    if !path.starts_with('/') || path.contains("..") || path.chars().any(char::is_control) {
        return false;
    }
    let clean = path.split('?').next().unwrap_or("");
    matches!(
        clean,
        "/api/trial/status"
            | "/api/billing/checkout"
            | "/api/billing/claim"
            | "/api/billing/portal"
            | "/api/sites/publish"
    ) || (clean.starts_with("/api/sites/") && clean.ends_with("/export"))
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified() || v6.is_unique_local(),
    }
}

fn validate_gateway_base(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed).map_err(|_| "Invalid gateway URL")?;
    let Some(host) = parsed.host_str() else {
        return Err("Gateway URL missing host");
    };
    let allow_loopback_test = std::env::var("RECODE_ALLOW_LOOPBACK_GATEWAY_TEST")
        .map(|v| v == "1")
        .unwrap_or(false);
    if parsed.scheme() == "http" {
        if allow_loopback_test && host == "127.0.0.1" {
            return Ok(trimmed.to_owned());
        }
        return Err("Cloud Gateway URL must use https://");
    }
    if parsed.scheme() != "https" {
        return Err("Cloud Gateway URL must use https://");
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".local") || lower.ends_with(".internal") {
        return Err("Private or local hostnames are not permitted");
    }
    if let Ok(ip) = host.parse::<IpAddr>()
        && is_private_ip(ip)
    {
        return Err("Private IP gateway addresses are not permitted");
    }
    Ok(trimmed.to_owned())
}

async fn proxy_gateway_request(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_PROXY_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<GatewayProxyReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON gateway proxy request." }),
        );
    };
    let base = match validate_gateway_base(&req.gateway_url) {
        Ok(b) => b,
        Err(msg) => return json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg })),
    };
    if !is_allowed_gateway_path(&req.path) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Disallowed gateway endpoint path." }),
        );
    }

    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };

    let target = format!("{base}{}", req.path);
    let method_upper = req.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
    let mut builder = if method_upper == "POST" {
        client.post(&target)
    } else {
        client.get(&target)
    };
    if let Some(dev) = req.device_id.as_deref().filter(|s| !s.is_empty()) {
        builder = builder.header("X-Recode-Device", &dev[..dev.len().min(64)]);
    }
    if let Some(lic) = req.license_token.as_deref().filter(|s| !s.is_empty()) {
        builder = builder.header("Authorization", format!("Bearer {lic}"));
    }
    if let Some(payload) = req.payload {
        builder = builder.json(&payload);
    }

    match builder.send().await {
        Ok(resp) => {
            let status =
                StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let json_val = resp
                .json::<Value>()
                .await
                .unwrap_or_else(|_| json!({ "error": "Invalid JSON from cloud gateway." }));
            json_response(&state, status, json_val)
        }
        Err(err) => json_response(
            &state,
            StatusCode::BAD_GATEWAY,
            json!({ "error": format!("Gateway unreachable: {err}") }),
        ),
    }
}
