//! Unit tests of the HTTP layer.

use super::*;

#[test]
fn user_agent_names_the_binary_and_version() {
    let agent = user_agent();
    assert!(agent.starts_with("recode/"), "{agent}");
    assert!(agent.len() > "recode/".len());
}

#[test]
fn loopback_hosts_are_recognised() {
    for url in [
        "http://localhost:11434/v1",
        "http://127.0.0.1:8080",
        "http://127.5.5.5/x",
        "http://[::1]:9000/v1",
        "https://api.localhost",
        "http://user:pw@LOCALHOST:1/",
    ] {
        assert!(is_loopback(url), "{url}");
    }
    for url in [
        "https://api.anthropic.com",
        "http://localhost.example.com",
        "http://10.0.0.1",
        "https://notlocalhost:1",
    ] {
        assert!(!is_loopback(url), "{url}");
    }
}

#[test]
fn backoff_grows_and_stays_within_bounds() {
    let policy = RetryPolicy {
        max_retries: 5,
        base_delay: Duration::from_millis(100),
        max_delay: Duration::from_millis(350),
        max_retry_after: Duration::from_secs(1),
    };
    for _ in 0..50 {
        let first = policy.backoff(0);
        assert!(first >= Duration::from_millis(50) && first <= Duration::from_millis(100));
        let second = policy.backoff(1);
        assert!(second >= Duration::from_millis(100) && second <= Duration::from_millis(200));
        let capped = policy.backoff(10);
        assert!(capped >= Duration::from_millis(175) && capped <= Duration::from_millis(350));
    }
    assert_eq!(RetryPolicy::none().max_retries, 0);
}

#[test]
fn backoff_with_absurd_delays_does_not_panic() {
    let policy = RetryPolicy {
        max_retries: u32::MAX,
        base_delay: Duration::MAX,
        max_delay: Duration::MAX,
        max_retry_after: Duration::MAX,
    };
    for attempt in [0, 1, 16, 17, u32::MAX] {
        assert!(policy.backoff(attempt) >= Duration::MAX / 2, "{attempt}");
    }
    let zero = RetryPolicy {
        base_delay: Duration::ZERO,
        ..RetryPolicy::default()
    };
    assert_eq!(zero.backoff(3), Duration::ZERO);
}

#[test]
fn credentials_are_scrubbed_from_text_a_server_sent_back() {
    let mut headers = HeaderMap::new();
    set_header(&mut headers, "x-api-key", "sk-ant-api03-very-secret", true).unwrap();
    set_header(&mut headers, "authorization", "Bearer tok-0123456789", true).unwrap();
    set_header(&mut headers, "x-short", "1", true).unwrap();
    set_header(&mut headers, "anthropic-version", "2026-10-21", false).unwrap();
    let echoed = "bad request: x-api-key=sk-ant-api03-very-secret, \
                  authorization: Bearer tok-0123456789, token tok-0123456789, \
                  version 2026-10-21, 1 error";
    let cleaned = scrub(echoed.to_string(), &headers);
    assert_eq!(
        cleaned,
        "bad request: x-api-key=[redacted], authorization: [redacted], token [redacted], \
         version 2026-10-21, 1 error"
    );
    // Values that are not marked sensitive, and values too short to be a secret, stay.
    assert_eq!(scrub("nothing here".to_string(), &headers), "nothing here");
    assert_eq!(scrub(String::new(), &HeaderMap::new()), "");
}

#[test]
fn bad_header_values_fail_without_echoing_the_value() {
    let mut map = HeaderMap::new();
    let error = set_header(&mut map, "x-api-key", "secret\nvalue", true).unwrap_err();
    assert!(!error.to_string().contains("secret"), "{error}");
    assert!(set_header(&mut map, "bad name", "v", false).is_err());
    set_header(&mut map, "x-api-key", "secret-value", true).unwrap();
    assert!(!format!("{map:?}").contains("secret-value"));
}

#[test]
fn options_take_the_idle_timeout_from_settings() {
    let mut settings = Settings::default();
    settings.limits.idle_timeout_ms = 1234;
    assert_eq!(
        HttpOptions::from_settings(&settings).idle_timeout,
        Duration::from_millis(1234)
    );
}
