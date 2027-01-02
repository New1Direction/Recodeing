//! The Anthropic adapter against a local server that replays fixture streams. The fixtures in
//! `tests/fixtures/anthropic/` are built from the examples in the wire specification.

use crate::cache_price::kept_short;
use crate::common::{End, Reply, TestServer};
use futures_util::StreamExt;
use recode_core::config::ConnectionKind;
use recode_core::{
    Block, CancellationToken, Channel, Completion, LlmError, Message, ModelRequest, Provider,
    StopReason, StreamEvent, Usage,
};
use recode_llm::http::{HttpOptions, RetryPolicy};
use recode_llm::{AnthropicProvider, ConnectionSpec, check_tool_calls, drain};
use serde_json::{Value, json};
use std::time::Duration;

fn fixture(name: &str) -> Vec<u8> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/anthropic");
    let path = format!("{folder}/{name}");
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn options() -> HttpOptions {
    HttpOptions {
        connect_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(10),
        retry: RetryPolicy {
            max_retries: 2,
            base_delay: Duration::from_millis(10),
            max_delay: Duration::from_millis(40),
            max_retry_after: Duration::from_millis(500),
        },
        env_proxy: true,
    }
}

fn provider(server: &TestServer) -> AnthropicProvider {
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-test"));
    AnthropicProvider::new(spec, &options()).unwrap()
}

fn request(model: &str) -> ModelRequest {
    ModelRequest::simple(model, Channel::Main, "be brief", vec![Message::user("go")])
}

type Items = Vec<Result<StreamEvent, LlmError>>;

/// Serve `name` in pieces of `piece` bytes and collect everything the stream yields.
async fn play(name: &str, model: &str, piece: usize) -> (Items, TestServer) {
    let server = TestServer::start(vec![Reply::sse(&fixture(name), piece)]).await;
    let mut stream = match provider(&server)
        .stream(request(model), CancellationToken::new())
        .await
    {
        Ok(stream) => stream,
        Err(error) => panic!("{name}: {error}"),
    };
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item);
    }
    (items, server)
}

fn completion(items: &Items) -> Completion {
    match items.last() {
        Some(Ok(StreamEvent::Done { completion })) => (**completion).clone(),
        other => panic!("the stream did not end with Done: {other:?}"),
    }
}

/// One short word per event, for comparing the order of a stream.
fn outline(items: &Items) -> Vec<String> {
    items
        .iter()
        .map(|item| match item {
            Ok(StreamEvent::Start { model }) => format!("start {model}"),
            Ok(StreamEvent::Text { index, .. }) => format!("text {index}"),
            Ok(StreamEvent::Thinking { index, .. }) => format!("thinking {index}"),
            Ok(StreamEvent::ToolCallStart { index, id, name }) => {
                format!("call {index} {id} {name}")
            }
            Ok(StreamEvent::ToolCallInput { index, .. }) => format!("input {index}"),
            Ok(StreamEvent::BlockEnd { index }) => format!("end {index}"),
            Ok(StreamEvent::Usage { .. } | StreamEvent::Waiting { .. }) => "usage".to_string(),
            Ok(StreamEvent::Repair { label }) => format!("repair {label}"),
            Ok(StreamEvent::Done { .. }) => "done".to_string(),
            Err(error) => format!("error {}", recode_core::Coded::code(error)),
        })
        .collect()
}

fn wire(completion: &Completion) -> &Value {
    &completion.message.origin.as_ref().unwrap().wire
}

#[tokio::test]
async fn text_only() {
    let (items, server) = play("text_only.sse", "claude-opus-5-5", 13).await;
    assert_eq!(
        outline(&items),
        vec![
            "start claude-opus-5-5",
            "usage",
            "text 0",
            "text 0",
            "end 0",
            "usage",
            "done"
        ]
    );
    let deltas: Vec<&str> = items
        .iter()
        .filter_map(|item| match item {
            Ok(StreamEvent::Text { delta, .. }) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, vec!["Hello", ", wörld ✓ 🎸"]);
    // The first usage event is the opening count. Its 3 for the output is from before the reply.
    assert_eq!(
        items[1],
        Ok(StreamEvent::Usage {
            usage: Usage {
                input: Some(2679),
                output: None,
                cache_read: Some(0),
                cache_write: Some(0),
                reasoning: None,
                ..Usage::default()
            }
        })
    );

    let completion = completion(&items);
    assert_eq!(completion.stop, StopReason::EndTurn);
    assert_eq!(completion.served_by, None);
    assert_eq!(
        completion.usage,
        Usage {
            input: Some(2679),
            output: Some(12),
            cache_read: Some(0),
            cache_write: Some(0),
            reasoning: None,
            ..Usage::default()
        }
    );
    assert_eq!(
        completion.message.blocks,
        vec![Block::text("Hello, wörld ✓ 🎸")]
    );
    let origin = completion.message.origin.as_ref().unwrap();
    assert_eq!(origin.family, "anthropic");
    assert_eq!(origin.model, "claude-opus-5-5");
    assert_eq!(
        origin.wire,
        json!([{"type": "text", "text": "Hello, wörld ✓ 🎸"}])
    );
    assert_eq!(completion.message.meta.usage, Some(completion.usage));
    assert_eq!(completion.message.meta.stop, Some(StopReason::EndTurn));
    assert_eq!(server.hits(), 1);

    // The request that produced it: path, credentials, version, a streamed body.
    let sent = &server.requests()[0];
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.path, "/v1/messages");
    assert_eq!(sent.header("x-api-key"), Some("sk-ant-api03-test"));
    assert_eq!(sent.header("anthropic-version"), Some("2026-10-21"));
    assert_eq!(sent.header("anthropic-beta"), None);
    assert_eq!(sent.header("authorization"), None);
    assert_eq!(sent.json()["stream"], true);
}

#[tokio::test]
async fn every_chunk_size_gives_the_same_reply() {
    let (whole, _server) = play("parallel_tools.sse", "claude-opus-5-5", 1 << 20).await;
    let expected = completion(&whole);
    for piece in [1, 2, 3, 7, 64, 500] {
        let (items, _server) = play("parallel_tools.sse", "claude-opus-5-5", piece).await;
        assert_eq!(outline(&items), outline(&whole), "piece size {piece}");
        let got = completion(&items);
        assert_eq!(
            got.message.blocks, expected.message.blocks,
            "piece size {piece}"
        );
        assert_eq!(wire(&got), wire(&expected), "piece size {piece}");
        assert_eq!(got.usage, expected.usage);
    }
}

#[tokio::test]
async fn thinking_with_signatures_and_redacted_thinking() {
    let (items, _server) = play("thinking.sse", "claude-opus-5-5", 50).await;
    assert_eq!(
        outline(&items),
        vec![
            "start claude-opus-5-5",
            "usage",
            // The omitted block streams no text, only its end.
            "end 0",
            "thinking 1",
            "thinking 1",
            "end 1",
            // The redacted block (index 2) is opaque: no events.
            "text 3",
            "end 3",
            "usage",
            "done"
        ]
    );
    let completion = completion(&items);
    assert_eq!(
        completion.message.blocks,
        vec![
            Block::Thinking {
                text: String::new()
            },
            Block::Thinking {
                text: "Confirmed the retry path never refreshes the expired token.".into()
            },
            Block::Opaque {
                family: "anthropic".into(),
                raw: json!({"type": "redacted_thinking", "data": "EmwKAhgBEgyOpaqueRedacted"}),
            },
            Block::text("The token is never refreshed."),
        ]
    );
    // The wire copy is what must be sent back: empty thinking keeps its signature.
    assert_eq!(
        *wire(&completion),
        json!([
            {"type": "thinking", "thinking": "", "signature": "EqMBCkYICxIMOmitted=="},
            {"type": "thinking", "thinking": "Confirmed the retry path never refreshes the expired token.", "signature": "Es8CCkYICxIMSummarized=="},
            {"type": "redacted_thinking", "data": "EmwKAhgBEgyOpaqueRedacted"},
            {"type": "text", "text": "The token is never refreshed."},
        ])
    );
    assert_eq!(
        completion.usage,
        Usage {
            input: Some(12),
            output: Some(503),
            cache_read: Some(40960),
            cache_write: Some(2051),
            cache_creation: kept_short(2051),
            reasoning: Some(120),
            ..Usage::default()
        }
    );
    assert_eq!(completion.usage.context_tokens(), Some(12 + 40960 + 2051));
    assert_eq!(completion.message.text(), "The token is never refreshed.");
}

#[tokio::test]
async fn parallel_tool_calls_with_fragmented_input() {
    let (items, _server) = play("parallel_tools.sse", "claude-opus-5-5", 29).await;
    assert_eq!(
        outline(&items),
        vec![
            "start claude-opus-5-5",
            "usage",
            "end 0",
            "text 1",
            "end 1",
            "call 2 toolu_01A09q90qw90lq917835lq9 read_file",
            "input 2",
            "input 2",
            "end 2",
            "call 3 toolu_01T1x1fJ34qAmk2tNTrN7Up6 read_file",
            "input 3",
            "input 3",
            "input 3",
            "end 3",
            "call 4 toolu_01NoArgs list_players",
            "end 4",
            "usage",
            "done"
        ]
    );
    // The fragments are passed on exactly as they arrived.
    let fragments: Vec<&str> = items
        .iter()
        .filter_map(|item| match item {
            Ok(StreamEvent::ToolCallInput { index: 3, delta }) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        fragments,
        vec![
            "{\"pa",
            "th\": \"b.rs\", \"lines\": [1, ",
            "20], \"note\": \"caf\\u00e9 \\\"quoted\\\"\"}"
        ]
    );

    let completion = completion(&items);
    assert_eq!(completion.stop, StopReason::ToolUse);
    let calls = completion.message.tool_calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].id, "toolu_01A09q90qw90lq917835lq9");
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].input, json!({"path": "src/main.rs"}));
    assert_eq!(
        calls[1].input,
        json!({"path": "b.rs", "lines": [1, 20], "note": "café \"quoted\""})
    );
    // A tool with no arguments streams an empty input, which is `{}`.
    assert_eq!(calls[2].input, json!({}));
    assert_eq!(
        *wire(&completion),
        json!([
            {"type": "thinking", "thinking": "", "signature": "Es8CCkYICxIMParallel=="},
            {"type": "text", "text": "I'll read both files."},
            {"type": "tool_use", "id": "toolu_01A09q90qw90lq917835lq9", "name": "read_file",
             "input": {"path": "src/main.rs"}, "caller": {"type": "direct"}},
            {"type": "tool_use", "id": "toolu_01T1x1fJ34qAmk2tNTrN7Up6", "name": "read_file",
             "input": {"path": "b.rs", "lines": [1, 20], "note": "café \"quoted\""}, "caller": {"type": "direct"}},
            {"type": "tool_use", "id": "toolu_01NoArgs", "name": "list_players",
             "input": {}, "caller": {"type": "direct"}},
        ])
    );
    let check = check_tool_calls(&completion);
    assert_eq!(check.run.len(), 3);
    assert!(check.refused.is_empty());
    assert_eq!(completion.usage.output, Some(89));
}

#[tokio::test]
async fn server_tool_blocks_stay_whole_and_opaque() {
    let (items, _server) = play("server_tools.sse", "claude-opus-5-5", 41).await;
    // Only the text block produces stream events.
    assert_eq!(
        outline(&items),
        vec![
            "start claude-opus-5-5",
            "usage",
            "text 2",
            "end 2",
            "usage",
            "done"
        ]
    );
    let completion = completion(&items);
    assert_eq!(completion.stop, StopReason::EndTurn);
    let expected_wire = json!([
        {"type": "server_tool_use", "id": "srvtoolu_014hJH82Qum7Td6UV8gDXThB", "name": "web_search",
         "input": {"query": "claude shannon birth date"}},
        {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_014hJH82Qum7Td6UV8gDXThB", "content": [
            {"type": "web_search_result", "title": "Claude Shannon - Wikipedia",
             "url": "https://en.wikipedia.org/wiki/Claude_Shannon",
             "encrypted_content": "EqgfCioIARgBIiQ3YTAwMjY1Mi1mZjM5", "page_age": "April 30, 2025"}
        ]},
        {"type": "text", "text": "Claude Shannon was born on April 30, 1916", "citations": [
            {"type": "web_search_result_location", "url": "https://en.wikipedia.org/wiki/Claude_Shannon",
             "title": "Claude Shannon - Wikipedia", "encrypted_index": "Eo8BCioIAhgBIiQyYjQ0OWJmZi1lNm",
             "cited_text": "Claude Elwood Shannon (April 30, 1916 ..."}
        ]},
    ]);
    assert_eq!(*wire(&completion), expected_wire);
    assert_eq!(
        completion.message.blocks,
        vec![
            Block::Opaque {
                family: "anthropic".into(),
                raw: expected_wire[0].clone()
            },
            Block::Opaque {
                family: "anthropic".into(),
                raw: expected_wire[1].clone()
            },
            Block::text("Claude Shannon was born on April 30, 1916"),
        ]
    );
    // A server tool is not a call for us to run.
    assert!(completion.message.tool_calls().is_empty());
    // message_delta usage is cumulative: it replaces the opening counts, it is not added.
    assert_eq!(completion.usage.input, Some(10682));
    assert_eq!(completion.usage.output, Some(510));
    // Searches are billed apart from tokens, so their count is kept.
    assert_eq!(completion.usage.web_searches, Some(1));
}

#[tokio::test]
async fn refusal_carries_its_category_and_nothing_to_act_on() {
    let (items, _server) = play("refusal.sse", "claude-fable-5-2", 33).await;
    assert_eq!(
        outline(&items),
        vec!["start claude-fable-5-2", "usage", "usage", "done"]
    );
    let completion = completion(&items);
    assert_eq!(
        completion.stop,
        StopReason::Refusal {
            category: Some("cyber".into()),
            explanation: Some(
                "This request was declined because it could enable cyber harm.".into()
            ),
        }
    );
    assert!(completion.message.blocks.is_empty());
    assert_eq!(*wire(&completion), json!([]));
    assert_eq!(completion.usage.input, Some(412));
    assert_eq!(completion.usage.output, Some(0));
    assert_eq!(
        completion.usage.cache_read, None,
        "not reported is not zero"
    );
}

#[tokio::test]
async fn max_tokens_with_a_partial_tool_call_runs_nothing() {
    let (items, _server) = play("max_tokens_partial_tool.sse", "claude-opus-5-5", 17).await;
    let completion = completion(&items);
    assert_eq!(completion.stop, StopReason::MaxTokens);
    let calls = completion.message.tool_calls();
    assert_eq!(calls.len(), 2);
    // The first call parsed. It still must not run: at the output limit a cut input can parse.
    assert_eq!(calls[0].input, json!({"path": "a.txt", "content": "done"}));
    // The second was cut off and its block never closed. Its raw text is kept as a string.
    assert_eq!(
        calls[1].input,
        json!("{\"path\": \"notes.txt\", \"content\": \"The quick brown fo")
    );
    assert!(!calls[1].input.is_object());
    let check = check_tool_calls(&completion);
    assert!(check.run.is_empty());
    assert_eq!(check.refused.len(), 2);
    assert!(check.refused[0].1.contains("output limit"));
    // The wire copy can be sent back: the cut input is wrapped in an object.
    assert_eq!(
        wire(&completion)[2],
        json!({"type": "tool_use", "id": "toolu_02Cut", "name": "write_file",
               "input": {"INVALID_JSON": "{\"path\": \"notes.txt\", \"content\": \"The quick brown fo"}})
    );
    // The open block was closed when the message ended.
    let outline = outline(&items);
    assert!(outline.contains(&"end 2".to_string()), "{outline:?}");
}

#[tokio::test]
async fn tool_call_with_unparseable_input_is_surfaced_not_run() {
    let (items, _server) = play("invalid_tool_json.sse", "claude-opus-5-5", 23).await;
    let completion = completion(&items);
    assert_eq!(completion.stop, StopReason::ToolUse);
    let check = check_tool_calls(&completion);
    assert_eq!(check.run.len(), 1);
    assert_eq!(check.run[0].id, "toolu_01Good");
    assert_eq!(check.refused.len(), 1);
    assert_eq!(check.refused[0].0.id, "toolu_02Bad");
    assert_eq!(
        check.refused[0].0.input,
        json!("{\"path\": \"b.rs\", \"lines\": [1, 2")
    );
    assert_eq!(check.refused[0].1, "its input was not valid JSON");
    assert_eq!(
        wire(&completion)[1]["input"],
        json!({"INVALID_JSON": "{\"path\": \"b.rs\", \"lines\": [1, 2"})
    );
}

#[tokio::test]
async fn error_event_after_the_reply_began_is_a_stream_error() {
    let (items, server) = play("error_mid_stream.sse", "claude-opus-5-5", 31).await;
    assert_eq!(
        outline(&items),
        vec![
            "start claude-opus-5-5",
            "usage",
            "text 0",
            "error stream_error"
        ]
    );
    let Some(Err(error)) = items.last() else {
        panic!("{items:?}");
    };
    match error {
        LlmError::Stream { message } => {
            assert!(message.contains("overloaded_error"), "{message}");
            assert!(message.contains("Overloaded"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // Part of a reply arrived, so this is not something to retry on its own.
    assert!(!recode_core::Coded::retryable(error));
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn error_event_before_the_reply_began_maps_to_its_http_meaning() {
    let (items, server) = play("error_before_start.sse", "claude-opus-5-5", 31).await;
    assert_eq!(
        items,
        vec![Err(LlmError::Overloaded {
            connection: "anthropic".into(),
            status: 529
        })]
    );
    // Body bytes were read, so the adapter itself does not send the request again.
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn pause_turn_keeps_the_unanswered_server_call() {
    let (items, _server) = play("pause_turn.sse", "claude-opus-5-5", 19).await;
    let completion = completion(&items);
    assert_eq!(completion.stop, StopReason::PauseTurn);
    assert_eq!(completion.message.text(), "Fetching the page.");
    assert!(completion.message.tool_calls().is_empty());
    assert_eq!(check_tool_calls(&completion), Default::default());
    assert_eq!(
        *wire(&completion),
        json!([
            {"type": "text", "text": "Fetching the page."},
            {"type": "server_tool_use", "id": "srvtoolu_01234567890abcdef", "name": "web_fetch",
             "input": {"url": "https://example.com/article"}},
        ])
    );
    assert_eq!(completion.usage.output, Some(77));
}

#[tokio::test]
async fn unknown_events_blocks_deltas_and_stop_reasons_are_tolerated() {
    let (items, _server) = play("unknown_things.sse", "claude-opus-5-5", 27).await;
    assert_eq!(
        outline(&items),
        vec![
            "start claude-opus-5-5",
            // The block start carried text already.
            "text 1",
            "text 1",
            "end 1",
            "usage",
            "done"
        ]
    );
    let completion = completion(&items);
    assert_eq!(
        completion.stop,
        StopReason::Other {
            name: "model_context_window_exceeded".into()
        }
    );
    // The unknown block is kept exactly as it started; its unknown delta is not applied.
    assert_eq!(
        *wire(&completion),
        json!([
            {"type": "hologram", "frames": [], "note": null},
            {"type": "text", "text": "Seeded text."},
        ])
    );
    assert_eq!(
        completion.message.blocks,
        vec![
            Block::Opaque {
                family: "anthropic".into(),
                raw: json!({"type": "hologram", "frames": [], "note": null})
            },
            Block::text("Seeded text."),
        ]
    );
    // message_start had no usage; only the final output count is known.
    assert_eq!(
        completion.usage,
        Usage {
            output: Some(9),
            ..Usage::default()
        }
    );
}

#[tokio::test]
async fn fallback_block_names_the_model_that_answered() {
    let (items, _server) = play("fallback.sse", "claude-fable-5-2", 64).await;
    let done = completion(&items);
    assert_eq!(done.served_by.as_deref(), Some("claude-opus-4-8"));
    assert_eq!(
        done.message.origin.as_ref().unwrap().model,
        "claude-opus-4-8"
    );
    assert_eq!(wire(&done)[0]["type"], "fallback");
    assert_eq!(done.message.text(), "Here is a safer way to do that.");

    // A dated snapshot or a shorter alias of the requested model is the same model.
    let (items, _server) = play("text_only.sse", "claude-opus-5-5-20260921", 64).await;
    assert_eq!(completion(&items).served_by, None);
    let (items, _server) = play("text_only.sse", "claude-opus", 64).await;
    assert_eq!(completion(&items).served_by, None);
    // A different model answering is reported.
    let (items, _server) = play("text_only.sse", "claude-haiku-5-5", 64).await;
    assert_eq!(
        completion(&items).served_by.as_deref(),
        Some("claude-opus-5-5")
    );
}

#[tokio::test]
async fn stream_cut_before_message_stop_is_incomplete_and_not_resent() {
    let whole = fixture("parallel_tools.sse");
    let cut = &whole[..whole.len() * 2 / 3];
    for end in [End::Cut, End::Clean] {
        let server = TestServer::start(vec![
            Reply::sse(cut, 40).ending(end),
            Reply::sse(&whole, 40),
        ])
        .await;
        let stream = match provider(&server)
            .stream(request("claude-opus-5-5"), CancellationToken::new())
            .await
        {
            Ok(stream) => stream,
            Err(error) => panic!("{error}"),
        };
        assert_eq!(drain(stream).await, Err(LlmError::Incomplete), "{end:?}");
        assert_eq!(server.hits(), 1, "{end:?}");
    }
}

async fn failure(status: u16, body: &str) -> (LlmError, usize) {
    let server = TestServer::start(vec![
        Reply::json(status, body),
        Reply::sse(&fixture("text_only.sse"), 100),
    ])
    .await;
    let result = provider(&server)
        .stream(request("claude-opus-5-5"), CancellationToken::new())
        .await;
    match result {
        Err(error) => (error, server.hits()),
        Ok(_) => panic!("HTTP {status} should have failed"),
    }
}

#[tokio::test]
async fn http_errors_are_mapped_and_only_safe_ones_retried() {
    // 529 then 429, then the reply: both retried, with the same bytes each time.
    let server = TestServer::start(vec![
        Reply::json(
            529,
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        ),
        Reply::json(
            429,
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
        )
        .with_header("retry-after", "0.01"),
        Reply::sse(&fixture("text_only.sse"), 100),
    ])
    .await;
    let stream = match provider(&server)
        .stream(request("claude-opus-5-5"), CancellationToken::new())
        .await
    {
        Ok(stream) => stream,
        Err(error) => panic!("{error}"),
    };
    assert_eq!(
        drain(stream).await.unwrap().message.text(),
        "Hello, wörld ✓ 🎸"
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|sent| sent.body == requests[0].body));

    let (error, hits) = failure(
        400,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 1000001 tokens > 1000000 maximum"},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#,
    )
    .await;
    assert_eq!(
        error,
        LlmError::ContextOverflow {
            message: "prompt is too long: 1000001 tokens > 1000000 maximum (request req_011CSHoEeqs5C35K2UUqR7Fy)".into()
        }
    );
    assert_eq!(hits, 1);

    let (error, hits) = failure(
        400,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages: roles must alternate"}}"#,
    )
    .await;
    assert_eq!(
        error,
        LlmError::InvalidRequest {
            status: 400,
            message: "messages: roles must alternate".into()
        }
    );
    assert_eq!(hits, 1);

    let (error, hits) = failure(
        401,
        r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
    )
    .await;
    assert_eq!(
        error,
        LlmError::Auth {
            connection: "anthropic".into(),
            status: 401
        }
    );
    assert_eq!(hits, 1);

    let (error, hits) = failure(
        404,
        r#"{"type":"error","error":{"type":"not_found_error","message":"model: claude-opus-5-5"}}"#,
    )
    .await;
    assert_eq!(
        error,
        LlmError::UnknownModel {
            connection: "anthropic".into(),
            model: "claude-opus-5-5".into()
        }
    );
    assert_eq!(hits, 1);

    // The organisation's own spend cap: a 429 that waiting will not fix.
    let (error, hits) = failure(
        429,
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"You have reached your API usage limits","details":{"error_code":"enforced_spend_limit_reached"}}}"#,
    )
    .await;
    assert!(matches!(error, LlmError::RateLimited { .. }), "{error:?}");
    assert_eq!(hits, 1);
}

#[tokio::test]
async fn no_key_fails_before_anything_is_sent() {
    let server = TestServer::start(vec![Reply::sse(&fixture("text_only.sse"), 100)]).await;
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", None);
    let provider = AnthropicProvider::new(spec, &options()).unwrap();
    let result = provider
        .stream(request("claude-opus-5-5"), CancellationToken::new())
        .await;
    let Err(error) = result else {
        panic!("a request without a key should fail");
    };
    assert_eq!(
        error,
        LlmError::NoCredentials {
            connection: "anthropic".into(),
            hint: "set ANTHROPIC_API_KEY".into()
        }
    );
    assert_eq!(
        error.to_string(),
        "no credentials for connection `anthropic`: set ANTHROPIC_API_KEY"
    );
    assert_eq!(server.connections(), 0);
}

#[tokio::test]
async fn oauth_token_is_sent_as_a_bearer_with_its_beta() {
    let server = TestServer::start(vec![Reply::sse(&fixture("text_only.sse"), 100)]).await;
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("sk-ant-oat01-test-token"))
        .with_header("anthropic-workspace-id", "wrkspc_01");
    let provider = AnthropicProvider::new(spec, &options()).unwrap();
    let stream = match provider
        .stream(request("claude-opus-5-5"), CancellationToken::new())
        .await
    {
        Ok(stream) => stream,
        Err(error) => panic!("{error}"),
    };
    drain(stream).await.unwrap();
    let sent = &server.requests()[0];
    assert_eq!(
        sent.header("authorization"),
        Some("Bearer sk-ant-oat01-test-token")
    );
    assert_eq!(sent.header("x-api-key"), None);
    assert_eq!(sent.header("anthropic-beta"), Some("oauth-2025-04-20"));
    assert_eq!(sent.header("anthropic-workspace-id"), Some("wrkspc_01"));
}

#[tokio::test]
async fn cancelling_mid_reply_ends_the_stream() {
    let server = TestServer::start(vec![
        Reply::sse(&fixture("text_only.sse"), 60).paced(Duration::from_millis(60)),
    ])
    .await;
    let cancel = CancellationToken::new();
    let mut stream = match provider(&server)
        .stream(request("claude-opus-5-5"), cancel.clone())
        .await
    {
        Ok(stream) => stream,
        Err(error) => panic!("{error}"),
    };
    assert!(matches!(
        stream.next().await,
        Some(Ok(StreamEvent::Start { .. }))
    ));
    cancel.cancel();
    let mut last = None;
    while let Some(item) = stream.next().await {
        last = Some(item);
    }
    assert_eq!(last, Some(Err(LlmError::Cancelled)));
}
