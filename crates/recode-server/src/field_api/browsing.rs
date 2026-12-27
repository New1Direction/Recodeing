//! Starting, stopping and navigating the browser, and which sites it may open.

use super::{folder_error, global_browser_policy, origin_of, persistent_profile_dir};
use crate::{Shared, api_authenticated, status_response};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;

/// Strict URL validator allowing only `http`/`https` and blocking link-local/cloud metadata targets.
pub(crate) fn validate_safe_url(raw: &str) -> Result<Url, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err("URL must be between 1 and 2048 characters.");
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Invalid URL format.")?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err("Only `http://` and `https://` URLs are allowed in the Field browser.");
    }
    let Some(host) = parsed.host_str() else {
        return Err("URL must include a hostname.");
    };
    let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if lower == "metadata.google.internal"
        || lower == "metadata.goog"
        || (lower.ends_with(".internal") && lower.contains("metadata"))
    {
        return Err("Cloud metadata hosts are blocked in the Field browser.");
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
                // `::ffff:169.254.169.254` reaches the same IPv4 metadata address.
                if v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.octets()[0] == 169 && v4.octets()[1] == 254)
                {
                    return Err("Link-local and cloud metadata IPs are blocked.");
                }
                // The AWS IPv6 metadata address.
                if v6.segments() == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
                    return Err("Link-local and cloud metadata IPs are blocked.");
                }
            }
        }
    }
    Ok(parsed)
}

pub(crate) async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let policy = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &policy)
            .await,
    )
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct StartOrNavigateRequest {
    #[serde(default)]
    url: String,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    persistent_profile: bool,
}

pub(crate) async fn start_browser(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Option<Json<StartOrNavigateRequest>>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let (url, visible, persistent) = match body {
        Some(Json(req)) => (req.url, req.visible, req.persistent_profile),
        None => (String::new(), false, false),
    };
    // Only a kept session uses the project folder; a fresh one gets a temporary profile.
    let profile_dir = if persistent {
        match persistent_profile_dir(&state) {
            Ok(dir) => dir,
            Err(err) => return folder_error(err),
        }
    } else {
        PathBuf::new()
    };
    if let Err(err) = state
        .field_manager
        .ensure_started_with_opts(&state.http_client, visible, persistent, profile_dir, true)
        .await
    {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    if !url.trim().is_empty() {
        return navigate_to_url(&state, &url).await;
    }
    let policy = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &policy)
            .await,
    )
    .into_response()
}

pub(crate) async fn stop_browser(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    state.field_manager.stop().await;
    let policy = global_browser_policy(&state);
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &policy)
            .await,
    )
    .into_response()
}

pub(super) async fn check_origin_allowed(state: &Shared, url: &Url) -> Result<(), String> {
    let origin = url.origin().ascii_serialization();
    let guard = state.field_manager.inner.lock().await;
    if let Some(p) = guard.domain_policies.get(&origin)
        && p == "deny"
    {
        return Err(format!(
            "Navigation blocked by origin policy (`deny`) for {origin}."
        ));
    }
    Ok(())
}

async fn navigate_to_url(state: &Shared, raw_url: &str) -> Response {
    let valid_url = match validate_safe_url(raw_url) {
        Ok(u) => u,
        Err(msg) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
        }
    };
    if let Err(msg) = check_origin_allowed(state, &valid_url).await {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
    }
    let global = global_browser_policy(state);
    if let Err(err) = state.field_manager.ensure_started(&state.http_client).await {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response();
    }
    {
        let mut guard = state.field_manager.inner.lock().await;
        if let Some(ref mut s) = guard.session {
            s.last_extract = None;
            if let Err(err) = s
                .cdp_call("Page.navigate", json!({ "url": valid_url.as_str() }))
                .await
            {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": err })),
                )
                    .into_response();
            }
            s.wait_for_page_ready(3000).await;
            if let Err(err) = s.refresh_state().await {
                guard.last_error = Some(err);
            }
        }
    }
    Json(
        state
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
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
        let mut guard = state.field_manager.inner.lock().await;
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
            .field_manager
            .snapshot_with_global_policy(&state.http_client, &global)
            .await,
    )
    .into_response()
}
