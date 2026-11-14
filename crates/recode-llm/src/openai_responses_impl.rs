//! Text and function-call mapping for the stateless OpenAI Responses API.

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

const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const FAMILY: &str = "openai-responses";

fn unsupported(what: &str) -> LlmError {
    LlmError::Routing(format!(
        "OpenAI Responses does not yet support {what} in this build"
    ))
}

fn text_parts(parts: &[Part]) -> Result<String, LlmError> {
    let mut text = Vec::new();
    for part in parts {
        match part {
            Part::Text { text: value } => text.push(value.as_str()),
            Part::Image { .. } => return Err(unsupported("images in tool results")),
        }
    }
    Ok(text.join("\n"))
}

fn input_messages(messages: &[Message]) -> Result<Vec<Value>, LlmError> {
    let mut input = Vec::new();
    for message in messages {
        if message.role == Role::Assistant {
            if let Some(origin) = &message.origin {
                if origin.family != FAMILY {
                    return Err(unsupported(
                        "replaying another provider's assistant messages",
                    ));
                }
                let wire = origin.wire.as_array().ok_or_else(|| {
                    LlmError::Routing("stored OpenAI response has invalid wire data".into())
                })?;
                input.extend(wire.iter().cloned());
                continue;
            }
            for block in &message.blocks {
                match block {
                    Block::Text { text } => input.push(json!({"role":"assistant","content":[{"type":"output_text","text":text}]})),
                    Block::ToolCall { id, name, input: arguments } => input.push(json!({"type":"function_call","call_id":id,"name":name,"arguments":arguments.to_string()})),
                    _ => return Err(unsupported("this assistant message")),
                }
            }
            continue;
        }
        for block in &message.blocks {
            match block {
                Block::Text { text } => input.push(json!({"role":if message.role == Role::System {"developer"} else {"user"},"content":text})),
                Block::ToolResult { call_id, is_error, parts } if message.role == Role::User => {
                    let text = text_parts(parts)?;
                    let output = if *is_error { format!("Tool error: {text}") } else { text };
                    input.push(json!({"type":"function_call_output","call_id":call_id,"output":output}));
                }
                _ => return Err(unsupported("images, documents, or this message block")),
            }
        }
    }
    Ok(input)
}

fn request_body(request: &ModelRequest) -> Result<Value, LlmError> {
    if !request.server_tools.is_empty() {
        return Err(unsupported("server-side tools"));
    }
    if request.show_thinking {
        return Err(unsupported("readable reasoning summaries"));
    }
    if request.tempo != Tempo::Steady {
        return Err(unsupported("a non-default request tempo"));
    }
    let tools: Vec<Value> = request
        .tools
        .iter()
        .filter(|tool| !tool.deferred)
        .map(|tool| {
            json!({
                "type":"function", "name":tool.name, "description":tool.description,
                "parameters":tool.input_schema, "strict":false
            })
        })
        .collect();
    let instructions = request
        .system
        .iter()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut body = json!({
        "model":request.model, "instructions":instructions, "input":input_messages(&request.messages)?,
        "tools":tools, "max_output_tokens":request.max_output_tokens,
        "stream":false, "store":false, "include":["reasoning.encrypted_content"]
    });
    if let Some(effort) = request.effort {
        let accepted = crate::caps::caps(&request.model).efforts;
        let effort = crate::caps::clamp_effort(effort, &accepted)
            .ok_or_else(|| unsupported("the requested reasoning effort for this model"))?;
        body["reasoning"] = json!({"effort":effort.as_str()});
    }
    Ok(body)
}

fn response(value: Value, requested_model: &str) -> Result<Completion, LlmError> {
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| LlmError::Stream {
            message: "OpenAI response has no status".into(),
        })?;
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| LlmError::Stream {
            message: "OpenAI response has no model".into(),
        })?;
    let output = value
        .get("output")
        .and_then(Value::as_array)
        .ok_or_else(|| LlmError::Stream {
            message: "OpenAI response has no output array".into(),
        })?;
    let mut blocks = Vec::new();
    let mut refusal = None;
    for item in output {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                let content = item
                    .get("content")
                    .and_then(Value::as_array)
                    .ok_or_else(|| LlmError::Stream {
                        message: "OpenAI message has no content array".into(),
                    })?;
                for part in content {
                    match part.get("type").and_then(Value::as_str) {
                        Some("output_text") => {
                            let text =
                                part.get("text").and_then(Value::as_str).ok_or_else(|| {
                                    LlmError::Stream {
                                        message: "OpenAI text block has no text".into(),
                                    }
                                })?;
                            blocks.push(Block::text(text));
                        }
                        Some("refusal") => {
                            let text = part
                                .get("refusal")
                                .and_then(Value::as_str)
                                .unwrap_or("The model refused the request.");
                            refusal = Some(text.to_string());
                            blocks.push(Block::text(text));
                        }
                        _ => blocks.push(Block::Opaque {
                            family: FAMILY.into(),
                            raw: part.clone(),
                        }),
                    }
                }
            }
            Some("function_call") => {
                let id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| LlmError::Stream {
                        message: "OpenAI function call has no call_id".into(),
                    })?;
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| LlmError::Stream {
                        message: "OpenAI function call has no name".into(),
                    })?;
                let args = item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .ok_or_else(|| LlmError::Stream {
                        message: "OpenAI function call has no arguments".into(),
                    })?;
                blocks.push(Block::ToolCall {
                    id: id.into(),
                    name: name.into(),
                    input: ToolInput::parse(args).block_input(),
                });
            }
            _ => blocks.push(Block::Opaque {
                family: FAMILY.into(),
                raw: item.clone(),
            }),
        }
    }
    let stop = match status {
        "completed" if refusal.is_some() => StopReason::Refusal {
            category: None,
            explanation: refusal,
        },
        "completed"
            if blocks
                .iter()
                .any(|block| matches!(block, Block::ToolCall { .. })) =>
        {
            StopReason::ToolUse
        }
        "completed" => StopReason::EndTurn,
        "incomplete"
            if value
                .pointer("/incomplete_details/reason")
                .and_then(Value::as_str)
                == Some("max_output_tokens") =>
        {
            StopReason::MaxTokens
        }
        "incomplete" => StopReason::Other {
            name: "incomplete".into(),
        },
        "failed" | "cancelled" => {
            return Err(LlmError::Stream {
                message: format!("OpenAI response ended with status {status}"),
            });
        }
        _ => {
            return Err(LlmError::Stream {
                message: "OpenAI response has an unsupported status".into(),
            });
        }
    };
    let input = value.pointer("/usage/input_tokens").and_then(Value::as_u64);
    let cached = value
        .pointer("/usage/input_tokens_details/cached_tokens")
        .and_then(Value::as_u64);
    let fresh = match (input, cached) {
        (Some(total), Some(cached)) => {
            Some(total.checked_sub(cached).ok_or_else(|| LlmError::Stream {
                message: "OpenAI usage contains more cached than input tokens".into(),
            })?)
        }
        _ => None,
    };
    let usage = Usage {
        input: fresh,
        output: value
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64),
        cache_read: cached,
        cache_write: None,
        reasoning: value
            .pointer("/usage/output_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64),
    };
    let mut message = Message::assistant(blocks);
    message.origin = Some(Origin {
        family: FAMILY.into(),
        model: model.into(),
        wire: Value::Array(output.clone()),
    });
    message.meta.usage = Some(usage);
    message.meta.stop = Some(stop.clone());
    Ok(Completion {
        message,
        stop,
        usage,
        served_by: (model != requested_model).then(|| model.to_string()),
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
    if spec.auth_header().is_none() {
        let key = spec.require_key()?;
        set_header(
            &mut headers,
            "authorization",
            &format!("Bearer {}", key.expose()),
            true,
        )?;
    }
    set_extra_headers(&mut headers, &spec.headers, &[])?;
    let body = serde_json::to_vec(&request_body(&request)?)
        .map_err(|_| LlmError::Routing("could not encode OpenAI request".into()))?;
    let base = spec.base_url.trim_end_matches('/');
    let url = if base.ends_with("/v1") {
        format!("{base}/responses")
    } else {
        format!("{base}/v1/responses")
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
    let value: Value = serde_json::from_slice(&body).map_err(|_| LlmError::Stream {
        message: "OpenAI response was not valid JSON".into(),
    })?;
    let completion = response(value, &request.model)?;
    let mut events = vec![Ok(StreamEvent::Start {
        model: request.model,
    })];
    for (index, block) in completion.message.blocks.iter().enumerate() {
        let index = u32::try_from(index).map_err(|_| LlmError::Stream {
            message: "too many response blocks".into(),
        })?;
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
