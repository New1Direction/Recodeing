//! Streaming, multimodal, and cross-provider mapping for the stateless OpenAI Responses API.

use crate::conn::ConnectionSpec;
use crate::http::{
    Flow, FrameDecoder, Transport, classify_generic, decode_sse, set_extra_headers, set_header,
};
use crate::json::ToolInput;
use crate::sse::{SseFrame, SsePayload};
use bytes::Bytes;
use futures_util::stream;
use recode_core::{
    Block, CancellationToken, Completion, EventStream, ImageSource, LlmError, Message,
    ModelRequest, Origin, Part, Role, ServerTool, StopReason, StreamEvent, Tempo, Usage,
};
use reqwest::header::CONTENT_TYPE;
use reqwest::header::HeaderMap;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const FAMILY: &str = "openai-responses";

fn unsupported(what: &str) -> LlmError {
    LlmError::Routing(format!(
        "OpenAI Responses does not yet support {what} in this build"
    ))
}

fn image_url(source: &ImageSource) -> &str {
    match source {
        ImageSource::Base64 { .. } => "",
        ImageSource::Url { url } => url.as_str(),
    }
}

fn image_part(source: &ImageSource) -> Value {
    match source {
        ImageSource::Base64 { media_type, data } => json!({
            "type": "input_image",
            "image_url": format!("data:{media_type};base64,{data}"),
        }),
        ImageSource::Url { .. } => json!({
            "type": "input_image",
            "image_url": image_url(source),
        }),
    }
}

fn tool_result_output(parts: &[Part], is_error: bool) -> Value {
    let has_image = parts.iter().any(|part| matches!(part, Part::Image { .. }));
    if !has_image {
        let text = parts
            .iter()
            .filter_map(|part| match part {
                Part::Text { text } => Some(text.as_str()),
                Part::Image { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let output = if is_error {
            format!("Tool error: {text}")
        } else {
            text
        };
        return Value::String(output);
    }

    let mut out = Vec::new();
    let mut prefixed = false;
    for part in parts {
        match part {
            Part::Text { text } => {
                let text = if is_error && !prefixed {
                    prefixed = true;
                    format!("Tool error: {text}")
                } else {
                    text.clone()
                };
                out.push(json!({"type": "input_text", "text": text}));
            }
            Part::Image { source } => {
                if is_error && !prefixed {
                    prefixed = true;
                    out.push(json!({"type": "input_text", "text": "Tool error:"}));
                }
                out.push(image_part(source));
            }
        }
    }
    Value::Array(out)
}

fn input_messages(messages: &[Message]) -> Result<Vec<Value>, LlmError> {
    let mut input = Vec::new();
    for message in messages {
        if message.role == Role::Assistant {
            if let Some(origin) = &message.origin
                && origin.family == FAMILY
            {
                let wire = origin.wire.as_array().ok_or_else(|| {
                    LlmError::Routing("stored OpenAI response has invalid wire data".into())
                })?;
                input.extend(wire.iter().cloned());
                continue;
            }
            for block in &message.blocks {
                match block {
                    Block::Text { text } if !text.is_empty() => {
                        input.push(json!({"role": "assistant", "content": [{"type": "output_text", "text": text}]}));
                    }
                    Block::ToolCall {
                        id,
                        name,
                        input: arguments,
                    } => {
                        let args = arguments
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| arguments.to_string());
                        input.push(json!({
                            "type": "function_call",
                            "call_id": id,
                            "name": name,
                            "arguments": args,
                        }));
                    }
                    // Foreign thinking / opaque blocks and empty text blocks are omitted cleanly
                    // during cross-provider replay.
                    Block::Text { .. } | Block::Thinking { .. } | Block::Opaque { .. } => {}
                    _ => return Err(unsupported("this assistant message block")),
                }
            }
            continue;
        }
        if message.role == Role::System {
            for block in &message.blocks {
                if let Block::Text { text } = block {
                    input.push(json!({"role": "developer", "content": text}));
                }
            }
            continue;
        }
        let mut user_content: Vec<Value> = Vec::new();
        let flush_user = |input: &mut Vec<Value>, content: &mut Vec<Value>| {
            if content.is_empty() {
                return;
            }
            if content.len() == 1
                && content[0].get("type").and_then(Value::as_str) == Some("input_text")
            {
                let text = content[0]["text"].clone();
                content.clear();
                input.push(json!({"role": "user", "content": text}));
            } else {
                let parts = std::mem::take(content);
                input.push(json!({"role": "user", "content": parts}));
            }
        };
        for block in &message.blocks {
            match block {
                Block::Text { text } => {
                    user_content.push(json!({"type": "input_text", "text": text}));
                }
                Block::Image { source } => {
                    user_content.push(image_part(source));
                }
                Block::Document {
                    media_type,
                    data,
                    name,
                } => {
                    let filename = name
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("document.pdf");
                    user_content.push(json!({
                        "type": "input_file",
                        "filename": filename,
                        "file_data": format!("data:{media_type};base64,{data}"),
                    }));
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } => {
                    flush_user(&mut input, &mut user_content);
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": tool_result_output(parts, *is_error),
                    }));
                }
                _ => return Err(unsupported("this user message block")),
            }
        }
        flush_user(&mut input, &mut user_content);
    }
    Ok(input)
}

fn request_body(request: &ModelRequest) -> Result<Value, LlmError> {
    let mut tools: Vec<Value> = request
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
    for tool in &request.server_tools {
        match tool {
            ServerTool::WebSearch { .. } => {
                tools.push(json!({"type": "web_search"}));
            }
            ServerTool::WebFetch { .. } => {
                tools.push(json!({"type": "web_search"}));
            }
        }
    }
    let instructions = request
        .system
        .iter()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let model_caps = crate::caps::caps(&request.model);
    let max_output_tokens = match model_caps.max_output_tokens {
        Some(ceiling) => request.max_output_tokens.min(ceiling),
        None => request.max_output_tokens,
    };
    let mut body = json!({
        "model": request.model,
        "instructions": instructions,
        "input": input_messages(&request.messages)?,
        "tools": tools,
        "max_output_tokens": max_output_tokens.max(1),
        "stream": true,
        "store": false,
        "include": ["reasoning.encrypted_content"]
    });
    let mut reasoning = Map::new();
    if let Some(effort) = request.effort {
        let chosen = if model_caps.efforts.is_empty() {
            effort
        } else {
            crate::caps::clamp_effort(effort, &model_caps.efforts).unwrap_or(effort)
        };
        reasoning.insert("effort".into(), json!(chosen.as_str()));
    }
    if request.show_thinking {
        reasoning.insert("summary".into(), json!("auto"));
    }
    if !reasoning.is_empty() {
        body["reasoning"] = Value::Object(reasoning);
    }
    if request.tempo == Tempo::Brisk && model_caps.brisk {
        body["service_tier"] = json!("priority");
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
            Some("reasoning") => {
                let summary_text = item
                    .get("summary")
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|p| p.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default();
                if !summary_text.is_empty() {
                    blocks.push(Block::Thinking { text: summary_text });
                } else {
                    blocks.push(Block::Opaque {
                        family: FAMILY.into(),
                        raw: item.clone(),
                    });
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
        (Some(total), None) => Some(total),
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

struct ActiveItem {
    block_index: Option<u32>,
    closed: bool,
    raw: Option<Value>,
}

struct OpenAiResponsesDecoder {
    requested_model: String,
    started: bool,
    next_block: u32,
    items: BTreeMap<u64, ActiveItem>,
}

impl OpenAiResponsesDecoder {
    fn new(requested_model: String) -> Self {
        Self {
            requested_model,
            started: false,
            next_block: 0,
            items: BTreeMap::new(),
        }
    }

    fn ensure_started(&mut self, model: Option<&str>, out: &mut Vec<StreamEvent>) {
        if !self.started {
            self.started = true;
            out.push(StreamEvent::Start {
                model: model.unwrap_or(&self.requested_model).to_string(),
            });
        }
    }

    fn alloc_block(&mut self, output_index: u64) -> Result<u32, LlmError> {
        let entry = self.items.entry(output_index).or_insert(ActiveItem {
            block_index: None,
            closed: false,
            raw: None,
        });
        if let Some(idx) = entry.block_index {
            return Ok(idx);
        }
        let idx = self.next_block;
        self.next_block = self
            .next_block
            .checked_add(1)
            .ok_or_else(|| LlmError::Stream {
                message: "too many response blocks".into(),
            })?;
        entry.block_index = Some(idx);
        Ok(idx)
    }

    fn close_item(&mut self, output_index: u64, out: &mut Vec<StreamEvent>) {
        if let Some(entry) = self.items.get_mut(&output_index)
            && let Some(idx) = entry.block_index
            && !entry.closed
        {
            entry.closed = true;
            out.push(StreamEvent::BlockEnd { index: idx });
        }
    }
}

impl FrameDecoder for OpenAiResponsesDecoder {
    fn frame(&mut self, frame: SseFrame, out: &mut Vec<StreamEvent>) -> Result<Flow, LlmError> {
        let value = match frame.payload {
            SsePayload::Json(value) => value,
            SsePayload::Done => return Ok(Flow::Continue),
            SsePayload::Invalid => {
                return Err(LlmError::Stream {
                    message: "OpenAI SSE frame was not valid JSON".into(),
                });
            }
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .or(frame.event.as_deref())
            .unwrap_or("");
        match kind {
            "response.created" | "response.in_progress" => {
                let model = value.pointer("/response/model").and_then(Value::as_str);
                self.ensure_started(model, out);
            }
            "response.output_item.added" => {
                self.ensure_started(None, out);
                let output_index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if let Some(item) = value.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    let call_id = item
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
                    let idx = self.alloc_block(output_index)?;
                    out.push(StreamEvent::ToolCallStart {
                        index: idx,
                        id: call_id.to_string(),
                        name: name.to_string(),
                    });
                }
            }
            "response.reasoning_summary_text.delta" => {
                self.ensure_started(None, out);
                let output_index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let idx = self.alloc_block(output_index)?;
                    out.push(StreamEvent::Thinking {
                        index: idx,
                        delta: delta.to_string(),
                    });
                }
            }
            "response.output_text.delta" => {
                self.ensure_started(None, out);
                let output_index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let idx = self.alloc_block(output_index)?;
                    out.push(StreamEvent::Text {
                        index: idx,
                        delta: delta.to_string(),
                    });
                }
            }
            "response.function_call_arguments.delta" => {
                self.ensure_started(None, out);
                let output_index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let idx = self.alloc_block(output_index)?;
                    out.push(StreamEvent::ToolCallInput {
                        index: idx,
                        delta: delta.to_string(),
                    });
                }
            }
            "response.output_item.done" => {
                let output_index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                self.close_item(output_index, out);
                if let Some(item) = value.get("item") {
                    let entry = self.items.entry(output_index).or_insert(ActiveItem {
                        block_index: None,
                        closed: true,
                        raw: None,
                    });
                    entry.raw = Some(item.clone());
                }
            }
            "response.completed" | "response.incomplete" => {
                let keys: Vec<u64> = self.items.keys().copied().collect();
                for output_index in keys {
                    self.close_item(output_index, out);
                }
                let mut resp_obj = value.get("response").cloned().unwrap_or_else(|| json!({}));
                if resp_obj.get("status").is_none() {
                    let status = if kind == "response.incomplete" {
                        "incomplete"
                    } else {
                        "completed"
                    };
                    resp_obj["status"] = json!(status);
                }
                if resp_obj.get("model").is_none() {
                    resp_obj["model"] = json!(self.requested_model);
                }
                if resp_obj
                    .get("output")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
                    && !self.items.is_empty()
                {
                    let assembled: Vec<Value> = self
                        .items
                        .values()
                        .filter_map(|item| item.raw.clone())
                        .collect();
                    if !assembled.is_empty() {
                        resp_obj["output"] = Value::Array(assembled);
                    }
                }
                let completion = response(resp_obj, &self.requested_model)?;
                out.push(StreamEvent::Usage {
                    usage: completion.usage,
                });
                out.push(StreamEvent::Done {
                    completion: Box::new(completion),
                });
                return Ok(Flow::Finished);
            }
            "response.failed" | "response.cancelled" => {
                let message = value
                    .pointer("/response/error/message")
                    .or_else(|| value.pointer("/error/message"))
                    .and_then(Value::as_str)
                    .unwrap_or("OpenAI stream failed");
                return Err(LlmError::Stream {
                    message: message.to_string(),
                });
            }
            "error" => {
                let message = value
                    .pointer("/error/message")
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("OpenAI stream returned an error");
                return Err(LlmError::Stream {
                    message: message.to_string(),
                });
            }
            _ => {}
        }
        Ok(Flow::Continue)
    }
}

fn buffered_events(
    completion: Completion,
    requested_model: String,
) -> Result<EventStream, LlmError> {
    let mut events = vec![Ok(StreamEvent::Start {
        model: requested_model,
    })];
    for (index, block) in completion.message.blocks.iter().enumerate() {
        let index = u32::try_from(index).map_err(|_| LlmError::Stream {
            message: "too many response blocks".into(),
        })?;
        match block {
            Block::Thinking { text } => {
                events.push(Ok(StreamEvent::Thinking {
                    index,
                    delta: text.clone(),
                }));
                events.push(Ok(StreamEvent::BlockEnd { index }));
            }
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
    let response_body = transport
        .post_json(
            &url,
            &headers,
            Bytes::from(body),
            &classify_generic,
            &cancel,
        )
        .await?;
    let is_sse = response_body
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
    if is_sse {
        let decoder = OpenAiResponsesDecoder::new(request.model);
        return Ok(decode_sse(response_body, decoder, cancel));
    }
    let body = response_body.collect(MAX_RESPONSE, &cancel).await?;
    let value: Value = serde_json::from_slice(&body).map_err(|_| LlmError::Stream {
        message: "OpenAI response was not valid JSON".into(),
    })?;
    let completion = response(value, &request.model)?;
    buffered_events(completion, request.model)
}
