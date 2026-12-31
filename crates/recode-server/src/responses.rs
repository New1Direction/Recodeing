//! The headers every response carries, and the two plain kinds of response.

use crate::{Shared, pressings_api, preview_origin};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

pub(crate) fn apply_security_headers(response: &mut Response, state: &Shared) {
    let gallery = pressings_api::frame_origin(&state.config);
    let frames = preview_origin::dashboard_frame_sources(state, gallery);
    let csp = format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; connect-src 'self' {}; img-src 'self' data:; media-src 'self' blob:; frame-src {frames}; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        state.cloud_access.connect_src_tokens(&state.host)
    );
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(value) = csp.parse() {
        headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
}

pub(crate) fn status_response(state: &Shared, status: StatusCode) -> Response {
    let mut response = status.into_response();
    apply_security_headers(&mut response, state);
    response
}

pub(crate) fn json_response(state: &Shared, status: StatusCode, body: Value) -> Response {
    json_text(state, status, body.to_string())
}

/// As [`json_response`], for a body that is JSON already.
pub(crate) fn json_text(state: &Shared, status: StatusCode, body: String) -> Response {
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body,
    )
        .into_response();
    apply_security_headers(&mut response, state);
    response
}
