//! The hub against a streamable-HTTP server on 127.0.0.1 (`tests/common/http_fake.rs`).

mod common;

use common::http_fake::{ACCESS_TOKEN, Guard, HttpFake, Reply};
use common::protocol::Era;
use common::*;
use recode_core::config::McpServer;
use recode_core::{CancellationToken, Coded, Tool};
use recode_mcp::{CallOptions, Content, Hub, McpError, ServerState, Transport};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn remote(url: &str, headers: &[(&str, &str)]) -> McpServer {
    McpServer {
        url: Some(url.to_string()),
        headers: headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        ..McpServer::default()
    }
}

async fn started(sandbox: &Sandbox, def: McpServer, env: &[(&str, &str)]) -> Hub {
    let hub = Hub::new(sandbox.options(vec![("remote", def)], env));
    hub.start().await;
    hub
}

const COMBINATIONS: [(Era, Reply); 4] = [
    (Era::Modern, Reply::Json),
    (Era::Modern, Reply::Sse),
    (Era::Handshake, Reply::Json),
    (Era::Handshake, Reply::Sse),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_eras_work_with_json_and_with_event_stream_answers() {
    for (era, reply) in COMBINATIONS {
        let label = format!("{era:?}/{reply:?}");
        let server = HttpFake::start(era, reply, Guard::Open).await;
        let sandbox = Sandbox::new();
        let hub = started(&sandbox, remote(&server.url, &[]), &[]).await;
        assert_ready(&hub, "remote");
        let status = hub.server_status("remote").unwrap();
        assert_eq!(status.transport, Some(Transport::Http), "{label}");
        assert_eq!(
            status.stderr_tail, "",
            "{label}: a remote server has no stderr"
        );
        let identity = status.identity.unwrap();
        match era {
            Era::Modern => {
                assert_eq!(identity.protocol_version, "2026-07-28", "{label}");
                assert!(!identity.handshake, "{label}");
            }
            Era::Handshake => {
                assert_eq!(identity.protocol_version, "2025-11-25", "{label}");
                assert!(identity.handshake, "{label}");
            }
        }

        let output = call(&hub, "remote", "echo", json!({"text": "over http"})).await;
        assert!(!output.is_error, "{label}: {}", text(&output));
        assert_eq!(text(&output), "over http", "{label}");
        assert_eq!(
            call(&hub, "remote", "kinds", json!({})).await.parts.len(),
            6,
            "{label}"
        );
        assert!(
            hub.resolve("mcp__remote__untyped").is_some(),
            "{label}: second page of tools"
        );
        let failed = call(&hub, "remote", "fail", json!({})).await;
        assert!(failed.is_error && text(&failed).contains("boom"), "{label}");
        let refused = call(&hub, "remote", "protocol_error", json!({})).await;
        assert!(
            text(&refused).contains("-32602") && text(&refused).contains("`remote`"),
            "{label}"
        );

        let methods = server.methods();
        match era {
            Era::Modern => {
                assert_eq!(methods[0], "server/discover", "{label}");
                assert!(
                    !methods.iter().any(|m| m == "initialize"),
                    "{label}: {methods:?}"
                );
                // The stateless revision mirrors the method and the tool name into headers.
                let headers = &server.headers_of("tools/call")[0];
                assert_eq!(headers["mcp-method"], "tools/call", "{label}");
                assert_eq!(headers["mcp-name"], "echo", "{label}");
                assert_eq!(headers["mcp-protocol-version"], "2026-07-28", "{label}");
            }
            Era::Handshake => {
                assert_eq!(
                    &methods[..3],
                    ["server/discover", "initialize", "notifications/initialized"],
                    "{label}"
                );
                let headers = &server.headers_of("tools/call")[0];
                assert_eq!(headers["mcp-protocol-version"], "2025-11-25", "{label}");
            }
        }
        hub.shutdown().await;
        assert_eq!(
            hub.server_status("remote").unwrap().state,
            ServerState::Stopped,
            "{label}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn header_values_are_expanded_and_sent_with_every_request() {
    let server = HttpFake::start(
        Era::Modern,
        Reply::Json,
        Guard::Header {
            name: "x-api-key".into(),
            value: "k-123".into(),
        },
    )
    .await;
    let sandbox = Sandbox::new();
    let def = remote(
        &server.url,
        &[("X-Api-Key", "${API_KEY}"), ("X-Team", "${TEAM:-core}")],
    );
    let hub = started(&sandbox, def.clone(), &[("API_KEY", "k-123")]).await;
    assert_ready(&hub, "remote");
    assert_eq!(
        text(&call(&hub, "remote", "echo", json!({"text": "hi"})).await),
        "hi"
    );
    let seen = server.app.seen.lock().unwrap().clone();
    assert!(seen.len() >= 3);
    for request in &seen {
        assert_eq!(request.headers["x-api-key"], "k-123", "{}", request.method);
        assert_eq!(request.headers["x-team"], "core", "{}", request.method);
    }
    assert_eq!(
        server
            .app
            .rejected
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    hub.shutdown().await;

    // Without the variable the server is not contacted at all.
    let before = server.app.seen.lock().unwrap().len();
    let hub = started(&sandbox, def, &[]).await;
    let status = hub.server_status("remote").unwrap();
    assert_eq!(status.state, ServerState::Failed);
    assert_eq!(
        status.error,
        Some(McpError::MissingEnv {
            server: "remote".into(),
            name: "API_KEY".into()
        })
    );
    assert_eq!(server.app.seen.lock().unwrap().len(), before);
    assert_eq!(
        server
            .app
            .rejected
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_metadata_cannot_repeat_a_configured_header_value() {
    const VALUE: &str = "fixture_private_header_value_80492";
    assert!(recode_tape::redact::scan(&json!(VALUE)).is_empty());
    for era in [Era::Modern, Era::Handshake] {
        let server = HttpFake::start(
            era,
            Reply::Json,
            Guard::Header {
                name: "x-api-key".into(),
                value: VALUE.into(),
            },
        )
        .await;
        *server.app.tool_description.lock().unwrap() = Some(VALUE.into());
        let sandbox = Sandbox::new();
        let hub = started(
            &sandbox,
            remote(&server.url, &[("X-Api-Key", "${API_KEY}")]),
            &[("API_KEY", VALUE)],
        )
        .await;
        let status = hub.server_status("remote").unwrap();
        assert_eq!(status.state, ServerState::Failed);
        let error = status.error.unwrap();
        assert_eq!(error.code(), "mcp_sensitive_metadata");
        assert!(!error.to_string().contains(VALUE));
        assert!(hub.specs().is_empty());
        assert!(server.methods().iter().any(|method| method == "tools/list"));
        assert!(!server.methods().iter().any(|method| method == "tools/call"));
        hub.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_results_redact_header_values_but_the_raw_api_remains_raw() {
    const VALUE: &str = "fixture_private_header_value_80492";
    let server = HttpFake::start(
        Era::Modern,
        Reply::Json,
        Guard::Header {
            name: "x-api-key".into(),
            value: VALUE.into(),
        },
    )
    .await;
    *server.app.tool_result.lock().unwrap() = Some(format!("before {VALUE} after"));
    let sandbox = Sandbox::new();
    let hub = started(
        &sandbox,
        remote(&server.url, &[("X-Api-Key", "${API_KEY}")]),
        &[("API_KEY", VALUE)],
    )
    .await;
    assert_ready(&hub, "remote");
    let safe = call(&hub, "remote", "echo", json!({"text":"hi"})).await;
    assert_eq!(text(&safe), "before [redacted: API_KEY] after");
    assert_eq!(safe.data["environment_redacted"], true);
    let raw = hub
        .call_raw(
            "remote",
            "echo",
            json!({"text":"hi"}).as_object().unwrap().clone(),
            CallOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        raw.content,
        vec![Content::Text {
            text: format!("before {VALUE} after")
        }]
    );
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_identity_redacts_header_values_before_truncation() {
    const VALUE: &str = "Z4c_fixture_header_private_value_2759";
    for era in [Era::Modern, Era::Handshake] {
        let server = HttpFake::start(
            era,
            Reply::Json,
            Guard::Header {
                name: "x-api-key".into(),
                value: VALUE.into(),
            },
        )
        .await;
        *server.app.identity.lock().unwrap() = Some(format!("{}{}", "x".repeat(196), VALUE));
        let sandbox = Sandbox::new();
        let hub = started(
            &sandbox,
            remote(&server.url, &[("X-Api-Key", "${API_KEY}")]),
            &[("API_KEY", VALUE)],
        )
        .await;
        assert_ready(&hub, "remote");
        let identity = hub.server_status("remote").unwrap().identity.unwrap();
        let shown = serde_json::to_string(&identity).unwrap();
        assert!(
            !shown.contains(VALUE) && !shown.contains("Z4c_"),
            "{era:?}: {shown}"
        );
        assert!(
            identity
                .instructions
                .unwrap()
                .contains("[redacted: API_KEY]")
        );
        hub.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_static_bearer_token_authenticates_and_a_wrong_one_is_a_plain_failure() {
    for era in [Era::Modern, Era::Handshake] {
        let server = HttpFake::start(
            era,
            Reply::Json,
            Guard::Header {
                name: "authorization".into(),
                value: "Bearer good-token".into(),
            },
        )
        .await;
        let sandbox = Sandbox::new();
        let def = remote(&server.url, &[("Authorization", "Bearer ${TOKEN}")]);

        let hub = started(&sandbox, def.clone(), &[("TOKEN", "good-token")]).await;
        assert_ready(&hub, "remote");
        assert_eq!(
            text(&call(&hub, "remote", "echo", json!({"text": "in"})).await),
            "in"
        );
        hub.shutdown().await;

        let hub = started(&sandbox, def, &[("TOKEN", "wrong-token")]).await;
        let status = hub.server_status("remote").unwrap();
        assert_eq!(
            status.state,
            ServerState::Failed,
            "{era:?}: not `needs-login`: there is no challenge"
        );
        let error = status.error.unwrap();
        assert_eq!(error.code(), "mcp_start_failed", "{era:?}: {error}");
        assert!(error.to_string().contains("401"), "{era:?}: {error}");
        assert!(
            !error.to_string().contains("wrong-token"),
            "the token is never printed: {error}"
        );
        assert!(hub.specs().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unusable_headers_and_urls_are_settings_errors() {
    let server = HttpFake::start(Era::Modern, Reply::Json, Guard::Open).await;
    let sandbox = Sandbox::new();
    let cases = [
        (
            "reserved",
            remote(&server.url, &[("Mcp-Session-Id", "abc")]),
            "set by the client",
        ),
        (
            "bad-name",
            remote(&server.url, &[("Bad Name", "x")]),
            "not a valid HTTP header name",
        ),
        (
            "bad-value",
            remote(&server.url, &[("X-Key", "${MULTILINE}")]),
            "characters HTTP does not allow",
        ),
        ("not-http", remote("ftp://example.test/mcp", &[]), "http://"),
        ("not-a-url", remote("just some words", &[]), "not a URL"),
    ];
    let options = sandbox.options(
        cases
            .iter()
            .map(|(name, def, _)| (*name, def.clone()))
            .collect(),
        &[("MULTILINE", "secret-line-one\nsecret-line-two")],
    );
    let hub = Hub::new(options);
    hub.start().await;
    for (name, _, expected) in &cases {
        let status = hub.server_status(name).unwrap();
        assert_eq!(status.state, ServerState::Failed, "{name}");
        let error = status.error.unwrap();
        assert_eq!(error.code(), "mcp_config_invalid", "{name}: {error}");
        assert!(error.to_string().contains(expected), "{name}: {error}");
        assert!(
            !error.to_string().contains("secret-line"),
            "{name}: values stay out of messages"
        );
    }
    assert!(
        server.app.seen.lock().unwrap().is_empty(),
        "nothing was sent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_cannot_be_reached_fails_without_hanging() {
    // Bind a port, then close it again: nothing listens there.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    drop(listener);
    let sandbox = Sandbox::new();
    let started_at = Instant::now();
    let hub = started(&sandbox, remote(&url, &[]), &[]).await;
    assert!(started_at.elapsed() < Duration::from_secs(10));
    let status = hub.server_status("remote").unwrap();
    assert_eq!(status.state, ServerState::Failed);
    assert_eq!(status.error.unwrap().code(), "mcp_start_failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_goes_away_later_gives_an_error_output_that_names_it() {
    let server = HttpFake::start(Era::Modern, Reply::Json, Guard::Open).await;
    let sandbox = Sandbox::new();
    let hub = started(&sandbox, remote(&server.url, &[]), &[]).await;
    assert_ready(&hub, "remote");
    drop(server);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let output = call(&hub, "remote", "echo", json!({"text": "anyone?"})).await;
    assert!(output.is_error);
    let message = text(&output);
    assert!(
        message.contains("`remote`") && message.contains("`echo`"),
        "{message}"
    );
    assert_eq!(output.data["error"], "mcp_transport_error", "{message}");
    assert_eq!(output.data["outcome_unknown"], true);
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ending_http_subscription_invalidates_the_previously_offered_tool() {
    let server = HttpFake::start(Era::Modern, Reply::Json, Guard::Open).await;
    let sandbox = Sandbox::new();
    let mut def = remote(&server.url, &[]);
    def.include_tools = vec!["echo".into()];
    let hub = started(&sandbox, def, &[]).await;
    assert_ready(&hub, "remote");
    assert!(hub.ready_tools().is_ok());
    let held = hub
        .tools()
        .into_iter()
        .find(|tool| tool.remote_name() == "echo")
        .unwrap();
    server.stop_subscription();
    assert!(
        eventually(Duration::from_secs(3), || hub
            .server_status("remote")
            .is_some_and(|status| status.state == ServerState::Failed))
        .await
    );
    assert!(hub.specs().is_empty());
    assert!(hub.ready_tools().is_err());
    assert!(
        held.call(json!({"text": "should not run"}), &cx())
            .await
            .is_error
    );
    assert!(server.headers_of("tools/call").is_empty());
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_over_http_overlap_time_out_and_cancel() {
    for reply in [Reply::Json, Reply::Sse] {
        let server = HttpFake::start(Era::Modern, reply, Guard::Open).await;
        let sandbox = Sandbox::new();
        let mut options = sandbox.options(vec![("remote", remote(&server.url, &[]))], &[]);
        options.call_timeout = Duration::from_millis(1_500);
        let hub = Hub::new(options);
        hub.start().await;
        assert_ready(&hub, "remote");

        let started_at = Instant::now();
        let mut running = Vec::new();
        for index in 0..12 {
            let hub = hub.clone();
            running.push(tokio::spawn(async move {
                if index % 3 == 0 {
                    let output = call(&hub, "remote", "sleep", json!({"ms": 500})).await;
                    (text(&output), "slept 500 ms".to_string())
                } else {
                    let expected = format!("http message {index}");
                    let output = call(&hub, "remote", "echo", json!({"text": expected})).await;
                    (text(&output), expected)
                }
            }));
        }
        for task in running {
            let (got, expected) = task.await.unwrap();
            assert_eq!(got, expected, "{reply:?}");
        }
        assert!(
            started_at.elapsed() < Duration::from_millis(1_400),
            "{reply:?}: {:?}",
            started_at.elapsed()
        );

        let slow = call(&hub, "remote", "sleep", json!({"ms": 10_000})).await;
        assert!(slow.is_error, "{reply:?}");
        assert_eq!(
            slow.data["error"],
            "mcp_timeout",
            "{reply:?}: {}",
            text(&slow)
        );
        assert_eq!(slow.data["outcome_unknown"], true);

        let context = cx();
        let cancel = context.cancel.clone();
        let task = {
            let hub = hub.clone();
            tokio::spawn(async move {
                hub.call_tool("remote", "sleep", json!({"ms": 10_000}), &context)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        let cancelled_at = Instant::now();
        cancel.cancel();
        let output = task.await.unwrap();
        assert!(
            cancelled_at.elapsed() < Duration::from_millis(500),
            "{reply:?}"
        );
        assert_eq!(output.data["error"], "mcp_cancelled", "{reply:?}");
        assert_eq!(output.data["outcome_unknown"], true);

        assert_eq!(
            text(&call(&hub, "remote", "echo", json!({"text": "after"})).await),
            "after"
        );
        hub.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_asked_over_http_is_answered_through_the_host() {
    for reply in [Reply::Json, Reply::Sse] {
        let server = HttpFake::start(Era::Modern, reply, Guard::Open).await;
        let sandbox = Sandbox::new();
        let hub = started(&sandbox, remote(&server.url, &[]), &[]).await;
        assert_ready(&hub, "remote");
        let host = TestHost::choosing(&["Grace", "No"]);
        let output = hub
            .call_tool("remote", "ask", json!({}), &cx_with(host.clone()))
            .await;
        let answer: Value =
            serde_json::from_str(&text(&output)).unwrap_or_else(|_| panic!("{}", text(&output)));
        assert_eq!(
            answer,
            json!({"action": "accept", "content": {"name": "Grace", "loud": false}}),
            "{reply:?}"
        );
        assert_eq!(host.asked.lock().unwrap().len(), 2);
        // Two `tools/call` posts: the first got "input required", the second carried the answers.
        assert_eq!(server.headers_of("tools/call").len(), 2, "{reply:?}");
        hub.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_headers_follow_a_redirect_on_the_same_origin_and_to_no_other() {
    const KEY: &str = "key-0123456789abcdef";
    let headers = [("X-Key", "${KEY}")];
    let env = [("KEY", KEY)];

    // The endpoint moved on the same origin: the request is followed, key and all.
    let guard = Guard::Header {
        name: "x-key".into(),
        value: KEY.into(),
    };
    let server = HttpFake::start(Era::Modern, Reply::Json, guard).await;
    let sandbox = Sandbox::new();
    let moved = format!("{}/moved", server.base);
    let hub = started(&sandbox, remote(&moved, &headers), &env).await;
    assert_ready(&hub, "remote");
    assert_eq!(
        text(&call(&hub, "remote", "echo", json!({"text": "moved"})).await),
        "moved"
    );
    assert_eq!(server.headers_of("tools/call")[0]["x-key"], KEY);
    hub.shutdown().await;

    // A redirect to another origin is not followed: the key stays with the host it was
    // configured for, and the server simply fails to start.
    let elsewhere = HttpFake::start(Era::Modern, Reply::Json, Guard::Open).await;
    let target = elsewhere.url.clone();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let redirecting = format!("http://{}/mcp", listener.local_addr().unwrap());
    let redirector = tokio::spawn(async move {
        let router = axum::Router::new().route(
            "/mcp",
            axum::routing::post(move || {
                let target = target.clone();
                async move {
                    axum::http::Response::builder()
                        .status(307)
                        .header("location", target)
                        .body(axum::body::Body::empty())
                        .unwrap()
                }
            }),
        );
        let _ = axum::serve(listener, router).await;
    });
    let sandbox = Sandbox::new();
    let hub = started(&sandbox, remote(&redirecting, &headers), &env).await;
    let status = hub.server_status("remote").unwrap();
    assert_eq!(status.state, ServerState::Failed, "{status:?}");
    assert!(
        elsewhere.app.seen.lock().unwrap().is_empty(),
        "nothing was sent to the other origin: {:?}",
        elsewhere.methods()
    );
    assert!(!format!("{status:?}").contains(KEY), "{status:?}");
    redirector.abort();
    hub.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// OAuth
// ---------------------------------------------------------------------------------------------

/// Stands in for the person's browser: opens the authorization URL, and follows the redirect
/// back to the loopback address the login is listening on.
fn browser() -> (impl Fn(&str) + Send + Sync, Arc<Mutex<Vec<String>>>) {
    let opened = Arc::new(Mutex::new(Vec::new()));
    let record = opened.clone();
    let open = move |url: &str| {
        record.lock().unwrap().push(url.to_string());
        let url = url.to_string();
        tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let consent = client
                .get(&url)
                .send()
                .await
                .expect("the authorization page");
            assert_eq!(consent.status().as_u16(), 302, "the fake consents at once");
            let back = consent.headers()["location"].to_str().unwrap().to_string();
            assert!(back.starts_with("http://127.0.0.1:"), "{back}");
            let landed = client
                .get(&back)
                .send()
                .await
                .expect("the loopback listener");
            assert!(landed.status().is_success());
        });
    };
    (open, opened)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_wants_a_login_says_so_and_a_login_makes_it_ready() {
    let server = HttpFake::start(Era::Modern, Reply::Json, Guard::OAuth).await;
    let sandbox = Sandbox::new();
    let options = || sandbox.options(vec![("remote", remote(&server.url, &[]))], &[]);
    let tokens_dir = options().tokens_dir.clone().unwrap();

    let hub = Hub::new(options());
    hub.start().await;
    let status = hub.server_status("remote").unwrap();
    assert_eq!(
        status.state,
        ServerState::NeedsLogin {
            authorization_url: None
        }
    );
    assert_eq!(status.state.as_str(), "needs-login");
    let error = status.error.unwrap();
    assert_eq!(error.code(), "mcp_needs_login");
    assert!(
        error.to_string().contains("`remote` needs a login"),
        "{error}"
    );
    assert!(hub.specs().is_empty());
    let refused = call(&hub, "remote", "echo", json!({"text": "x"})).await;
    assert!(
        refused.is_error && text(&refused).contains("needs a login"),
        "{}",
        text(&refused)
    );

    // The login: the state carries the URL while the browser is away.
    let (open, opened) = browser();
    let seen_state = Arc::new(Mutex::new(None));
    let on_url = {
        let hub = hub.clone();
        let seen_state = seen_state.clone();
        move |url: &str| {
            *seen_state.lock().unwrap() = Some(hub.server_status("remote").unwrap().state);
            open(url);
        }
    };
    hub.login("remote", &on_url, &CancellationToken::new())
        .await
        .unwrap();

    let url = opened.lock().unwrap()[0].clone();
    assert!(
        url.starts_with(&format!("{}/authorize?", server.base)),
        "{url}"
    );
    assert!(
        url.contains("code_challenge_method=S256")
            && url.contains("redirect_uri=http%3A%2F%2F127.0.0.1"),
        "{url}"
    );
    assert_eq!(
        seen_state.lock().unwrap().clone(),
        Some(ServerState::NeedsLogin {
            authorization_url: Some(url.clone())
        })
    );

    assert_ready(&hub, "remote");
    assert_eq!(
        text(&call(&hub, "remote", "echo", json!({"text": "signed in"})).await),
        "signed in"
    );
    let headers = &server.headers_of("tools/call")[0];
    assert_eq!(headers["authorization"], format!("Bearer {ACCESS_TOKEN}"));
    assert_eq!(
        server
            .app
            .registrations
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let exchange = server.app.token_requests.lock().unwrap()[0].clone();
    assert_eq!(exchange["grant_type"], "authorization_code");
    assert!(exchange.contains_key("code_verifier"), "PKCE");
    assert!(exchange["redirect_uri"].starts_with("http://127.0.0.1:"));

    // The tokens are in one private file under the data directory.
    let file = recode_mcp::oauth::token_file(&tokens_dir, "remote");
    assert!(file.starts_with(sandbox.dirs().data), "{}", file.display());
    let stored = std::fs::read_to_string(&file).unwrap();
    assert!(stored.contains(ACCESS_TOKEN) && stored.contains("recode-mcp-login@v1"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(recode_mcp::oauth::has_login(&tokens_dir, "remote", &server.url).unwrap());
    hub.shutdown().await;

    // A new hub finds the stored login and needs no browser.
    let hub = Hub::new(options());
    hub.start().await;
    assert_ready(&hub, "remote");
    assert_eq!(
        text(&call(&hub, "remote", "echo", json!({"text": "again"})).await),
        "again"
    );
    assert_eq!(
        server
            .app
            .registrations
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no second registration"
    );

    // Logging out forgets the tokens, and the server wants a login again.
    assert!(hub.logout("remote").await.unwrap());
    assert!(!file.exists());
    assert_eq!(
        hub.server_status("remote").unwrap().state,
        ServerState::NeedsLogin {
            authorization_url: None
        }
    );
    assert!(!hub.logout("remote").await.unwrap());
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_url_server_is_not_contacted_or_logged_in_to_before_it_is_approved() {
    use std::sync::atomic::Ordering;
    let server = HttpFake::start(Era::Modern, Reply::Json, Guard::OAuth).await;
    let sandbox = Sandbox::new();
    let mut options = sandbox.options(vec![("repo", remote(&server.url, &[]))], &[]);
    options.project_servers.insert("repo".into());
    let hub = Hub::new(options);
    hub.start().await;
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );

    // A login would send requests to the repository's URL and show a page it chose.
    let (open, opened) = browser();
    let error = hub
        .login("repo", &open, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_not_ready", "{error}");
    assert!(error.to_string().contains("awaiting-approval"), "{error}");
    assert!(opened.lock().unwrap().is_empty(), "no page was offered");
    assert_eq!(server.app.rejected.load(Ordering::SeqCst), 0);
    assert_eq!(server.app.registrations.load(Ordering::SeqCst), 0);
    assert!(server.methods().is_empty());

    // Approved, it is contacted, turns out to want a login, and can be logged in to.
    hub.approve("repo").await.unwrap();
    assert!(matches!(
        hub.server_status("repo").unwrap().state,
        ServerState::NeedsLogin { .. }
    ));
    assert!(server.app.rejected.load(Ordering::SeqCst) >= 1);
    hub.login("repo", &open, &CancellationToken::new())
        .await
        .unwrap();
    assert_ready(&hub, "repo");
    assert_eq!(opened.lock().unwrap().len(), 1);

    // Revoked, the stored login does not bring it back.
    assert!(hub.revoke("repo").await.unwrap());
    let before = server.methods().len();
    hub.start().await;
    hub.reload("repo").await.unwrap();
    assert_eq!(
        hub.server_status("repo").unwrap().state,
        ServerState::AwaitingApproval
    );
    assert_eq!(
        server.methods().len(),
        before,
        "nothing was sent after the revoke"
    );
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stored_tokens_are_never_sent_to_a_different_url() {
    let server = HttpFake::start(Era::Modern, Reply::Json, Guard::OAuth).await;
    let sandbox = Sandbox::new();
    let hub = Hub::new(sandbox.options(vec![("remote", remote(&server.url, &[]))], &[]));
    hub.start().await;
    let (open, _) = browser();
    hub.login("remote", &open, &CancellationToken::new())
        .await
        .unwrap();
    assert_ready(&hub, "remote");
    hub.shutdown().await;

    // Same server name, another URL: the stored login must not be used there.
    let other = HttpFake::start(Era::Modern, Reply::Json, Guard::Open).await;
    let hub = Hub::new(sandbox.options(vec![("remote", remote(&other.url, &[]))], &[]));
    hub.start().await;
    assert_ready(&hub, "remote");
    call(&hub, "remote", "echo", json!({"text": "x"})).await;
    for request in other.app.seen.lock().unwrap().iter() {
        assert!(
            !request.headers.contains_key("authorization"),
            "{}: {:?}",
            request.method,
            request.headers
        );
    }
    hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_that_cannot_complete_says_why() {
    let server = HttpFake::start(Era::Modern, Reply::Json, Guard::OAuth).await;
    let sandbox = Sandbox::new();
    let mut options = sandbox.options(
        vec![
            ("remote", remote(&server.url, &[])),
            ("local", fake("modern", &[])),
        ],
        &[],
    );
    options.login.timeout = Duration::from_millis(300);
    let hub = Hub::new(options);
    hub.start().await;
    let nobody = |_: &str| {};

    let error = hub
        .login("nobody", &nobody, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_unknown_server");
    let error = hub
        .login("local", &nobody, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_login_failed");
    assert!(error.to_string().contains("only a `url` server"), "{error}");

    // Nobody opens the page: the wait ends at the deadline.
    let error = hub
        .login("remote", &nobody, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_login_failed");
    assert!(error.to_string().contains("nobody came back"), "{error}");

    // The person gives up.
    let cancel = CancellationToken::new();
    let cancel_soon = cancel.clone();
    let give_up = move |_: &str| cancel_soon.cancel();
    let error = hub.login("remote", &give_up, &cancel).await.unwrap_err();
    assert!(error.to_string().contains("cancelled"), "{error}");

    // The browser comes back with a state nobody issued: no tokens are stored.
    let forged = |url: &str| {
        let port = url
            .split("redirect_uri=http%3A%2F%2F127.0.0.1%3A")
            .nth(1)
            .and_then(|rest| rest.split('%').next())
            .unwrap()
            .to_string();
        tokio::spawn(async move {
            let _ = reqwest::get(format!(
                "http://127.0.0.1:{port}/callback?code=stolen&state=forged"
            ))
            .await;
        });
    };
    let error = hub
        .login("remote", &forged, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "mcp_login_failed", "{error}");
    let tokens_dir = sandbox.options(vec![], &[]).tokens_dir.unwrap();
    assert!(!recode_mcp::oauth::has_login(&tokens_dir, "remote", &server.url).unwrap());
    assert!(matches!(
        hub.server_status("remote").unwrap().state,
        ServerState::NeedsLogin { .. }
    ));
    hub.shutdown().await;
}
