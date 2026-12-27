//! What a request costs and what becomes of one that is answered with an error, checked against
//! the cases that Solo's copy of these rules is checked against too (solo/tests/test_rules.cpp).

use crate::common::{Reply, TestServer};
use futures_util::future::join_all;
use recode_core::config::ConnectionKind;
use recode_core::model::Price;
use recode_core::{
    CancellationToken, Channel, LlmError, Message, ModelRequest, Provider, Tempo, Usage,
};
use recode_llm::caps::{ModelInfo, lookup};
use recode_llm::http::HttpFailure;
use recode_llm::{
    AnthropicProvider, ConnectionSpec, HttpOptions, OpenAiChatProvider, OpenAiResponsesProvider,
    RetryPolicy, drain,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use std::time::Duration;

const PRICES: &str = include_str!("../../../recode-tape/tests/recode-prices-v1.json");
const RETRIES: &str = include_str!("../../../recode-tape/tests/recode-retries-v1.json");
const REPLIES: &str = include_str!("../../../recode-tape/tests/recode-reply-counts-v1.json");

fn read(text: &str, policy: &str) -> Value {
    let doc: Value = serde_json::from_str(text).unwrap();
    assert_eq!(doc["policy"], policy);
    for case in doc["cases"].as_array().unwrap() {
        assert!(
            case["rust"] == case["solo"] || case["why"].is_string(),
            "{} says no reason",
            case["name"]
        );
    }
    doc
}

fn price(value: &Value) -> Option<Price> {
    Some(Price {
        input: value["input"].as_u64()?,
        output: value["output"].as_u64()?,
        cache_read: value["cache_read"].as_u64()?,
        cache_write: value["cache_write"].as_u64()?,
    })
}

#[test]
fn prices_are_what_the_shared_cases_say() {
    let doc = read(PRICES, "recode-prices@v1");
    for case in doc["cases"].as_array().unwrap() {
        let given = &doc["models"][case["model"].as_str().unwrap()];
        let model = ModelInfo {
            id: "made-up",
            base_price: price(&given["price"]),
            long_prompt: given["long_from"].as_u64().zip(price(&given["long_price"])),
            price_change: given["changes_at"].as_u64().zip(price(&given["new_price"])),
            ..*lookup("claude-haiku-5-5").unwrap()
        };
        let used = &case["usage"];
        let usage = Usage {
            input: used["input"].as_u64(),
            output: used["output"].as_u64(),
            cache_read: used["cache_read"].as_u64(),
            cache_write: used["cache_write"].as_u64(),
            ..Usage::default()
        };
        let cost = model
            .price(&usage, Tempo::Steady, case["at"].as_u64().unwrap())
            .and_then(|price| price.cost_micro_usd(&usage));
        assert_eq!(cost, case["rust"].as_u64(), "{}", case["name"]);
    }
}

/// A streamed reply as a server sends it, and what Rust makes of it.
#[tokio::test]
async fn replies_are_counted_as_the_shared_cases_say() {
    let doc = read(REPLIES, "recode-reply-counts@v1");
    let mut wrong = Vec::new();
    for case in doc["cases"].as_array().unwrap() {
        let events = case["events"].as_array().unwrap().iter();
        let body: String = events
            .map(|event| match event.as_str() {
                Some(text) => format!("data: {text}\n\n"),
                None => format!("data: {event}\n\n"),
            })
            .collect();
        let server = TestServer::start(vec![Reply::sse(body.as_bytes(), 4096)]).await;
        let provider = provider(case["format"].as_str().unwrap(), &server);
        let request = ModelRequest::simple("made-up", Channel::Main, "", vec![Message::user("go")]);
        let stream = provider.stream(request, CancellationToken::new()).await;
        let done = drain(stream.unwrap()).await;
        let got = done.map(|done| {
            json!({
                "text": done.message.text(),
                "input": done.usage.input,
                "output": done.usage.output,
                "cache_read": done.usage.cache_read,
                "cache_write": done.usage.cache_write,
            })
        });
        if got.as_ref() != Ok(&case["rust"]) {
            wrong.push(format!("{}: {got:?}", case["name"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The answer as a server gives it, and the wait that Rust reads from it.
fn answer(case: &Value) -> (Reply, Option<Duration>) {
    let status = u16::try_from(case["status"].as_u64().unwrap()).unwrap();
    let body = case["body"].as_str().unwrap_or_default();
    let mut reply = Reply::json(status, body);
    let mut headers = HeaderMap::new();
    for (name, value) in case["headers"].as_object().into_iter().flatten() {
        let value = value.as_str().unwrap();
        reply = reply.with_header(name, value);
        headers.insert(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    let failure = HttpFailure {
        status,
        headers,
        body: body.to_string(),
        connection: "test".to_string(),
    };
    (reply, failure.retry_after())
}

/// A connection to `server` that speaks the format of `from`.
fn provider(from: &str, server: &TestServer) -> Box<dyn Provider> {
    let (kind, key) = match from {
        "anthropic" => (ConnectionKind::Anthropic, "ANTHROPIC_API_KEY"),
        "openai-chat" => (ConnectionKind::OpenaiChat, "OPENAI_API_KEY"),
        _ => (ConnectionKind::OpenaiResponses, "OPENAI_API_KEY"),
    };
    let spec = ConnectionSpec::new("test", kind, server.url()).with_key(key, Some("test-key"));
    let options = HttpOptions::default();
    match from {
        "anthropic" => Box::new(AnthropicProvider::new(spec, &options).unwrap()),
        "openai-chat" => Box::new(OpenAiChatProvider::new(spec, &options).unwrap()),
        _ => Box::new(OpenAiResponsesProvider::new(spec, &options).unwrap()),
    }
}

/// What a connection made of a server that gives `reply` first: it asked again, or it stopped.
async fn outcome(from: &str, reply: Reply) -> &'static str {
    let server = TestServer::start(vec![reply, Reply::json(400, "{}")]).await;
    let provider = provider(from, &server);
    let request = ModelRequest::simple("made-up", Channel::Main, "", vec![Message::user("go")]);
    let result = match provider.stream(request, CancellationToken::new()).await {
        Ok(stream) => drain(stream).await.map(|_| ()),
        Err(error) => Err(error),
    };
    match (server.hits(), result) {
        (2, _) => "again",
        (1, Err(LlmError::ContextOverflow { .. })) => "too_long",
        (1, Err(_)) => "stop",
        (hits, result) => panic!("{hits} requests, {result:?}"),
    }
}

/// Every answer comes from a server of its own, all at once: some name a wait of a second, which is
/// waited out.
#[tokio::test]
async fn errors_are_read_as_the_shared_cases_say() {
    let doc = read(RETRIES, "recode-retries@v1");
    let cases = doc["cases"].as_array().unwrap().iter();
    let answers = cases.flat_map(|case| {
        let answers = case["answers"].as_array().unwrap().iter();
        answers.map(move |answer| (case, answer))
    });
    let wrong = join_all(answers.map(|(case, given)| async move {
        let (reply, wait) = answer(given);
        let wait = wait.map(|wait| wait.as_millis());
        let then = outcome(given["from"].as_str().unwrap_or("openai"), reply).await;
        let as_said = then == case["rust"] && wait == given["wait_ms"].as_u64().map(u128::from);
        (!as_said).then(|| format!("{}: {given}: {then}, {wait:?} ms", case["name"]))
    }))
    .await;
    let wrong: Vec<String> = wrong.into_iter().flatten().collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    let policy = RetryPolicy::default();
    assert_eq!(doc["times"]["rust"], policy.max_retries);
    assert_eq!(doc["first_wait_ms"], policy.base_delay.as_millis() as u64);
    assert_eq!(doc["longest_wait_ms"], policy.max_delay.as_millis() as u64);
}
