//! Who may ask: host, origin and the session secret.

use super::test_state;
use crate::request_auth::authenticated;
use crate::{api_authenticated, secret_eq};
use axum::http::{HeaderMap, header};

#[test]
fn session_requires_exact_host_origin_and_secret() {
    let state = test_state("mock", None);
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
    headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
    headers.insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        "recode-v1.secret".parse().unwrap(),
    );
    assert!(authenticated(&headers, &state));
    headers.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
    assert!(!authenticated(&headers, &state));
    headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
    headers.insert(header::HOST, "evil.example:1234".parse().unwrap());
    assert!(!authenticated(&headers, &state));
    headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
    headers.insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        "recode-v1.secret-extra".parse().unwrap(),
    );
    assert!(!authenticated(&headers, &state));
}

#[test]
fn a_cookie_never_authenticates_and_only_a_live_session_can_be_rejoined() {
    let live = test_state("live", None);
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, "127.0.0.1:1234".parse().unwrap());
    headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
    // A cookie carrying the secret is what another loopback server would receive.
    headers.insert(header::COOKIE, "recode_session=secret".parse().unwrap());
    headers.insert(header::SEC_WEBSOCKET_PROTOCOL, "recode-v1".parse().unwrap());
    assert!(!authenticated(&headers, &live));
    assert!(!api_authenticated(&headers, &live, true));

    headers.insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        "recode-v1r.secret".parse().unwrap(),
    );
    assert!(authenticated(&headers, &live));
    headers.insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        "recode-v1r.wrong".parse().unwrap(),
    );
    assert!(!authenticated(&headers, &live));

    // A single-use mock session cannot be rejoined after a reload.
    headers.insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        "recode-v1r.secret".parse().unwrap(),
    );
    let mock = test_state("mock", None);
    assert!(!authenticated(&headers, &mock));
}

#[test]
fn secrets_compare_equal_only_when_identical() {
    assert!(secret_eq("secret", "secret"));
    assert!(!secret_eq("secreT", "secret"));
    assert!(!secret_eq("secre", "secret"));
    assert!(!secret_eq("", "secret"));
}
