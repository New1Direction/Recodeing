//! Live SSE streaming and buffered JSON fallback for OpenAI-compatible Chat Completions.

use crate::conn::ConnectionSpec;
use crate::http::{
    Flow, FrameDecoder, Transport, classify_generic, decode_sse, set_extra_headers, set_header,
};
use crate::json::{ToolInput, ToolInputBuffer};
use crate::sse::{SseFrame, SsePayload};
use crate::{SUGGESTED_LOCAL_CONTEXT_TOKENS, estimate_text_tokens};
use bytes::Bytes;
use futures_util::stream;
use recode_core::{
    Block, CancellationToken, Completion, Effort, EventStream, ImageSource, LlmError, Message,
    ModelRequest, Origin, Part, Role, StopReason, StreamEvent, Tempo, Usage,
};
use reqwest::header::{CONTENT_TYPE, HeaderMap};
use serde_json::{Value, json};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashSet};

const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const FAMILY: &str = "openai-chat";
/// Below this estimate a request is too short for a rough token count to show a cut.
const CUT_CHECK_MIN_TOKENS: u64 = 1_000;

/// Whether `base_url` names a server on this machine: `localhost` or a loopback address.
fn is_on_this_machine(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

/// Fails when the server says it read under two thirds of a request's text. Some local servers
/// that imitate OpenAI Chat, such as Ollama with its default window of 4,096 tokens, drop the
/// start of a request that does not fit and answer what is left, with no error: the model never
/// sees the instructions or the task. `sent` is the text estimate, which can be off by half, or
/// `None` for a server that is not judged: one that is not on this machine, whose counts may
/// follow other rules and which reports an overflow as an error.
fn check_whole_request_read(sent: Option<u64>, usage: &Usage) -> Result<(), LlmError> {
    let Some(sent) = sent else {
        return Ok(());
    };
    let Some(read) = usage
        .input
        .map(|fresh| fresh.saturating_add(usage.cache_read.unwrap_or(0)))
    else {
        return Ok(());
    };
    // A zero is a server that does not count, not a server that read nothing.
    if read == 0 || sent < CUT_CHECK_MIN_TOKENS || read.saturating_mul(3) >= sent.saturating_mul(2)
    {
        return Ok(());
    }
    Err(LlmError::ContextOverflow {
        message: format!(
            "the server read only {read} tokens of a request of about {sent}, so the model did not \
             see part of the conversation, usually the start: the instructions and the task. \
             Give the server a context window of at least {SUGGESTED_LOCAL_CONTEXT_TOKENS} tokens: \
             for Ollama, start it with OLLAMA_CONTEXT_LENGTH={SUGGESTED_LOCAL_CONTEXT_TOKENS} or set the \
             context length in the Ollama app's settings; for LM Studio, raise the model's \
             context length"
        ),
    })
}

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

fn image_url(source: &ImageSource) -> String {
    match source {
        ImageSource::Base64 { media_type, data } => format!("data:{media_type};base64,{data}"),
        ImageSource::Url { url } => url.clone(),
    }
}

fn flush_user_parts(messages: &mut Vec<Value>, parts: &mut Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if parts.len() == 1
        && parts[0].get("type").and_then(Value::as_str) == Some("text")
        && let Some(text) = parts[0].get("text").and_then(Value::as_str)
    {
        messages.push(json!({ "role": "user", "content": text }));
        parts.clear();
        return;
    }
    messages.push(json!({
        "role": "user",
        "content": std::mem::take(parts),
    }));
}

fn is_openrouter_anthropic(base_url: &str, model: &str) -> bool {
    base_url.to_ascii_lowercase().contains("openrouter.ai")
        && model.to_ascii_lowercase().starts_with("anthropic/")
}

fn system_content(request: &ModelRequest, openrouter_anthropic: bool) -> Option<Value> {
    if openrouter_anthropic && request.system.iter().any(|p| p.cache && !p.text.is_empty()) {
        let mut coalesced: Vec<(String, bool)> = Vec::new();
        for part in request.system.iter().filter(|p| !p.text.is_empty()) {
            if part.cache
                && let Some((prev_text, true)) = coalesced.last_mut()
            {
                prev_text.push_str("\n\n");
                prev_text.push_str(&part.text);
            } else {
                coalesced.push((part.text.clone(), part.cache));
            }
        }
        if coalesced.is_empty() {
            return None;
        }
        let marked = coalesced.iter().filter(|(_, c)| *c).count();
        let mut to_skip = marked.saturating_sub(3);
        let blocks: Vec<Value> = coalesced
            .into_iter()
            .map(|(text, cache)| {
                let mut block = json!({ "type": "text", "text": text });
                if cache {
                    if to_skip > 0 {
                        to_skip -= 1;
                    } else {
                        block["cache_control"] = json!({ "type": "ephemeral" });
                    }
                }
                block
            })
            .collect();
        return Some(Value::Array(blocks));
    }

    let system = request
        .system
        .iter()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!system.is_empty()).then_some(Value::String(system))
}

fn attach_ephemeral_cache_control(message: &mut Value) {
    let Some(obj) = message.as_object_mut() else {
        return;
    };
    let Some(content) = obj.get_mut("content") else {
        return;
    };
    match content {
        Value::String(text) if !text.is_empty() => {
            let owned = std::mem::take(text);
            *content = json!([{
                "type": "text",
                "text": owned,
                "cache_control": { "type": "ephemeral" },
            }]);
        }
        Value::Array(parts) => {
            if let Some(last) = parts.last_mut().and_then(Value::as_object_mut) {
                last.insert("cache_control".into(), json!({ "type": "ephemeral" }));
            }
        }
        _ => {}
    }
}

fn input_messages(
    request: &ModelRequest,
    openrouter_anthropic: bool,
) -> Result<Vec<Value>, LlmError> {
    let mut messages = Vec::new();
    if let Some(content) = system_content(request, openrouter_anthropic) {
        messages.push(json!({"role":"system", "content": content}));
    }
    // Retain `reasoning_content` inside the current turn's tool-call loop (required by DeepSeek),
    // but strip historical reasoning from assistant messages strictly prior to the latest user turn.
    let last_user_turn_idx = request.messages.iter().rposition(|m| {
        m.role == Role::User
            && m.blocks
                .iter()
                .any(|b| matches!(b, Block::Text { .. } | Block::Image { .. }))
    });
    for (msg_idx, message) in request.messages.iter().enumerate() {
        let strip_prior_reasoning = last_user_turn_idx.is_some_and(|latest| msg_idx < latest);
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
                let mut wire = origin.wire.clone();
                if strip_prior_reasoning && let Some(obj) = wire.as_object_mut() {
                    obj.remove("reasoning_content");
                }
                messages.push(wire);
                continue;
            }
            let mut texts = Vec::new();
            let mut reasonings = Vec::new();
            let mut calls = Vec::new();
            for block in &message.blocks {
                match block {
                    Block::Text { text } => texts.push(text.as_str()),
                    Block::Thinking { text } if !text.is_empty() && !strip_prior_reasoning => {
                        reasonings.push(text.as_str());
                    }
                    Block::Thinking { .. } => {}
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
            if texts.is_empty() && calls.is_empty() && reasonings.is_empty() {
                return Err(unsupported("an empty assistant message"));
            }
            let mut wire = json!({"role":"assistant", "content": if texts.is_empty() { Value::Null } else { json!(texts.join("\n")) }});
            if !reasonings.is_empty() {
                wire["reasoning_content"] = json!(reasonings.join("\n"));
            }
            if !calls.is_empty() {
                wire["tool_calls"] = Value::Array(calls);
            }
            messages.push(wire);
            continue;
        }
        let mut user_parts = Vec::new();
        for block in &message.blocks {
            match block {
                Block::Text { text } => {
                    if message.role == Role::System {
                        messages.push(json!({"role":"system", "content":text}));
                    } else {
                        user_parts.push(json!({"type":"text", "text":text}));
                    }
                }
                Block::Image { source } if message.role == Role::User => {
                    user_parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": image_url(source) },
                    }));
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } if message.role == Role::User => {
                    flush_user_parts(&mut messages, &mut user_parts);
                    let mut text = Vec::new();
                    let mut extra_images = Vec::new();
                    for part in parts {
                        match part {
                            Part::Text { text: value } => text.push(value.as_str()),
                            Part::Image { source } => extra_images.push(json!({
                                "type": "image_url",
                                "image_url": { "url": image_url(source) },
                            })),
                        }
                    }
                    let content = text.join("\n");
                    let content = if *is_error {
                        format!("Tool error: {content}")
                    } else {
                        content
                    };
                    messages
                        .push(json!({"role":"tool", "tool_call_id":call_id, "content":content}));
                    if !extra_images.is_empty() {
                        messages.push(json!({
                            "role": "user",
                            "content": extra_images,
                        }));
                    }
                }
                _ => return Err(unsupported("documents or this message block")),
            }
        }
        flush_user_parts(&mut messages, &mut user_parts);
    }
    if openrouter_anthropic
        && let Some(tail) = messages
            .iter_mut()
            .rev()
            .find(|m| matches!(m.get("role").and_then(Value::as_str), Some("user" | "tool")))
    {
        attach_ephemeral_cache_control(tail);
    }
    Ok(messages)
}

fn map_reasoning_effort(effort: Effort) -> &'static str {
    match effort {
        Effort::None => "none",
        Effort::Minimal => "minimal",
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High | Effort::Xhigh | Effort::Max => "high",
    }
}

fn request_body(request: &ModelRequest, openrouter_anthropic: bool) -> Result<Value, LlmError> {
    if request.model.trim().is_empty() || request.max_output_tokens == 0 {
        return Err(unsupported("an empty model or zero output-token limit"));
    }
    if !request.server_tools.is_empty() {
        return Err(unsupported("server-side tools"));
    }
    if request.tempo != Tempo::Steady {
        return Err(unsupported("a non-default request tempo"));
    }
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .filter(|tool| !tool.deferred)
        .map(|tool| {
            json!({
                "type":"function",
                "function":{
                    "name":tool.name,
                    "description":tool.description,
                    "parameters":tool.input_schema,
                }
            })
        })
        .collect();
    if openrouter_anthropic && let Some(last_tool) = tools.last_mut().and_then(Value::as_object_mut)
    {
        last_tool.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    }
    let mut body = json!({
        "model": request.model,
        "messages": input_messages(request, openrouter_anthropic)?,
        "max_tokens": request.max_output_tokens,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(effort) = request.effort {
        body["reasoning_effort"] = json!(map_reasoning_effort(effort));
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    Ok(body)
}

fn parse_usage(value: &Value) -> Result<Option<Usage>, LlmError> {
    let Some(usage_obj) = value.get("usage").filter(|u| !u.is_null()) else {
        return Ok(None);
    };
    let total = usage_obj.get("prompt_tokens").and_then(Value::as_u64);
    let cached = usage_obj
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            usage_obj
                .get("prompt_cache_hit_tokens")
                .and_then(Value::as_u64)
        });
    let fresh = match (total, cached) {
        (Some(total), Some(cached)) => Some(
            total
                .checked_sub(cached)
                .ok_or_else(|| invalid_reply("reports more cached than prompt tokens"))?,
        ),
        (Some(total), None) => Some(total),
        (None, _) => None,
    };
    Ok(Some(Usage {
        input: fresh,
        output: usage_obj.get("completion_tokens").and_then(Value::as_u64),
        cache_read: cached,
        cache_write: None,
        reasoning: usage_obj
            .pointer("/completion_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64),
        // Chat Completions requests carry no provider tools.
        web_searches: None,
    }))
}

fn classify_stop(
    reason: &str,
    has_tool_calls: bool,
    refusal: Option<&str>,
) -> Result<StopReason, LlmError> {
    if refusal.is_some() || reason == "content_filter" {
        return Ok(StopReason::Refusal {
            category: None,
            explanation: refusal.map(str::to_owned),
        });
    }
    match reason {
        "stop" => Ok(StopReason::EndTurn),
        "tool_calls" if has_tool_calls => Ok(StopReason::ToolUse),
        "tool_calls" => Err(invalid_reply("finished with tool calls but contained none")),
        "length" => Ok(StopReason::MaxTokens),
        other => Ok(StopReason::Other {
            name: other.to_owned(),
        }),
    }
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
    match wire
        .get("reasoning_content")
        .or_else(|| wire.get("reasoning"))
    {
        Some(Value::String(text)) if !text.is_empty() => {
            blocks.push(Block::Thinking { text: text.clone() })
        }
        _ => {}
    }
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
    let stop = classify_stop(reason, !ids.is_empty(), refusal.as_deref())?;
    if let Some(text) = &refusal {
        blocks.push(Block::text(text));
    }
    let usage = parse_usage(&value)?.unwrap_or_default();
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

enum ActiveBlock {
    Thinking { index: u32, text: String },
    Text { index: u32, text: String },
}

/// The block index after `next`, which it advances.
fn next_index(next: &mut u32) -> Result<u32, LlmError> {
    let index = *next;
    *next = next
        .checked_add(1)
        .ok_or_else(|| invalid_reply("exceeded maximum block index"))?;
    Ok(index)
}

struct PartialToolCall {
    block_index: u32,
    id: String,
    name: String,
    args: ToolInputBuffer,
    started: bool,
}

impl PartialToolCall {
    fn new(block_index: u32) -> Self {
        Self {
            block_index,
            id: String::new(),
            name: String::new(),
            args: ToolInputBuffer::new(),
            started: false,
        }
    }
}

struct OpenAiChatDecoder {
    requested_model: String,
    model: Option<String>,
    started: bool,
    finished: bool,
    next_block_index: u32,
    active_block: Option<ActiveBlock>,
    blocks: Vec<Block>,
    reasoning_for_wire: String,
    text_for_wire: String,
    tool_calls: BTreeMap<usize, PartialToolCall>,
    refusal: Option<String>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    /// The request's estimated text tokens, for [`check_whole_request_read`].
    sent_tokens: Option<u64>,
}

impl OpenAiChatDecoder {
    fn new(requested_model: impl Into<String>, sent_tokens: Option<u64>) -> Self {
        Self {
            requested_model: requested_model.into(),
            model: None,
            started: false,
            finished: false,
            next_block_index: 0,
            active_block: None,
            blocks: Vec::new(),
            reasoning_for_wire: String::new(),
            text_for_wire: String::new(),
            tool_calls: BTreeMap::new(),
            refusal: None,
            finish_reason: None,
            usage: None,
            sent_tokens,
        }
    }

    fn ensure_started(&mut self, out: &mut Vec<StreamEvent>) {
        if self.started {
            return;
        }
        self.started = true;
        out.push(StreamEvent::Start {
            model: self
                .model
                .clone()
                .unwrap_or_else(|| self.requested_model.clone()),
        });
    }

    fn close_active_block(&mut self, out: &mut Vec<StreamEvent>) {
        if let Some(active) = self.active_block.take() {
            match active {
                ActiveBlock::Thinking { index, text } => {
                    out.push(StreamEvent::BlockEnd { index });
                    if !text.is_empty() {
                        self.reasoning_for_wire.push_str(&text);
                        self.blocks.push(Block::Thinking { text });
                    }
                }
                ActiveBlock::Text { index, text } => {
                    out.push(StreamEvent::BlockEnd { index });
                    if !text.is_empty() {
                        self.text_for_wire.push_str(&text);
                        self.blocks.push(Block::text(text));
                    }
                }
            }
        }
    }

    fn push_thinking(&mut self, delta: &str, out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        if delta.is_empty() {
            return Ok(());
        }
        self.ensure_started(out);
        let index = match &mut self.active_block {
            Some(ActiveBlock::Thinking { index, text }) => {
                text.push_str(delta);
                *index
            }
            _ => {
                self.close_active_block(out);
                let index = next_index(&mut self.next_block_index)?;
                self.active_block = Some(ActiveBlock::Thinking {
                    index,
                    text: delta.to_owned(),
                });
                index
            }
        };
        out.push(StreamEvent::Thinking {
            index,
            delta: delta.to_owned(),
        });
        Ok(())
    }

    fn push_text(&mut self, delta: &str, out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        if delta.is_empty() {
            return Ok(());
        }
        self.ensure_started(out);
        let index = match &mut self.active_block {
            Some(ActiveBlock::Text { index, text }) => {
                text.push_str(delta);
                *index
            }
            _ => {
                self.close_active_block(out);
                let index = next_index(&mut self.next_block_index)?;
                self.active_block = Some(ActiveBlock::Text {
                    index,
                    text: delta.to_owned(),
                });
                index
            }
        };
        out.push(StreamEvent::Text {
            index,
            delta: delta.to_owned(),
        });
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        if self.finished {
            return Ok(());
        }
        self.ensure_started(out);
        self.close_active_block(out);

        let tool_calls = std::mem::take(&mut self.tool_calls);
        let mut ids = HashSet::new();
        let mut wire_calls = Vec::new();
        for (_, mut call) in tool_calls {
            if call.id.is_empty() {
                return Err(invalid_reply("has a streamed tool call without an id"));
            }
            if !ids.insert(call.id.clone()) {
                return Err(invalid_reply("has duplicate streamed tool call ids"));
            }
            if call.name.is_empty() {
                return Err(invalid_reply("has a streamed tool call without a name"));
            }
            let block_index = call.block_index;
            if !call.started {
                out.push(StreamEvent::ToolCallStart {
                    index: block_index,
                    id: call.id.clone(),
                    name: call.name.clone(),
                });
                if !call.args.raw().is_empty() {
                    out.push(StreamEvent::ToolCallInput {
                        index: block_index,
                        delta: call.args.raw().to_owned(),
                    });
                }
                call.started = true;
            }
            out.push(StreamEvent::BlockEnd { index: block_index });
            let raw_args = call.args.raw().to_owned();
            wire_calls.push(json!({
                "id": call.id,
                "type": "function",
                "function": {
                    "name": call.name,
                    "arguments": raw_args,
                }
            }));
            self.blocks.push(Block::ToolCall {
                id: call.id,
                name: call.name,
                input: call.args.finish().block_input(),
            });
        }

        let reason = self
            .finish_reason
            .as_deref()
            .ok_or_else(|| invalid_reply("ended without a finish reason"))?;
        if self.blocks.is_empty() && self.refusal.is_none() && reason != "content_filter" {
            return Err(invalid_reply("has no text, refusal, or tool calls"));
        }
        let stop = classify_stop(reason, !ids.is_empty(), self.refusal.as_deref())?;
        if let Some(refusal_text) = &self.refusal
            && !refusal_text.is_empty()
        {
            self.blocks.push(Block::text(refusal_text));
        }

        let model = self
            .model
            .clone()
            .unwrap_or_else(|| self.requested_model.clone());
        let usage = self.usage.unwrap_or_default();
        check_whole_request_read(self.sent_tokens, &usage)?;
        let mut wire = json!({
            "role": "assistant",
            "content": if self.text_for_wire.is_empty() { Value::Null } else { json!(self.text_for_wire) },
        });
        if !self.reasoning_for_wire.is_empty() {
            wire["reasoning_content"] = json!(self.reasoning_for_wire);
        }
        if !wire_calls.is_empty() {
            wire["tool_calls"] = Value::Array(wire_calls);
        }
        if let Some(refusal_text) = &self.refusal {
            wire["refusal"] = json!(refusal_text);
        }

        let mut message = Message::assistant(std::mem::take(&mut self.blocks));
        message.origin = Some(Origin {
            family: FAMILY.into(),
            model: model.clone(),
            wire,
        });
        message.meta.usage = Some(usage);
        message.meta.stop = Some(stop.clone());

        let completion = Completion {
            message,
            stop,
            usage,
            served_by: (model != self.requested_model).then_some(model),
        };
        out.push(StreamEvent::Done {
            completion: Box::new(completion),
        });
        self.finished = true;
        Ok(())
    }
}

impl FrameDecoder for OpenAiChatDecoder {
    fn frame(&mut self, frame: SseFrame, out: &mut Vec<StreamEvent>) -> Result<Flow, LlmError> {
        let value = match frame.payload {
            SsePayload::Done => {
                self.finish(out)?;
                return Ok(Flow::Finished);
            }
            SsePayload::Json(value) => value,
            SsePayload::Invalid => {
                return Err(invalid_reply(&format!(
                    "had invalid SSE payload: {}",
                    frame.data
                )));
            }
        };

        if let Some(err) = value.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("stream error");
            return Err(invalid_reply(msg));
        }

        if self.model.is_none()
            && let Some(model) = value
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            self.model = Some(model.to_owned());
        }

        if let Some(usage) = parse_usage(&value)? {
            self.ensure_started(out);
            self.usage = Some(usage);
            out.push(StreamEvent::Usage { usage });
        }

        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            return Ok(Flow::Continue);
        };
        if choices.is_empty() {
            return Ok(Flow::Continue);
        }
        let choice = &choices[0];
        if choice
            .get("index")
            .is_some_and(|index| index.as_u64() != Some(0))
        {
            return Err(invalid_reply("has an invalid choice index"));
        }

        if let Some(delta) = choice.get("delta") {
            if let Some(role) = delta.get("role").and_then(Value::as_str)
                && role != "assistant"
            {
                return Err(invalid_reply("has an invalid assistant role"));
            }
            if delta
                .get("function_call")
                .is_some_and(|value| !value.is_null())
            {
                return Err(invalid_reply("uses unsupported legacy function calls"));
            }
            if let Some(reasoning) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
            {
                self.push_thinking(reasoning, out)?;
            }
            if let Some(content) = delta.get("content").and_then(Value::as_str) {
                self.push_text(content, out)?;
            }
            match delta.get("refusal") {
                None | Some(Value::Null) => {}
                Some(Value::String(text)) => {
                    self.refusal.get_or_insert_with(String::new).push_str(text);
                }
                Some(_) => return Err(invalid_reply("has an invalid refusal")),
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                self.ensure_started(out);
                self.close_active_block(out);
                for tc in calls {
                    let tc_idx =
                        usize::try_from(tc.get("index").and_then(Value::as_u64).unwrap_or(0))
                            .map_err(|_| invalid_reply("has invalid tool call index"))?;
                    let partial = match self.tool_calls.entry(tc_idx) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => entry.insert(PartialToolCall::new(next_index(
                            &mut self.next_block_index,
                        )?)),
                    };
                    if let Some(ty) = tc.get("type").and_then(Value::as_str)
                        && ty != "function"
                    {
                        return Err(invalid_reply("has an unsupported tool call"));
                    }
                    if let Some(id) = tc.get("id").and_then(Value::as_str)
                        && !id.is_empty()
                    {
                        partial.id = id.to_owned();
                    }
                    if let Some(name) = tc.pointer("/function/name").and_then(Value::as_str)
                        && !name.is_empty()
                    {
                        partial.name = name.to_owned();
                    }
                    let arg_fragment = tc
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !partial.started && !partial.id.is_empty() && !partial.name.is_empty() {
                        let idx = partial.block_index;
                        out.push(StreamEvent::ToolCallStart {
                            index: idx,
                            id: partial.id.clone(),
                            name: partial.name.clone(),
                        });
                        if !partial.args.raw().is_empty() {
                            out.push(StreamEvent::ToolCallInput {
                                index: idx,
                                delta: partial.args.raw().to_owned(),
                            });
                        }
                        partial.started = true;
                    }
                    if !arg_fragment.is_empty() {
                        partial.args.push(arg_fragment);
                        if partial.started {
                            let idx = partial.block_index;
                            out.push(StreamEvent::ToolCallInput {
                                index: idx,
                                delta: arg_fragment.to_owned(),
                            });
                        }
                    }
                }
            }
        }

        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_owned());
        }

        Ok(Flow::Continue)
    }

    fn eof(&mut self, out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        if !self.finished {
            self.finish(out)?;
        }
        Ok(())
    }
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
    let openrouter_anthropic = is_openrouter_anthropic(&spec.base_url, &request.model);
    let sent_tokens = is_on_this_machine(&spec.base_url).then(|| estimate_text_tokens(&request));
    let body = serde_json::to_vec(&request_body(&request, openrouter_anthropic)?)
        .map_err(|_| LlmError::Routing("could not encode OpenAI-compatible chat request".into()))?;
    let base = spec.base_url.trim_end_matches('/');
    let url = if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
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
        return Ok(decode_sse(
            response_body,
            OpenAiChatDecoder::new(request.model, sent_tokens),
            cancel,
        ));
    }

    let raw = response_body.collect(MAX_RESPONSE, &cancel).await?;
    let value: Value =
        serde_json::from_slice(&raw).map_err(|_| invalid_reply("was not valid JSON"))?;
    let completion = response(value, &request.model)?;
    check_whole_request_read(sent_tokens, &completion.usage)?;
    let mut events = vec![Ok(StreamEvent::Start {
        model: request.model,
    })];
    for (index, block) in completion.message.blocks.iter().enumerate() {
        let index = u32::try_from(index).map_err(|_| invalid_reply("has too many blocks"))?;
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

#[cfg(test)]
#[path = "openai_chat_tests.rs"]
mod tests;
