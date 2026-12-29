//! Who may ask: the host and origin of a request, and the session secret it has to carry.

use crate::{Shared, json_response, preview_origin, secret_eq, status_response};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use serde_json::json;
use std::sync::Arc;

pub(crate) fn host_matches(headers: &HeaderMap, state: &Shared) -> bool {
    headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| preview_origin::is_dashboard_host(state, h))
}

pub(crate) fn origin_matches(headers: &HeaderMap, state: &Shared) -> bool {
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|o| preview_origin::is_dashboard_origin(state, o))
}

fn has_valid_bearer(headers: &HeaderMap, state: &Shared) -> bool {
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    raw.strip_prefix("Bearer ")
        .is_some_and(|candidate| secret_eq(candidate.trim(), &state.token))
}

pub(crate) fn api_authenticated(headers: &HeaderMap, state: &Shared, require_origin: bool) -> bool {
    host_matches(headers, state)
        && (!require_origin || origin_matches(headers, state))
        && has_valid_bearer(headers, state)
}

#[derive(Clone, Copy)]
pub(crate) enum WsAuth {
    /// The first connection, from the private link.
    TokenProtocol,
    /// A reconnect after a page reload. Only a live session can be rejoined.
    ResumeProtocol,
}

/// Subprotocol prefix a reloaded page offers, followed by the session secret.
pub(crate) const RESUME_PROTOCOL_PREFIX: &str = "recode-v1r.";

pub(crate) fn authenticate_ws_with_identity(
    headers: &HeaderMap,
    state: &Shared,
) -> Option<(WsAuth, crate::rbac::ShareIdentity, String)> {
    if !host_matches(headers, state) || !origin_matches(headers, state) {
        return None;
    }
    let protocols = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())?;
    for proto in protocols.split(',').map(str::trim) {
        if let Some(tok) = proto.strip_prefix("recode-v1.")
            && let Some(ident) = crate::rbac::resolve_token_identity(state, tok)
        {
            return Some((WsAuth::TokenProtocol, ident, proto.to_owned()));
        }
        if state.live_manager.is_some()
            && let Some(tok) = proto.strip_prefix(RESUME_PROTOCOL_PREFIX)
            && let Some(ident) = crate::rbac::resolve_token_identity(state, tok)
        {
            return Some((WsAuth::ResumeProtocol, ident, proto.to_owned()));
        }
    }
    None
}

pub(crate) fn authenticate_ws(headers: &HeaderMap, state: &Shared) -> Option<WsAuth> {
    authenticate_ws_with_identity(headers, state)
        .filter(|(_, ident, _)| ident.role == crate::rbac::ShareRole::Owner)
        .map(|(auth, _, _)| auth)
}

#[cfg(test)]
pub(crate) fn authenticated(headers: &HeaderMap, state: &Shared) -> bool {
    authenticate_ws(headers, state).is_some()
}

pub(crate) async fn get_auth(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let ok = has_valid_bearer(&headers, &state);
    let live_ui = state.config.ui_dir.is_some();
    json_response(
        &state,
        StatusCode::OK,
        json!({ "authenticated": ok, "live_ui": live_ui }),
    )
}

pub(crate) async fn post_auth(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state)
        || !origin_matches(&headers, &state)
        || !has_valid_bearer(&headers, &state)
    {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    // No cookie is set: browsers send cookies to every port on 127.0.0.1, which would hand the
    // session secret to any other local server. The page keeps the secret itself.
    json_response(&state, StatusCode::OK, json!({ "authenticated": true }))
}
