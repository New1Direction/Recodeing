//! The send-once rule, checked against a local server that counts requests.

use crate::common::{End, NOBODY, Reply, TestServer};
use bytes::Bytes;
use futures_util::StreamExt;
use recode_core::content::Message;
use recode_core::{CancellationToken, Coded, Completion, LlmError, StopReason, StreamEvent, Usage};
use recode_llm::http::{
    Flow, FrameDecoder, HttpOptions, RetryPolicy, Transport, Verdict, classify_generic, decode_sse,
    set_header,
};
use recode_llm::sse::{SseFrame, SsePayload};
use reqwest::header::HeaderMap;
use std::time::{Duration, Instant};

pub(crate) const BODY: &str = r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#;
pub(crate) const GOOD_STREAM: &[u8] =
    b"data: {\"n\":\"one\"}\n\ndata: {\"n\":\"two\"}\n\ndata: {\"done\":true}\n\n";

fn options() -> HttpOptions {
    HttpOptions {
        connect_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(10),
        retry: RetryPolicy {
            max_retries: 2,
            base_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(80),
            max_retry_after: Duration::from_millis(500),
        },
        env_proxy: true,
    }
}

fn transport(url: &str, options: &HttpOptions) -> Transport {
    Transport::new("test", url, options).unwrap()
}

pub(crate) async fn post(
    transport: &Transport,
    url: &str,
    cancel: &CancellationToken,
) -> Result<recode_llm::http::ResponseBody, LlmError> {
    let mut headers = HeaderMap::new();
    set_header(&mut headers, "x-test", "1", false).unwrap();
    transport
        .post_json(
            &format!("{url}/v1/things"),
            &headers,
            Bytes::from_static(BODY.as_bytes()),
            &classify_generic,
            cancel,
        )
        .await
}

/// `{"n": "<text>"}` becomes a text delta; `{"done": true}` ends the reply.
pub(crate) struct Counter {
    pub(crate) text: String,
}

impl FrameDecoder for Counter {
    fn frame(&mut self, frame: SseFrame, out: &mut Vec<StreamEvent>) -> Result<Flow, LlmError> {
        let SsePayload::Json(value) = frame.payload else {
            return Ok(Flow::Continue);
        };
        if let Some(delta) = value.get("n").and_then(|n| n.as_str()) {
            self.text.push_str(delta);
            out.push(StreamEvent::Text {
                index: 0,
                delta: delta.to_string(),
            });
        }
        if value.get("done").is_some() {
            out.push(StreamEvent::Done {
                completion: Box::new(Completion {
                    message: Message::assistant(vec![recode_core::Block::text(self.text.clone())]),
                    stop: StopReason::EndTurn,
                    usage: Usage::default(),
                    served_by: None,
                }),
            });
            return Ok(Flow::Finished);
        }
        Ok(Flow::Continue)
    }
}

pub(crate) async fn read_all(
    body: recode_llm::http::ResponseBody,
    cancel: CancellationToken,
) -> Vec<Result<StreamEvent, LlmError>> {
    let mut stream = decode_sse(
        body,
        Counter {
            text: String::new(),
        },
        cancel,
    );
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item);
    }
    items
}

pub(crate) fn deltas(items: &[Result<StreamEvent, LlmError>]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| match item {
            Ok(StreamEvent::Text { delta, .. }) => Some(delta.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn rate_limit_then_success_is_retried_with_identical_bytes() {
    let server = TestServer::start(vec![
        Reply::json(429, r#"{"error":{"message":"slow down"}}"#),
        Reply::sse(GOOD_STREAM, 7),
    ])
    .await;
    let transport = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    assert_eq!(body.status(), 200);
    let items = read_all(body, cancel).await;
    assert_eq!(deltas(&items), vec!["one", "two"]);
    assert!(matches!(items.last(), Some(Ok(StreamEvent::Done { .. }))));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, BODY.as_bytes());
    assert_eq!(requests[1].body, requests[0].body);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/v1/things");
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    assert_eq!(requests[0].header("x-test"), Some("1"));
    let agent = requests[0].header("user-agent").unwrap();
    assert!(agent.starts_with("recode/"), "{agent}");
}

#[tokio::test]
async fn retry_after_is_waited_out() {
    let server = TestServer::start(vec![
        Reply::json(429, "{}").with_header("retry-after", "0.15"),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport = transport(&server.url(), &options());
    let started = Instant::now();
    let result = post(&transport, &server.url(), &CancellationToken::new()).await;
    assert!(result.is_ok());
    assert!(
        started.elapsed() >= Duration::from_millis(150),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(server.hits(), 2);
}

#[tokio::test]
async fn server_error_before_any_body_is_retried() {
    for status in [500, 502, 503, 529] {
        let server = TestServer::start(vec![
            Reply::json(status, r#"{"error":{"message":"try again"}}"#),
            Reply::sse(GOOD_STREAM, 64),
        ])
        .await;
        let transport = transport(&server.url(), &options());
        let result = post(&transport, &server.url(), &CancellationToken::new()).await;
        assert!(result.is_ok(), "{status}: {:?}", result.err());
        assert_eq!(server.hits(), 2, "{status}");
    }
}

#[tokio::test]
async fn retries_stop_after_the_limit_and_report_the_last_error() {
    let server = TestServer::start(vec![
        Reply::json(500, r#"{"error":{"message":"first"}}"#),
        Reply::json(503, r#"{"error":{"message":"second"}}"#),
        Reply::json(500, r#"{"error":{"message":"third"}}"#),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport = transport(&server.url(), &options());
    let error = post(&transport, &server.url(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(
        error,
        LlmError::Server {
            status: 500,
            message: "third".into()
        }
    );
    assert_eq!(server.hits(), 3, "one try and two retries");

    let mut no_retries = options();
    no_retries.retry = RetryPolicy::none();
    let server = TestServer::start(vec![Reply::json(429, "{}"), Reply::sse(GOOD_STREAM, 64)]).await;
    let transport = Transport::new("test", &server.url(), &no_retries).unwrap();
    let error = post(&transport, &server.url(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::RateLimited { .. }), "{error:?}");
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn client_errors_are_not_retried() {
    let cases: Vec<(u16, &str, LlmError)> = vec![
        (
            400,
            r#"{"error":{"message":"bad field"}}"#,
            LlmError::InvalidRequest {
                status: 400,
                message: "bad field".into(),
            },
        ),
        (
            400,
            r#"{"error":{"message":"prompt is too long: 1200000 tokens"}}"#,
            LlmError::ContextOverflow {
                message: "prompt is too long: 1200000 tokens".into(),
            },
        ),
        (
            401,
            r#"{"error":{"message":"bad key"}}"#,
            LlmError::Auth {
                connection: "test".into(),
                status: 401,
            },
        ),
        (
            403,
            "",
            LlmError::Auth {
                connection: "test".into(),
                status: 403,
            },
        ),
        (
            404,
            "not here",
            LlmError::InvalidRequest {
                status: 404,
                message: "not here".into(),
            },
        ),
        (
            408,
            "",
            LlmError::InvalidRequest {
                status: 408,
                message: "(no error message in the response)".into(),
            },
        ),
        (
            409,
            "conflict",
            LlmError::InvalidRequest {
                status: 409,
                message: "conflict".into(),
            },
        ),
        (
            307,
            "",
            LlmError::Server {
                status: 307,
                message: "(no error message in the response)".into(),
            },
        ),
    ];
    for (status, body, expected) in cases {
        let server = TestServer::start(vec![
            Reply::json(status, body).with_header("location", "http://127.0.0.1:1/elsewhere"),
            Reply::sse(GOOD_STREAM, 64),
        ])
        .await;
        let transport = transport(&server.url(), &options());
        let error = post(&transport, &server.url(), &CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error, expected, "{status}");
        assert_eq!(server.hits(), 1, "{status} must not be retried");
    }
}

#[tokio::test]
async fn should_retry_false_and_long_waits_and_vetoes_stop_a_retry() {
    // The provider says not to.
    let server = TestServer::start(vec![
        Reply::json(429, "{}").with_header("x-should-retry", "false"),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport_a = transport(&server.url(), &options());
    let error = post(&transport_a, &server.url(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::RateLimited { .. }));
    assert_eq!(server.hits(), 1);

    // The wait asked for is longer than we are willing to sit through silently.
    let server = TestServer::start(vec![
        Reply::json(429, "{}").with_header("retry-after", "3600"),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport_b = transport(&server.url(), &options());
    let started = Instant::now();
    let error = post(&transport_b, &server.url(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(
        error,
        LlmError::RateLimited {
            connection: "test".into(),
            retry_after_ms: Some(3_600_000)
        }
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(server.hits(), 1);

    // The adapter vetoes (Anthropic's spend cap is the real case).
    let server = TestServer::start(vec![Reply::json(429, "{}"), Reply::sse(GOOD_STREAM, 64)]).await;
    let transport_c = transport(&server.url(), &options());
    let veto = |failure: &recode_llm::http::HttpFailure| Verdict {
        retry: false,
        ..classify_generic(failure)
    };
    let error = transport_c
        .post_json(
            &server.url(),
            &HeaderMap::new(),
            Bytes::from_static(b"{}"),
            &veto,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::RateLimited { .. }));
    assert_eq!(server.hits(), 1);

    // An adapter cannot ask for a retry the rule does not allow.
    let server = TestServer::start(vec![Reply::json(400, "{}"), Reply::sse(GOOD_STREAM, 64)]).await;
    let transport_d = transport(&server.url(), &options());
    let eager = |failure: &recode_llm::http::HttpFailure| Verdict {
        retry: true,
        ..classify_generic(failure)
    };
    let error = transport_d
        .post_json(
            &server.url(),
            &HeaderMap::new(),
            Bytes::from_static(b"{}"),
            &eager,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::InvalidRequest { .. }));
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn stream_cut_mid_body_is_incomplete_and_not_retried() {
    let server = TestServer::start(vec![
        Reply::sse(b"data: {\"n\":\"one\"}\n\ndata: {\"n\":\"tw", 9).ending(End::Cut),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    let items = read_all(body, cancel).await;
    assert_eq!(deltas(&items), vec!["one"]);
    assert_eq!(items.last(), Some(&Err(LlmError::Incomplete)));
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Ok(StreamEvent::Done { .. })))
    );
    assert_eq!(server.hits(), 1, "a broken stream must never be re-sent");
}

#[tokio::test]
async fn stream_that_ends_without_its_last_event_is_incomplete() {
    let server = TestServer::start(vec![Reply::sse(
        b"data: {\"n\":\"one\"}\n\ndata: {\"n\":\"two\"}\n\n",
        11,
    )])
    .await;
    let transport = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    let items = read_all(body, cancel).await;
    assert_eq!(deltas(&items), vec!["one", "two"]);
    assert_eq!(items.last(), Some(&Err(LlmError::Incomplete)));
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn empty_body_is_labelled_then_incomplete() {
    let server = TestServer::start(vec![Reply::sse(b"", 1)]).await;
    let transport = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    let items = read_all(body, cancel).await;
    assert_eq!(
        items,
        vec![
            Ok(StreamEvent::Repair {
                label: "empty_response_body".into()
            }),
            Err(LlmError::Incomplete)
        ]
    );
}

#[tokio::test]
async fn idle_gap_between_chunks_is_a_timeout() {
    let mut options = options();
    options.idle_timeout = Duration::from_millis(150);
    let server = TestServer::start(vec![
        Reply::sse(b"data: {\"n\":\"one\"}\n\n", 64).ending(End::Hang(Duration::from_secs(5))),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport = Transport::new("slow", &server.url(), &options).unwrap();
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    let started = Instant::now();
    let items = read_all(body, cancel).await;
    assert_eq!(deltas(&items), vec!["one"]);
    assert_eq!(
        items.last(),
        Some(&Err(LlmError::Timeout {
            connection: "slow".into(),
            idle_ms: 150
        }))
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn slow_but_steady_stream_is_not_a_timeout() {
    let mut options = options();
    options.idle_timeout = Duration::from_millis(400);
    // Six chunks 100 ms apart: longer in total than the idle limit, never idle for that long.
    let server = TestServer::start(vec![
        Reply::sse(GOOD_STREAM, 10).paced(Duration::from_millis(100)),
    ])
    .await;
    let transport = Transport::new("slow", &server.url(), &options).unwrap();
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    let items = read_all(body, cancel).await;
    assert!(
        matches!(items.last(), Some(Ok(StreamEvent::Done { .. }))),
        "{items:?}"
    );
}

#[tokio::test]
async fn no_status_within_the_idle_limit_is_a_timeout_and_not_retried() {
    let mut options = options();
    options.idle_timeout = Duration::from_millis(150);
    let server = TestServer::start(vec![
        Reply::Silent(Duration::from_secs(5)),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport = Transport::new("mute", &server.url(), &options).unwrap();
    let error = post(&transport, &server.url(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(
        error,
        LlmError::Timeout {
            connection: "mute".into(),
            idle_ms: 150
        }
    );
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn connection_dropped_after_the_request_was_written_is_not_retried() {
    let server = TestServer::start(vec![Reply::HangUp, Reply::sse(GOOD_STREAM, 64)]).await;
    let transport = transport(&server.url(), &options());
    let error = post(&transport, &server.url(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::Network { .. }), "{error:?}");
    assert_eq!(server.hits(), 1, "the request may have been acted on");
}

#[tokio::test]
async fn refused_connection_is_retried_then_reported() {
    let mut options = options();
    options.retry.base_delay = Duration::from_millis(100);
    options.retry.max_delay = Duration::from_millis(100);
    let transport = Transport::new("down", NOBODY, &options).unwrap();
    let started = Instant::now();
    let error = post(&transport, NOBODY, &CancellationToken::new())
        .await
        .unwrap_err();
    // Nothing was written, so the provider did no work and the next request can be sent without a doubt.
    assert_eq!(error.code(), "network_error");
    assert!(error.retryable(), "{error:?}");
    assert_eq!(error.failure_cost_micro_usd(), Some(0), "{error:?}");
    let told = error.to_string();
    assert!(
        told.contains("`down`") && told.contains("nothing was sent"),
        "{told}"
    );
    assert!(
        !told.contains(NOBODY),
        "the URL is kept out of errors: {told}"
    );
    // Two retries, each after at least half the 100 ms delay.
    assert!(
        started.elapsed() >= Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn cancelling_ends_every_wait() {
    // While waiting for the status.
    let server = TestServer::start(vec![Reply::Silent(Duration::from_secs(5))]).await;
    let transport_a = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        canceller.cancel();
    });
    let started = Instant::now();
    let error = post(&transport_a, &server.url(), &cancel)
        .await
        .unwrap_err();
    assert_eq!(error, LlmError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(3));

    // While waiting out a backoff.
    let mut slow_retry = options();
    slow_retry.retry.base_delay = Duration::from_secs(30);
    slow_retry.retry.max_delay = Duration::from_secs(30);
    let server = TestServer::start(vec![Reply::json(500, "{}"), Reply::sse(GOOD_STREAM, 64)]).await;
    let transport_b = Transport::new("test", &server.url(), &slow_retry).unwrap();
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        canceller.cancel();
    });
    let error = post(&transport_b, &server.url(), &cancel)
        .await
        .unwrap_err();
    assert_eq!(error, LlmError::Cancelled);
    assert_eq!(server.hits(), 1);

    // While the body streams.
    let server = TestServer::start(vec![
        Reply::sse(b"data: {\"n\":\"one\"}\n\n", 64).ending(End::Hang(Duration::from_secs(5))),
    ])
    .await;
    let transport_c = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport_c, &server.url(), &cancel).await.unwrap();
    let mut stream = decode_sse(
        body,
        Counter {
            text: String::new(),
        },
        cancel.clone(),
    );
    assert!(matches!(
        stream.next().await,
        Some(Ok(StreamEvent::Text { .. }))
    ));
    cancel.cancel();
    assert_eq!(stream.next().await, Some(Err(LlmError::Cancelled)));
    assert_eq!(stream.next().await, None);

    // Already cancelled: nothing is sent at all.
    let server = TestServer::start(vec![Reply::sse(GOOD_STREAM, 64)]).await;
    let transport_d = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = post(&transport_d, &server.url(), &cancel)
        .await
        .unwrap_err();
    assert_eq!(error, LlmError::Cancelled);
    assert_eq!(server.connections(), 0);
}

#[tokio::test]
async fn repairs_are_surfaced_and_broken_frames_end_the_stream() {
    // A bare JSON line and a missing final blank line: repaired, labelled, reply intact.
    let server = TestServer::start(vec![Reply::sse(
        b"{\"n\":\"one\"}\ndata: {\"n\":\"two\"}\n\ndata: {\"done\":true}",
        5,
    )])
    .await;
    let transport_a = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport_a, &server.url(), &cancel).await.unwrap();
    let items = read_all(body, cancel).await;
    let labels: Vec<String> = items
        .iter()
        .filter_map(|item| match item {
            Ok(StreamEvent::Repair { label }) => Some(label.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        labels,
        vec!["bare_json_without_data_prefix", "protocol_anomaly"]
    );
    assert_eq!(deltas(&items), vec!["one", "two"]);
    assert!(matches!(items.last(), Some(Ok(StreamEvent::Done { .. }))));

    // A frame that is not JSON cannot be repaired: the stream fails rather than lose it.
    let server = TestServer::start(vec![Reply::sse(
        b"data: {\"n\":\"one\"}\n\ndata: {\"n\": \"tw\no\"}\n\ndata: {\"done\":true}\n\n",
        64,
    )])
    .await;
    let transport_b = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport_b, &server.url(), &cancel).await.unwrap();
    let items = read_all(body, cancel).await;
    assert_eq!(deltas(&items), vec!["one"]);
    match items.last() {
        Some(Err(LlmError::Stream { message })) => {
            assert!(message.contains("malformed_json_in_sse_frame"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(items.len(), 2, "nothing follows the error");
}

#[tokio::test]
async fn an_error_page_that_echoes_the_request_does_not_leak_the_key() {
    // Debugging proxies and some gateways print the request they rejected, headers included.
    let key = "sk-ant-api03-very-secret-key";
    let token = "tok-0123456789abcdef";
    let page = format!(
        r#"{{"error":{{"message":"rejected request with x-api-key: {key} and authorization: Bearer {token} (version 2026-10-21, 1 error)"}}}}"#
    );
    for status in [400, 500] {
        let server = TestServer::start(vec![Reply::json(status, &page)]).await;
        let mut no_retries = options();
        no_retries.retry = RetryPolicy::none();
        let transport = Transport::new("test", &server.url(), &no_retries).unwrap();
        let mut headers = HeaderMap::new();
        set_header(&mut headers, "x-api-key", key, true).unwrap();
        set_header(
            &mut headers,
            "authorization",
            &format!("Bearer {token}"),
            true,
        )
        .unwrap();
        set_header(&mut headers, "anthropic-version", "2026-10-21", false).unwrap();
        // Marked sensitive, but far too short to be a secret worth mangling a message for.
        set_header(&mut headers, "x-flag", "1", true).unwrap();
        let error = transport
            .post_json(
                &server.url(),
                &headers,
                Bytes::from_static(b"{}"),
                &classify_generic,
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains(key), "{status}: {shown}");
        assert!(!shown.contains(token), "{status}: {shown}");
        // The rest of the message is still there to read.
        assert!(shown.contains("rejected request with x-api-key"), "{shown}");
        assert!(shown.contains("(version 2026-10-21, 1 error)"), "{shown}");
        // The key did reach the server: only the echo is scrubbed.
        assert_eq!(server.requests()[0].header("x-api-key"), Some(key));
    }
}

#[tokio::test]
async fn a_page_that_is_not_an_event_stream_is_incomplete_and_not_resent() {
    // A captive portal or a misrouted gateway answers 200 with HTML.
    let server = TestServer::start(vec![
        Reply::sse(b"<html>\n<body>Sign in to continue</body>\n</html>\n", 16),
        Reply::sse(GOOD_STREAM, 64),
    ])
    .await;
    let transport = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    let items = read_all(body, cancel).await;
    assert_eq!(
        items,
        vec![
            Ok(StreamEvent::Repair {
                label: "protocol_anomaly".into()
            }),
            Err(LlmError::Incomplete)
        ]
    );
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn whole_bodies_can_be_collected_with_a_size_limit() {
    let server = TestServer::start(vec![
        Reply::json(200, r#"{"input_tokens": 2095}"#),
        Reply::json(200, r#"{"input_tokens": 2095}"#),
    ])
    .await;
    let transport = transport(&server.url(), &options());
    let cancel = CancellationToken::new();
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    assert_eq!(
        body.headers().get("content-type").unwrap(),
        "application/json"
    );
    let bytes = body.collect(1024, &cancel).await.unwrap();
    assert_eq!(bytes, br#"{"input_tokens": 2095}"#);
    let body = post(&transport, &server.url(), &cancel).await.unwrap();
    let error = body.collect(8, &cancel).await.unwrap_err();
    assert!(matches!(error, LlmError::Stream { .. }), "{error:?}");
}
