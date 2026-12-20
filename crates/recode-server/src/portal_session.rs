//! The session of a preview link (`/portal`) or an always-on box (`/box`): the cookie a browser
//! holds after opening the link, and the check that it may see the page.

use crate::{Shared, host_matches, secret_eq};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use sha2::{Digest, Sha256};

const SESSION_COOKIE: &str = "recode_cloud_session";

/// The value of the portal session cookie: a SHA-256 of the dashboard token under a fixed label.
///
/// A browser sends a cookie to every server on the same host name, whatever the port. So the
/// cookie must not be the token: a dev server on another port would receive it and could then
/// call the whole API. This value opens `/portal` and `/box`, and lets a page there send its
/// tap-to-comment feedback to the bot (`POST /api/bots/{id}/portal-feedback`). Nothing else.
///
/// Limits: a server on another port still receives this value. With it that server can open
/// the portals and send feedback, which reaches the bot as a message.
/// It lasts as long as the token does. The link that mints the cookie still carries the token
/// in its query string.
fn portal_session_value(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"recode-portal-session-v1\0");
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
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
    cookie_token(headers).is_some_and(|cand| secret_eq(cand, &portal_session_value(&state.token)))
}

fn is_https_request(headers: &HeaderMap, state: &Shared) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.eq_ignore_ascii_case("https"))
        || !state.cloud_access.allowed_origins.is_empty()
}

pub(crate) fn mint_session_redirect(
    state: &Shared,
    headers: &HeaderMap,
    redirect_to: &str,
) -> Response {
    let secure = if is_https_request(headers, state) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax{secure}",
        portal_session_value(&state.token)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_state;

    fn request_headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:1234"));
        for (name, value) in pairs {
            headers.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    fn minted_cookie_value(state: &Shared) -> String {
        let resp = mint_session_redirect(state, &request_headers(&[]), "/portal/p-1/");
        let cookie = resp.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_owned();
        let (pair, _attributes) = cookie.split_once(';').unwrap();
        pair.strip_prefix("recode_cloud_session=")
            .unwrap()
            .to_owned()
    }

    #[test]
    fn the_portal_cookie_does_not_hold_the_dashboard_token() {
        let state = test_state("demo", None);

        let value = minted_cookie_value(&state);

        assert!(
            !value.contains(&state.token),
            "the cookie carries the token"
        );
        assert_eq!(value.len(), 64, "expected a SHA-256 value in hex");
    }

    #[test]
    fn the_portal_cookie_opens_the_portal_and_not_the_api() {
        let state = test_state("demo", None);
        let value = minted_cookie_value(&state);
        let cookie = format!("recode_cloud_session={value}");

        let with_cookie = request_headers(&[(header::COOKIE, &cookie)]);
        let as_bearer = request_headers(&[
            (header::AUTHORIZATION, &format!("Bearer {value}")),
            (header::ORIGIN, "http://127.0.0.1:1234"),
        ]);

        assert!(portal_session_authenticated(&with_cookie, &state));
        assert!(!crate::api_authenticated(&as_bearer, &state, true));
        assert!(!portal_session_authenticated(&as_bearer, &state));
    }

    #[test]
    fn a_cookie_that_holds_the_dashboard_token_is_refused() {
        let state = test_state("demo", None);
        let old_style = format!("recode_cloud_session={}", state.token);

        let headers = request_headers(&[(header::COOKIE, &old_style)]);

        assert!(!portal_session_authenticated(&headers, &state));
    }

    #[test]
    fn two_dashboards_mint_different_portal_cookies() {
        assert_ne!(
            portal_session_value("token-one"),
            portal_session_value("token-two")
        );
    }
}
