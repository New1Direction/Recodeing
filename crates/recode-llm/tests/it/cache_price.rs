//! What a reply of the Messages API costs when it does not say how long its cache is kept, as the API allows and a gateway
//! may do. Recodeing asks for five minutes only, so that much is known.

use crate::common::{Reply, TestServer};
use recode_core::config::ConnectionKind;
use recode_core::{CancellationToken, Channel, Message, ModelRequest, Provider, Tempo};
use recode_llm::caps::request_cost_micro_usd;
use recode_llm::http::HttpOptions;
use recode_llm::{AnthropicProvider, ConnectionSpec, drain};
use serde_json::{Value, json};

const MODEL: &str = "claude-sonnet-5-5";

/// What was written to the cache for five minutes, the only time that Recodeing asks the Messages API for.
pub fn kept_short(tokens: u64) -> Option<recode_core::model::CacheCreation> {
    Some(recode_core::model::CacheCreation {
        ephemeral_5m_input_tokens: tokens,
        ephemeral_1h_input_tokens: 0,
    })
}

/// In micro-dollars, for a reply with the counts `first` at its beginning and `last` at its end.
async fn cost(first: Value, last: Value) -> Option<u64> {
    let events = [
        json!({"type": "message_start", "message": {"model": MODEL, "usage": first}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Done."}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": last}),
        json!({"type": "message_stop"}),
    ];
    let lines = events.map(|event| format!("data: {event}\n\n")).concat();
    let server = TestServer::start(vec![Reply::sse(lines.as_bytes(), 64)]).await;
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-test"));
    let provider = AnthropicProvider::new(spec, &HttpOptions::default()).unwrap();
    let request = ModelRequest::simple(MODEL, Channel::Main, "be brief", vec![Message::user("go")]);
    let stream = provider.stream(request, CancellationToken::new()).await;
    let reply = drain(stream.unwrap()).await.unwrap();
    request_cost_micro_usd(MODEL, None, &reply.usage, Tempo::Steady)
}

fn wrote(tokens: u64, split: Option<(u64, u64)>) -> Value {
    let mut counts = json!({"input_tokens": 1000, "cache_creation_input_tokens": tokens});
    if let Some((short, long)) = split {
        counts["cache_creation"] =
            json!({"ephemeral_5m_input_tokens": short, "ephemeral_1h_input_tokens": long});
    }
    counts
}

#[tokio::test]
async fn a_reply_that_does_not_say_how_long_its_cache_is_kept_has_a_price() {
    let end = || json!({"output_tokens": 100});
    let known = cost(wrote(8_000, Some((8_000, 0))), end()).await;
    assert!(known.is_some_and(|cost| cost > 0), "{known:?}");
    assert_eq!(cost(wrote(8_000, None), end()).await, known);
    // An example in the documentation of the API has such a reply.
    assert_eq!(cost(wrote(8_000, Some((0, 0))), end()).await, known);
    // The end of a reply has the total once more, and never how long.
    let more = json!({"output_tokens": 100, "cache_creation_input_tokens": 8_000});
    assert_eq!(
        cost(wrote(2_000, Some((2_000, 0))), more.clone()).await,
        known
    );

    // Whoever speaks of an hour has asked for it on the way, and then it has to add up.
    let hour = cost(wrote(8_000, Some((0, 8_000))), end()).await;
    assert!(hour > known, "{hour:?} {known:?}");
    assert_eq!(cost(wrote(8_000, Some((0, 2_000))), end()).await, None);
    assert_eq!(cost(wrote(2_000, Some((0, 2_000))), more).await, None);
}
