//! Bounded text and function-call mapping for Chat Completions.

use crate::conn::ConnectionSpec;
use crate::http::{Transport, classify_generic, set_extra_headers, set_header};
use crate::json::ToolInput;
use bytes::Bytes;
use futures_util::stream;
use recode_core::{
    Block, CancellationToken, Completion, EventStream, LlmError, Message, ModelRequest, Origin,
    Part, Role, StopReason, StreamEvent, Tempo, Usage,
};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::collections::HashSet;

const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const FAMILY: &str = "openai-chat";

fn unsupported(what: &str) -> LlmError {
    LlmError::Routing(format!(
        "OpenAI-compatible chat does not support {what} in this build"
    ))
}

fn invalid_reply(what: &str) -> LlmError {
    LlmError::Stream {
        message: format!("OpenAI-compatible chat response {what}"),
    }
}

fn input_messages(request: &ModelRequest) -> Result<Vec<Value>, LlmError> {
    let mut messages = Vec::new();
    let system = request
        .system
        .iter()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !system.is_empty() {
        messages.push(json!({"role":"system", "content":system}));
    }
    for message in &request.messages {
        if message.role == Role::Assistant {
            if let Some(origin) = &message.origin {
                if origin.family != FAMILY {
                    return Err(unsupported(
                        "replaying another provider's assistant messages",
                    ));
                }
                if origin.wire.get("role").and_then(Value::as_str) != Some("assistant") {
                    return Err(unsupported(
                        "a stored assistant message with invalid wire data",
                    ));
                }
                messages.push(origin.wire.clone());
                continue;
            }
            let mut texts = Vec::new();
            let mut calls = Vec::new();
            for block in &message.blocks {
                match block {
                    Block::Text { text } => texts.push(text.as_str()),
                    Block::ToolCall { id, name, input } => {
                        let arguments = input
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| input.to_string());
                        calls.push(json!({"id":id, "type":"function", "function":{"name":name, "arguments":arguments}}));
                    }
                    _ => return Err(unsupported("this assistant message")),
                }
            }
            if texts.is_empty() && calls.is_empty() {
                return Err(unsupported("an empty assistant message"));
            }
            let mut wire = json!({"role":"assistant", "content": if texts.is_empty() { Value::Null } else { json!(texts.join("\n")) }});
            if !calls.is_empty() {
                wire["tool_calls"] = Value::Array(calls);
            }
            messages.push(wire);
            continue;
        }
        for block in &message.blocks {
            match block {
                Block::Text { text } => messages.push(json!({"role":if message.role == Role::System {"system"} else {"user"}, "content":text})),
                Block::ToolResult { call_id, is_error, parts } if message.role == Role::User => {
                    let mut text = Vec::new();
                    for part in parts {
                        match part {
                            Part::Text { text: value } => text.push(value.as_str()),
                            Part::Image { .. } => return Err(unsupported("images in tool results")),
                        }
                    }
                    let content = text.join("\n");
                    let content = if *is_error { format!("Tool error: {content}") } else { content };
                    messages.push(json!({"role":"tool", "tool_call_id":call_id, "content":content}));
                }
                _ => return Err(unsupported("images, documents, or this message block")),
            }
        }
    }
    Ok(messages)
}

fn request_body(request: &ModelRequest) -> Result<Value, LlmError> {
    if request.model.trim().is_empty() || request.max_output_tokens == 0 {
        return Err(unsupported("an empty model or zero output-token limit"));
    }
    if !request.server_tools.is_empty() {
        return Err(unsupported("server-side tools"));
    }
    if request.show_thinking || request.effort.is_some() {
        return Err(unsupported("reasoning controls"));
    }
    if request.tempo != Tempo::Steady {
        return Err(unsupported("a non-default request tempo"));
    }
    let tools: Vec<Value> = request.tools.iter().filter(|tool| !tool.deferred).map(|tool| json!({
        "type":"function", "function":{"name":tool.name, "description":tool.description, "parameters":tool.input_schema}
    })).collect();
    let mut body = json!({"model":request.model, "messages":input_messages(request)?, "max_tokens":request.max_output_tokens, "stream":false});
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    Ok(body)
}

fn response(value: Value, requested_model: &str) -> Result<Completion, LlmError> {
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_reply("has no model"))?;
    let choices = value
        .get("choices")
        .and_then(Value::as_array)
        .filter(|choices| choices.len() == 1)
        .ok_or_else(|| invalid_reply("must have exactly one choice"))?;
    let choice = &choices[0];
    if choice
        .get("index")
        .is_some_and(|index| index.as_u64() != Some(0))
    {
        return Err(invalid_reply("has an invalid choice index"));
    }
    let reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_reply("has no finish reason"))?;
    let wire = choice
        .get("message")
        .filter(|message| message.is_object())
        .ok_or_else(|| invalid_reply("has no assistant message"))?;
    if wire.get("role").and_then(Value::as_str) != Some("assistant") {
        return Err(invalid_reply("has an invalid assistant role"));
    }
    if wire
        .get("function_call")
        .is_some_and(|value| !value.is_null())
    {
        return Err(invalid_reply("uses unsupported legacy function calls"));
    }
    let refusal = match wire.get("refusal") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(invalid_reply("has an invalid refusal")),
    };
    let mut blocks = Vec::new();
    match wire.get("content") {
        Some(Value::String(text)) => blocks.push(Block::text(text)),
        None | Some(Value::Null) => {}
        Some(_) => return Err(invalid_reply("has unsupported message content")),
    }
    let mut ids = HashSet::new();
    if let Some(tool_calls) = wire.get("tool_calls").filter(|value| !value.is_null()) {
        let calls = tool_calls
            .as_array()
            .ok_or_else(|| invalid_reply("has invalid tool calls"))?;
        for call in calls {
            if call.get("type").and_then(Value::as_str) != Some("function") {
                return Err(invalid_reply("has an unsupported tool call"));
            }
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid_reply("has a tool call without an id"))?;
            if !ids.insert(id) {
                return Err(invalid_reply("has duplicate tool call ids"));
            }
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .ok_or_else(|| invalid_reply("has a tool call without a name"))?;
            let arguments = call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid_reply("has a tool call without string arguments"))?;
            blocks.push(Block::ToolCall {
                id: id.into(),
                name: name.into(),
                input: ToolInput::parse(arguments).block_input(),
            });
        }
    }
    if blocks.is_empty() && refusal.is_none() && reason != "content_filter" {
        return Err(invalid_reply("has no text, refusal, or tool calls"));
    }
    let stop = if refusal.is_some() || reason == "content_filter" {
        StopReason::Refusal {
            category: None,
            explanation: refusal.clone(),
        }
    } else {
        match reason {
            "stop" => StopReason::EndTurn,
            "tool_calls" if !ids.is_empty() => StopReason::ToolUse,
            "tool_calls" => {
                return Err(invalid_reply("finished with tool calls but contained none"));
            }
            "length" => StopReason::MaxTokens,
            other => StopReason::Other {
                name: other.to_owned(),
            },
        }
    };
    if let Some(text) = &refusal {
        blocks.push(Block::text(text));
    }
    let total = value
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64);
    let cached = value
        .pointer("/usage/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64);
    let fresh = match (total, cached) {
        (Some(total), Some(cached)) => Some(
            total
                .checked_sub(cached)
                .ok_or_else(|| invalid_reply("reports more cached than prompt tokens"))?,
        ),
        _ => None,
    };
    let usage = Usage {
        input: fresh,
        output: value
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64),
        cache_read: cached,
        cache_write: None,
        reasoning: value
            .pointer("/usage/completion_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64),
    };
    let mut message = Message::assistant(blocks);
    message.origin = Some(Origin {
        family: FAMILY.into(),
        model: model.into(),
        wire: wire.clone(),
    });
    message.meta.usage = Some(usage);
    message.meta.stop = Some(stop.clone());
    Ok(Completion {
        message,
        stop,
        usage,
        served_by: (model != requested_model).then(|| model.to_owned()),
    })
}

pub(crate) async fn stream(
    spec: &ConnectionSpec,
    transport: &Transport,
    request: ModelRequest,
    cancel: CancellationToken,
) -> Result<EventStream, LlmError> {
    spec.ready()?;
    let mut headers = HeaderMap::new();
    if spec.auth_header().is_none()
        && let Some(key) = &spec.key
    {
        set_header(
            &mut headers,
            "authorization",
            &format!("Bearer {}", key.expose()),
            true,
        )?;
    }
    set_extra_headers(&mut headers, &spec.headers, &[])?;
    let body = serde_json::to_vec(&request_body(&request)?)
        .map_err(|_| LlmError::Routing("could not encode OpenAI-compatible chat request".into()))?;
    let base = spec.base_url.trim_end_matches('/');
    let url = if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    };
    let body = transport
        .post_json(
            &url,
            &headers,
            Bytes::from(body),
            &classify_generic,
            &cancel,
        )
        .await?
        .collect(MAX_RESPONSE, &cancel)
        .await?;
    let value: Value =
        serde_json::from_slice(&body).map_err(|_| invalid_reply("was not valid JSON"))?;
    let completion = response(value, &request.model)?;
    let mut events = vec![Ok(StreamEvent::Start {
        model: request.model,
    })];
    for (index, block) in completion.message.blocks.iter().enumerate() {
        let index = u32::try_from(index).map_err(|_| invalid_reply("has too many blocks"))?;
        match block {
            Block::Text { text } => {
                events.push(Ok(StreamEvent::Text {
                    index,
                    delta: text.clone(),
                }));
                events.push(Ok(StreamEvent::BlockEnd { index }));
            }
            Block::ToolCall { id, name, input } => {
                let delta = input
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| input.to_string());
                events.push(Ok(StreamEvent::ToolCallStart {
                    index,
                    id: id.clone(),
                    name: name.clone(),
                }));
                events.push(Ok(StreamEvent::ToolCallInput { index, delta }));
                events.push(Ok(StreamEvent::BlockEnd { index }));
            }
            _ => {}
        }
    }
    events.push(Ok(StreamEvent::Usage {
        usage: completion.usage,
    }));
    events.push(Ok(StreamEvent::Done {
        completion: Box::new(completion),
    }));
    Ok(Box::pin(stream::iter(events)))
}
