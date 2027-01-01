//! A reply that reached its output limit while the model was still thinking, and what goes back of it when the person
//! writes on. The providers refuse a conversation in which a reply ends with its reasoning.

use crate::common::{Reply, TestServer};
use recode_core::config::ConnectionKind;
use recode_core::{CancellationToken, Channel, Message, ModelRequest, Provider, StopReason};
use recode_llm::{
    AnthropicProvider, ConnectionSpec, GeminiProvider, HttpOptions, OpenAiChatProvider,
    OpenAiResponsesProvider, drain,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn events(events: &[Value]) -> String {
    let lines = events.iter().map(|event| match event["type"].as_str() {
        Some(kind) => format!("event: {kind}\ndata: {event}\n\n"),
        None => format!("data: {event}\n\n"),
    });
    lines.collect()
}

/// Gives the connection `cut` as a reply, writes on, and returns the body of the request that goes out then.
async fn sent_after(kind: ConnectionKind, model: &str, cut: &str) -> Value {
    let reply = || Reply::sse(cut.as_bytes(), 64);
    let server = TestServer::start(vec![reply(), reply()]).await;
    let spec = ConnectionSpec::new("made-up", kind, server.url()).with_key("KEY", Some("test-key"));
    let options = HttpOptions::default();
    let provider: Arc<dyn Provider> = match kind {
        ConnectionKind::Anthropic => Arc::new(AnthropicProvider::new(spec, &options).unwrap()),
        ConnectionKind::OpenaiResponses => {
            Arc::new(OpenAiResponsesProvider::new(spec, &options).unwrap())
        }
        ConnectionKind::Gemini => Arc::new(GeminiProvider::new(spec, &options).unwrap()),
        _ => Arc::new(OpenAiChatProvider::new(spec, &options).unwrap()),
    };
    let mut request = ModelRequest::simple(model, Channel::Main, "sys", vec![Message::user("one")]);
    for writes_on in [true, false] {
        let stream = provider.stream(request.clone(), CancellationToken::new());
        let reply = drain(stream.await.unwrap()).await.unwrap();
        assert_eq!(reply.stop, StopReason::MaxTokens);
        if writes_on {
            request
                .messages
                .extend([reply.message, Message::user("two")]);
        }
    }
    server.requests()[1].json()
}

fn claude(blocks: &[(&str, &str)]) -> String {
    let message = json!({"id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [], "stop_reason": null, "stop_sequence": null,
        "usage": {"input_tokens": 10, "output_tokens": 1}});
    let mut all = vec![json!({"type": "message_start", "message": message})];
    for (index, (kind, text)) in blocks.iter().enumerate() {
        let block = match *kind {
            "thinking" => json!({"type": "thinking", "thinking": "", "signature": ""}),
            kind => json!({"type": kind, "text": ""}),
        };
        let delta = json!({"type": format!("{kind}_delta"), *kind: text});
        all.extend([
            json!({"type": "content_block_start", "index": index, "content_block": block}),
            json!({"type": "content_block_delta", "index": index, "delta": delta}),
            json!({"type": "content_block_stop", "index": index}),
        ]);
    }
    let end = json!({"stop_reason": "max_tokens", "stop_sequence": null});
    all.extend([
        json!({"type": "message_delta", "delta": end, "usage": {"output_tokens": 50}}),
        json!({"type": "message_stop"}),
    ]);
    events(&all)
}

#[tokio::test]
async fn claude_gets_no_reply_back_that_ends_with_thinking() {
    let (one, two) = (
        json!({"type": "text", "text": "one"}),
        json!({"type": "text", "text": "two"}),
    );
    let texts = |body: &Value| {
        // Where the cache marks stand is another matter.
        let mut messages = body["messages"].clone();
        for message in messages.as_array_mut().unwrap() {
            for block in message["content"].as_array_mut().unwrap() {
                block.as_object_mut().unwrap().remove("cache_control");
            }
        }
        messages
    };
    let kind = ConnectionKind::Anthropic;
    let only = claude(&[("thinking", "Let me")]);
    let body = sent_after(kind, "claude-opus-5-5", &only).await;
    assert_eq!(
        texts(&body),
        json!([{"role": "user", "content": [one, two]}])
    );
    let after_text = claude(&[
        ("thinking", "First"),
        ("text", "Looking."),
        ("thinking", "Then"),
    ]);
    let body = sent_after(kind, "claude-opus-5-5", &after_text).await;
    let sent = texts(&body);
    let kept = sent[1]["content"].as_array().unwrap();
    let kinds: Vec<_> = kept.iter().map(|block| &block["type"]).collect();
    assert_eq!(kinds, ["thinking", "text"], "{sent}");
    assert_eq!(sent[2], json!({"role": "user", "content": [two]}));
}

#[tokio::test]
async fn openai_gets_no_reasoning_back_that_nothing_follows() {
    let reasoning =
        json!({"id": "rs_1", "type": "reasoning", "summary": [], "encrypted_content": "abc"});
    let response = json!({"id": "r1", "status": "incomplete", "model": "gpt-6-sol", "output": [reasoning],
        "incomplete_details": {"reason": "max_output_tokens"},
        "usage": {"input_tokens": 50, "output_tokens": 20}});
    let cut = events(&[
        json!({"type": "response.output_item.done", "output_index": 0, "item": reasoning}),
        json!({"type": "response.incomplete", "response": response}),
    ]);
    let body = sent_after(ConnectionKind::OpenaiResponses, "gpt-6-sol", &cut).await;
    let sent = body["input"].as_array().unwrap();
    let roles: Vec<_> = sent.iter().map(|item| &item["role"]).collect();
    assert_eq!(roles, ["user", "user"], "{body}");
}

#[tokio::test]
async fn a_chat_server_gets_no_reply_back_without_text_or_calls() {
    let choice = |delta: Value, end: Value| json!({"model": "made-up", "choices": [{"index": 0, "delta": delta, "finish_reason": end}]});
    let thinking = json!({"role": "assistant", "reasoning_content": "Let me"});
    let mut cut = events(&[
        choice(thinking, Value::Null),
        choice(json!({}), json!("length")),
        json!({"model": "made-up", "choices": [], "usage": {"prompt_tokens": 5, "completion_tokens": 2}}),
    ]);
    cut.push_str("data: [DONE]\n\n");
    let body = sent_after(ConnectionKind::OpenaiChat, "made-up", &cut).await;
    let sent = body["messages"].as_array().unwrap();
    let roles: Vec<_> = sent.iter().map(|message| &message["role"]).collect();
    assert_eq!(roles, ["system", "user", "user"], "{body}");
}

#[tokio::test]
async fn gemini_gets_no_reply_back_without_parts() {
    let thought = json!([{"text": "Let me", "thought": true}]);
    for parts in [Value::Null, thought] {
        let mut content = json!({"role": "model"});
        if parts.is_array() {
            content["parts"] = parts;
        }
        let cut = events(&[json!({
            "candidates": [{"content": content, "finishReason": "MAX_TOKENS"}],
            "modelVersion": "gemini-2.5-pro",
            "usageMetadata": {"promptTokenCount": 20, "thoughtsTokenCount": 4},
        })]);
        let body = sent_after(ConnectionKind::Gemini, "gemini-2.5-pro", &cut).await;
        let sent = body["contents"].as_array().unwrap();
        let roles: Vec<_> = sent.iter().map(|message| &message["role"]).collect();
        assert_eq!(roles, ["user", "user"], "{body}");
    }
}
