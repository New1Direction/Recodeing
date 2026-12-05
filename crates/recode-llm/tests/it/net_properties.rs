//! Properties of the HTTP layer (`recode_llm::http`) that must hold however the network behaves,
//! with the inputs chosen by Hegel (https://hegel.dev): how a reply is split into pieces, where a
//! stream is cut, and what the server does on each attempt.
//!
//! The CI job `network-faults` runs these again with netem on the loopback interface, delaying,
//! dropping, reordering and duplicating packets under the real TCP stack. So no property may
//! depend on how fast the network is: the timeouts here are loose (a lost SYN is resent after 1 s,
//! then 3 s), and nothing is timed.

use crate::common::{End, Reply, TestServer};
use crate::http_retry::{BODY, GOOD_STREAM, deltas, post, read_all};
use hegel::TestCase;
use hegel::generators as gs;
use recode_core::{Block, CancellationToken, Completion, LlmError, StreamEvent};
use recode_llm::http::{HttpOptions, RetryPolicy, Transport};
use std::time::Duration;

const MAX_RETRIES: u32 = 2;
/// A `retry-after` up to this long is waited out; a longer one ends the retries.
const MAX_RETRY_AFTER: Duration = Duration::from_millis(200);

fn options() -> HttpOptions {
    HttpOptions {
        connect_timeout: Duration::from_secs(20),
        idle_timeout: Duration::from_secs(30),
        retry: RetryPolicy {
            max_retries: MAX_RETRIES,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(4),
            max_retry_after: MAX_RETRY_AFTER,
        },
        env_proxy: true,
    }
}

/// Runs one test case on its own runtime.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

/// A well-formed event stream: one event per delta, then the closing event.
struct Script {
    deltas: Vec<String>,
    body: Vec<u8>,
}

fn draw_stream(tc: &TestCase) -> Script {
    let deltas: Vec<String> = tc.draw(
        gs::vecs(gs::text().min_size(1).max_size(12))
            .min_size(1)
            .max_size(6),
    );
    let eol = if tc.draw(gs::booleans()) {
        "\r\n"
    } else {
        "\n"
    };
    let mut body = String::new();
    for delta in &deltas {
        if tc.draw(gs::booleans()) {
            // A keep-alive comment, as providers send while a model thinks.
            body.push_str(&format!(": ping{eol}{eol}"));
        }
        let event = serde_json::json!({ "n": delta });
        body.push_str(&format!("data: {event}{eol}{eol}"));
    }
    body.push_str(&format!("data: {{\"done\":true}}{eol}{eol}"));
    Script {
        deltas,
        body: body.into_bytes(),
    }
}

/// `bytes` split where Hegel chooses, as the network might deliver them. No piece is empty: an
/// empty chunk would end the chunked body.
fn draw_pieces(tc: &TestCase, bytes: &[u8]) -> Vec<Vec<u8>> {
    if bytes.len() < 2 {
        return if bytes.is_empty() {
            Vec::new()
        } else {
            vec![bytes.to_vec()]
        };
    }
    let cuts = tc.draw(
        gs::btree_sets(
            gs::integers::<usize>()
                .min_value(1)
                .max_value(bytes.len() - 1),
        )
        .max_size(24),
    );
    let mut pieces = Vec::with_capacity(cuts.len() + 1);
    let mut from = 0;
    for cut in cuts {
        pieces.push(bytes[from..cut].to_vec());
        from = cut;
    }
    pieces.push(bytes[from..].to_vec());
    pieces
}

fn stream_reply(chunks: Vec<Vec<u8>>, pause_ms: u64, end: End) -> Reply {
    Reply::Stream {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        chunks,
        delay: Duration::from_millis(pause_ms),
        end,
    }
}

fn text_of(completion: &Completion) -> String {
    completion
        .message
        .blocks
        .iter()
        .filter_map(Block::as_text)
        .collect()
}

/// Sends one request to a server that answers with `replies`, and reads the whole reply.
async fn exchange(
    replies: Vec<Reply>,
) -> (
    TestServer,
    Result<Vec<Result<StreamEvent, LlmError>>, LlmError>,
) {
    let server = TestServer::start(replies).await;
    let transport = Transport::new("test", &server.url(), &options()).expect("transport");
    let cancel = CancellationToken::new();
    let result = match post(&transport, &server.url(), &cancel).await {
        Ok(body) => Ok(read_all(body, cancel).await),
        Err(error) => Err(error),
    };
    (server, result)
}

#[hegel::test]
fn a_stream_decodes_the_same_however_the_network_splits_it(tc: TestCase) {
    let script = draw_stream(&tc);
    let pieces = draw_pieces(&tc, &script.body);
    let pause_ms = tc.draw(gs::integers::<u64>().max_value(2));
    let (server, result) = block_on(exchange(vec![stream_reply(pieces, pause_ms, End::Clean)]));
    let items = result.expect("a 200 reply");
    assert_eq!(deltas(&items), script.deltas);
    assert!(
        items.iter().all(|item| matches!(
            item,
            Ok(StreamEvent::Text { .. } | StreamEvent::Done { .. })
        )),
        "a well-formed stream needs no repair and has no error: {items:?}"
    );
    match items.last() {
        Some(Ok(StreamEvent::Done { completion })) => {
            assert_eq!(text_of(completion), script.deltas.concat());
        }
        other => panic!("the stream must end with its last event, not {other:?}"),
    }
    assert_eq!(server.hits(), 1);
}

#[hegel::test]
fn a_stream_cut_short_is_never_a_short_success(tc: TestCase) {
    let script = draw_stream(&tc);
    let cut = tc.draw(gs::integers::<usize>().max_value(script.body.len() - 1));
    let pieces = draw_pieces(&tc, &script.body[..cut]);
    // The socket closes mid-body, or the body ends properly but early.
    let end = if tc.draw(gs::booleans()) {
        End::Cut
    } else {
        End::Clean
    };
    let (server, result) = block_on(exchange(vec![stream_reply(pieces, 0, end)]));
    let items = result.expect("a 200 reply");
    let got = deltas(&items);
    assert!(
        script.deltas.starts_with(&got),
        "only whole events arrive, in order: {got:?} of {:?}",
        script.deltas
    );
    match items.last() {
        // All of it can have arrived: a lone `\r` ends a line in SSE, so a stream cut just before
        // its final `\n` is complete.
        Some(Ok(StreamEvent::Done { completion })) => {
            assert_eq!(got, script.deltas, "a reply marked done has every event");
            assert_eq!(text_of(completion), script.deltas.concat());
        }
        Some(Err(LlmError::Incomplete)) => {}
        other => panic!("a cut stream must end as Incomplete, not {other:?}"),
    }
    assert_eq!(server.hits(), 1, "a broken stream is never sent again");
}

/// What the server does with one attempt.
#[derive(Clone, Debug)]
enum Attempt {
    Answers,
    RateLimited {
        retry_after: Option<&'static str>,
    },
    ServerError(u16),
    /// A 429 or 5xx with `x-should-retry: false`.
    Vetoed(u16),
    ClientError(u16),
    /// Reads the request, then closes the connection without a status.
    HangsUp,
}

impl Attempt {
    fn draw(tc: &TestCase) -> Attempt {
        let pick = |options: &[u16]| {
            options[tc.draw(gs::integers::<usize>().max_value(options.len() - 1))]
        };
        match tc.draw(gs::integers::<u8>().max_value(5)) {
            0 => Attempt::Answers,
            1 => Attempt::RateLimited {
                retry_after: [None, Some("0"), Some("0.01"), Some("30")]
                    [tc.draw(gs::integers::<usize>().max_value(3))],
            },
            2 => Attempt::ServerError(pick(&[500, 502, 503, 529])),
            3 => Attempt::Vetoed(pick(&[429, 503])),
            4 => Attempt::ClientError(pick(&[400, 401, 403, 404, 409])),
            _ => Attempt::HangsUp,
        }
    }

    fn reply(&self) -> Reply {
        match self {
            Attempt::Answers => Reply::sse(GOOD_STREAM, 7),
            Attempt::RateLimited { retry_after } => {
                let reply = Reply::json(429, r#"{"error":{"message":"slow down"}}"#);
                match retry_after {
                    Some(wait) => reply.with_header("retry-after", wait),
                    None => reply,
                }
            }
            Attempt::ServerError(status) => Reply::json(*status, r#"{"error":{"message":"busy"}}"#),
            Attempt::Vetoed(status) => Reply::json(*status, r#"{"error":{"message":"no"}}"#)
                .with_header("x-should-retry", "false"),
            Attempt::ClientError(status) => {
                Reply::json(*status, r#"{"error":{"message":"refused"}}"#)
            }
            Attempt::HangsUp => Reply::HangUp,
        }
    }

    /// Whether the send-once rule lets the client try again after this reply.
    fn may_retry(&self) -> bool {
        match self {
            Attempt::RateLimited { retry_after } => retry_after.is_none_or(|wait| {
                Duration::from_secs_f64(wait.parse().expect("seconds")) <= MAX_RETRY_AFTER
            }),
            Attempt::ServerError(_) => true,
            _ => false,
        }
    }

    /// Whether `error` is what this reply becomes when it is the last one (`classify_generic`).
    fn ends_as(&self, error: &LlmError) -> bool {
        match (self, error) {
            (Attempt::RateLimited { .. } | Attempt::Vetoed(429), LlmError::RateLimited { .. }) => {
                true
            }
            (
                Attempt::ServerError(want @ (503 | 529)) | Attempt::Vetoed(want @ 503),
                LlmError::Overloaded { status, .. },
            ) => want == status,
            (Attempt::ServerError(want), LlmError::Server { status, .. }) => want == status,
            (Attempt::ClientError(401 | 403), LlmError::Auth { .. }) => true,
            (Attempt::ClientError(400 | 404 | 409), LlmError::InvalidRequest { .. }) => true,
            (Attempt::HangsUp, LlmError::Network { .. }) => true,
            _ => false,
        }
    }
}

#[hegel::test]
fn a_request_is_sent_again_only_when_the_provider_did_no_work(tc: TestCase) {
    let attempts: Vec<Attempt> = (0..=MAX_RETRIES).map(|_| Attempt::draw(&tc)).collect();
    // The table in `recode_llm::http`: try again only after a retryable reply, and at most
    // MAX_RETRIES times. A request past the script would get the server's "ran out" 500.
    let last = attempts
        .iter()
        .position(|attempt| !attempt.may_retry())
        .unwrap_or(attempts.len() - 1);
    let (server, result) = block_on(exchange(attempts.iter().map(Attempt::reply).collect()));

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        last + 1,
        "attempts {attempts:?}, got {result:?}"
    );
    for request in &requests {
        assert_eq!(
            request.body,
            BODY.as_bytes(),
            "every attempt sends the same bytes"
        );
        assert_eq!(request.headers, requests[0].headers);
    }
    match (&attempts[last], result) {
        (Attempt::Answers, Ok(items)) => {
            assert_eq!(deltas(&items), ["one", "two"]);
            assert!(matches!(items.last(), Some(Ok(StreamEvent::Done { .. }))));
        }
        (attempt, Err(error)) => assert!(attempt.ends_as(&error), "{attempt:?} ended as {error:?}"),
        (attempt, Ok(items)) => panic!("{attempt:?} must fail, but the reply was {items:?}"),
    }
}
