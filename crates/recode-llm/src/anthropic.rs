//! The Anthropic Messages API (`POST /v1/messages`, API version `2026-10-21`), family `anthropic`.
//!
//! # What is sent
//!
//! | Request part | Wire form |
//! | --- | --- |
//! | `system` parts | An array of text blocks. Adjacent `cache: true` parts are coalesced into one block with `cache_control`. At most three cached groups keep their mark (the last three), because the top-level mark below uses the fourth slot |
//! | Prompt cache for the conversation | Top-level `cache_control: {"type":"ephemeral"}`, so the cached prefix grows with the conversation |
//! | Assistant message from this family | `Origin::wire` exactly as it was received |
//! | Assistant message from another family, or without an origin | Rebuilt from its text and tool-call blocks. Reasoning and opaque blocks are left out |
//! | User messages | Every user message between two assistant messages is sent as one message: tool results first, in order, then everything else in order |
//! | `Role::System` messages | `{"role":"system","content":"..."}`, placed after the user content of the same stretch, which is where the API accepts them |
//! | Images and documents | `image` and `document` blocks. A `text/*` document is sent as a text source |
//! | Tools | In the order given, each with `eager_input_streaming: true`. Deferred tools are left out. Server tools follow, with `allowed_callers: ["direct"]` |
//! | Thinking | `{"type":"adaptive","display":"summarized"}` when `show_thinking` is set, else `"omitted"` |
//! | Effort | `output_config.effort`, clamped to what the model accepts (`none` and `minimal` become `low`). Left out when the request names none |
//! | `Tempo::Brisk` | `speed: "fast"`, only on models that have a fast tier |
//! | Output limit | `max_tokens`, capped at the model's maximum when it is known |
//! | Refusal fallback | `fallbacks: "default"` plus its beta header, only when [`AnthropicOptions::refusal_fallback`] is on and the model has it (Fable 5.2, Opus 5.5, Sonnet 5.5) |
//!
//! `temperature`, `top_p`, `top_k` and `tool_choice` are never sent.
//!
//! # What comes back
//!
//! Every SSE event type of the API is handled; unknown event and delta types are ignored. The
//! finished [`Completion`] carries normalized blocks and `Origin { family: "anthropic", model,
//! wire }`, where `wire` is the `content` array as received: thinking blocks with their
//! signatures, redacted thinking, server-tool blocks and block types this build does not know all
//! stay in it untouched. In the normalized blocks those last three become `Block::Opaque`. So
//! does a tool call that came before a `fallback` block: the model that asked for it was
//! replaced mid-reply, the API wants the call left out when the turn is sent back, and so it is
//! not offered as a call to run.
//!
//! | `stop_reason` | `StopReason` |
//! | --- | --- |
//! | `end_turn` | `EndTurn` |
//! | `tool_use` | `ToolUse` |
//! | `max_tokens` | `MaxTokens` |
//! | `pause_turn` | `PauseTurn` |
//! | `refusal` | `Refusal` with `stop_details.category` and `.explanation` |
//! | `stop_sequence`, `model_context_window_exceeded`, `compaction`, anything new | `Other { name }` |
//!
//! A tool call whose input does not parse keeps its raw text: the block's `input` is a JSON
//! string, not an object (see [`crate::json`]), and the wire copy holds
//! `{"INVALID_JSON": "<raw>"}` so it can be sent back. Use [`crate::check_tool_calls`] before
//! running anything.
//!
//! # Credentials
//!
//! The key comes from the connection's key variable. A value that starts with `sk-ant-oat`, or
//! that came from `ANTHROPIC_AUTH_TOKEN`, is an OAuth token: it is sent as
//! `Authorization: Bearer` with the `oauth-2025-04-20` beta. Any other value is sent as
//! `x-api-key`. A connection whose extra headers already carry a credential (`x-api-key`,
//! `authorization`, or a gateway's `api-key`; see [`ConnectionSpec::auth_header`]) needs no key,
//! and none is added even when the key variable is set: exactly one credential is sent.
//!
//! # Limits
//!
//! - Tokens are not refreshed. An expired OAuth token is an `Auth` error.
//! - Models older than the current four that reject adaptive thinking or `role: "system"`
//!   messages get the same request and answer with a 400.
//! - An `error` event that arrives before `message_start` is mapped to its HTTP equivalent
//!   (`Overloaded`, `RateLimited`, ...) but not retried here, because body bytes were already
//!   read. After `message_start` it is `LlmError::Stream`.
//! - `usage.iterations` (fallback and compaction betas) is not summed; top-level usage is
//!   reported as given.
//! - Server-tool activity produces no stream events; the blocks appear in the completion.
//! - A 400 naming an unknown `anthropic-beta` value is returned as it is; no beta is dropped and
//!   retried.
//! - `Completion::served_by` is set when a `fallback` block names another model, or when the
//!   answering model's id is not the requested id. An alias and its snapshot count as one model
//!   (`claude-opus-5-5` and `claude-opus-5-5-20260921`); `claude-opus-5-5` answered by
//!   `claude-opus-5` does not, because that is a documented fallback pair. A gateway that renames
//!   models (`vendor/claude-opus-5-5`) therefore shows up in `served_by` on every reply.
//! - A `role: "system"` message is only accepted by the API after a user turn. When the stretch
//!   a `Role::System` message sits in has no user message at all (it comes straight after an
//!   assistant message and nothing but system messages follow before the next assistant message
//!   or the end), it is sent where it stands, and the API answers with a 400.
//! - A stream that starts the same content block twice, or sends a delta for a block that
//!   already ended, ends with `LlmError::Stream`. Nothing is guessed.

use crate::caps::{self, Vendor};
use crate::conn::ConnectionSpec;
use crate::http::{
    Flow, FrameDecoder, HttpFailure, HttpOptions, Transport, Verdict, classify_generic, decode_sse,
    looks_like_context_overflow, set_extra_headers, set_header,
};
use crate::json::{ToolInput, ToolInputBuffer, object_or_wrapped, truncate};
use crate::sse::{SseFrame, SsePayload};
use async_trait::async_trait;
use base64::Engine;
use bytes::Bytes;
use recode_core::content::MessageMeta;
use recode_core::{
    Block, CancellationToken, Completion, Effort, EventStream, ImageSource, LlmError, Message,
    MessageId, ModelCaps, ModelRequest, Origin, Part, Provider, Role, ServerTool, StopReason,
    StreamEvent, Tempo, Usage,
};
use reqwest::header::HeaderMap;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The wire family name.
pub const FAMILY: &str = "anthropic";
/// Where the API lives when settings name no base URL.
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
/// The `anthropic-version` header value.
pub const API_VERSION: &str = "2026-10-21";

const BETA_OAUTH: &str = "oauth-2025-04-20";
const BETA_FALLBACK: &str = "server-side-fallback-2026-07-01";
const OAUTH_TOKEN_PREFIX: &str = "sk-ant-oat";
const AUTH_TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";

/// Models that accept `fallbacks: "default"` (07 section 10.3). Haiku 5.5 has no fallback.
const FALLBACK_MODELS: &[&str] = &["claude-fable-5-2", "claude-opus-5-5", "claude-sonnet-5-5"];

/// Thinking configuration for Anthropic Messages requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThinkingConfig {
    /// Adaptive thinking (`{"type": "adaptive", "display": ...}`).
    Adaptive,
    /// Fixed thinking token budget (`{"type": "enabled", "budget_tokens": n}`).
    BudgetTokens(u32),
    /// Disable thinking (omits `thinking` from the request body).
    Disabled,
}

/// Switches that are not part of a `ModelRequest`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnthropicOptions {
    /// Ask the API to answer with its recommended fallback model when the requested model
    /// declines on policy grounds. Off by default: another model answering is something a person
    /// should choose. When it happens, `Completion::served_by` names the model.
    pub refusal_fallback: bool,
    /// Optional `anthropic-version` header override when `ConnectionSpec::headers` does not set
    /// one. Defaults to [`API_VERSION`].
    pub api_version: Option<String>,
    /// Optional thinking mode override. When `None`, known Claude 5.x models use adaptive
    /// thinking and unknown/older models omit `thinking` rather than forcing an unsupported field.
    pub thinking: Option<ThinkingConfig>,
}

/// What would go on the wire for one request.
#[derive(Clone, Debug, PartialEq)]
pub struct WireRequest {
    /// The JSON body.
    pub body: Value,
    /// Beta names the body needs, in a fixed order, without duplicates.
    pub betas: Vec<String>,
}

/// Build the body for `request`. Pure: no I/O, and the same request always gives the same bytes,
/// which is what keeps the provider's prompt cache and signature checks happy.
pub fn build_request(request: &ModelRequest, options: &AnthropicOptions) -> WireRequest {
    let info = caps::lookup_vendor(Vendor::Anthropic, &request.model);
    let mut betas: Vec<String> = Vec::new();
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model));
    let max_tokens = match info.and_then(|info| info.max_output_tokens) {
        Some(ceiling) => request.max_output_tokens.min(ceiling),
        None => request.max_output_tokens,
    };
    body.insert("max_tokens".into(), json!(max_tokens.max(1)));
    body.insert("stream".into(), json!(true));

    let messages = wire_messages(&request.messages);
    let tail_cache = !messages.is_empty();
    if tail_cache {
        body.insert("cache_control".into(), json!({"type": "ephemeral"}));
    }

    let system = wire_system(request, if tail_cache { 3 } else { 4 });
    if !system.is_empty() {
        body.insert("system".into(), Value::Array(system));
    }

    let tools = wire_tools(request);
    if !tools.is_empty() {
        body.insert("tools".into(), Value::Array(tools));
    }

    let display = if request.show_thinking {
        "summarized"
    } else {
        "omitted"
    };
    match options.thinking {
        Some(ThinkingConfig::Adaptive) => {
            body.insert(
                "thinking".into(),
                json!({"type": "adaptive", "display": display}),
            );
        }
        Some(ThinkingConfig::BudgetTokens(budget)) => {
            body.insert(
                "thinking".into(),
                json!({"type": "enabled", "budget_tokens": budget}),
            );
        }
        Some(ThinkingConfig::Disabled) => {}
        None if info.is_some() => {
            body.insert(
                "thinking".into(),
                json!({"type": "adaptive", "display": display}),
            );
        }
        None => {}
    }

    if let Some(effort) = request.effort.and_then(|wanted| wire_effort(wanted, info)) {
        body.insert("output_config".into(), json!({"effort": effort}));
    }

    if request.tempo == Tempo::Brisk && info.is_some_and(|info| info.brisk) {
        body.insert("speed".into(), json!("fast"));
    }

    if options.refusal_fallback && FALLBACK_MODELS.contains(&request.model.as_str()) {
        body.insert("fallbacks".into(), json!("default"));
        betas.push(BETA_FALLBACK.to_string());
    }

    body.insert("messages".into(), Value::Array(messages));
    WireRequest {
        body: Value::Object(body),
        betas,
    }
}

/// The effort word to send, or `None` to leave the field out.
fn wire_effort(wanted: Effort, info: Option<&'static caps::ModelInfo>) -> Option<&'static str> {
    // The API's vocabulary starts at `low`.
    let wanted = wanted.max(Effort::Low);
    let chosen = match info {
        // A model we know: clamp to its list. An empty list means effort cannot be set.
        Some(info) => caps::clamp_effort(wanted, info.efforts)?,
        // A model we do not know: pass the request through and let the API judge.
        None => wanted,
    };
    Some(match chosen {
        Effort::None | Effort::Minimal | Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
    })
}

fn wire_system(request: &ModelRequest, max_marks: usize) -> Vec<Value> {
    let mut coalesced: Vec<(String, bool)> = Vec::new();
    for part in request.system.iter().filter(|part| !part.text.is_empty()) {
        if part.cache
            && let Some((prev_text, true)) = coalesced.last_mut()
        {
            prev_text.push_str("\n\n");
            prev_text.push_str(&part.text);
        } else {
            coalesced.push((part.text.clone(), part.cache));
        }
    }
    let marked = coalesced.iter().filter(|(_, cache)| *cache).count();
    let mut to_skip = marked.saturating_sub(max_marks);
    coalesced
        .into_iter()
        .map(|(text, cache)| {
            let mut block = Map::new();
            block.insert("type".into(), json!("text"));
            block.insert("text".into(), json!(text));
            if cache {
                if to_skip > 0 {
                    to_skip -= 1;
                } else {
                    block.insert("cache_control".into(), json!({"type": "ephemeral"}));
                }
            }
            Value::Object(block)
        })
        .collect()
}

fn wire_tools(request: &ModelRequest) -> Vec<Value> {
    let mut tools: Vec<Value> = request
        .tools
        .iter()
        .filter(|tool| !tool.deferred)
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.input_schema,
                "eager_input_streaming": true,
            })
        })
        .collect();
    for tool in &request.server_tools {
        let (kind, name, max_uses) = match tool {
            ServerTool::WebSearch { max_uses } => ("web_search_20260209", "web_search", max_uses),
            ServerTool::WebFetch { max_uses } => ("web_fetch_20260209", "web_fetch", max_uses),
        };
        let mut entry = Map::new();
        entry.insert("type".into(), json!(kind));
        entry.insert("name".into(), json!(name));
        entry.insert("allowed_callers".into(), json!(["direct"]));
        if let Some(max_uses) = max_uses {
            entry.insert("max_uses".into(), json!(max_uses));
        }
        tools.push(Value::Object(entry));
    }
    tools
}

enum Turn<'a> {
    Assistant(Vec<Value>),
    User(&'a Message),
    System(&'a Message),
}

fn wire_messages(messages: &[Message]) -> Vec<Value> {
    // An assistant message with nothing to send is left out, and the user messages on either
    // side of it then merge like any other neighbours.
    let turns: Vec<Turn<'_>> = messages
        .iter()
        .filter_map(|message| match message.role {
            Role::Assistant => {
                let content = assistant_content(message);
                (!content.is_empty()).then_some(Turn::Assistant(content))
            }
            Role::User => Some(Turn::User(message)),
            Role::System => Some(Turn::System(message)),
        })
        .collect();

    let mut out = Vec::new();
    let mut results: Vec<Value> = Vec::new();
    let mut rest: Vec<Value> = Vec::new();
    let mut systems: Vec<Value> = Vec::new();
    let flush = |out: &mut Vec<Value>,
                 results: &mut Vec<Value>,
                 rest: &mut Vec<Value>,
                 systems: &mut Vec<Value>| {
        if !results.is_empty() || !rest.is_empty() {
            let mut content = std::mem::take(results);
            content.append(rest);
            out.push(json!({"role": "user", "content": content}));
        }
        out.append(systems);
    };
    for turn in turns {
        match turn {
            Turn::Assistant(content) => {
                flush(&mut out, &mut results, &mut rest, &mut systems);
                out.push(json!({"role": "assistant", "content": content}));
            }
            Turn::User(message) => {
                for block in &message.blocks {
                    match block {
                        Block::ToolResult { .. } => results.extend(user_block(block)),
                        _ => rest.extend(user_block(block)),
                    }
                }
            }
            Turn::System(message) => {
                let text = message.text();
                if !text.is_empty() {
                    systems.push(json!({"role": "system", "content": text}));
                }
            }
        }
    }
    flush(&mut out, &mut results, &mut rest, &mut systems);
    out
}

/// The `content` array for an assistant message. Empty when there is nothing sendable.
fn assistant_content(message: &Message) -> Vec<Value> {
    if let Some(origin) = &message.origin
        && origin.family == FAMILY
        && let Value::Array(wire) = &origin.wire
    {
        return replay(wire);
    }
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } if !text.is_empty() => Some(json!({"type": "text", "text": text})),
            Block::ToolCall { id, name, input } => Some(json!({
                "type": "tool_use",
                "id": wire_id(id),
                "name": name,
                "input": object_or_wrapped(input),
            })),
            _ => None,
        })
        .collect()
}

/// Content we received, as it must be sent back. It is returned unchanged, with one documented
/// exception: after a server-side fallback (a `fallback` block is present) the API requires the
/// declined model's reasoning and unanswered tool calls from before the last `fallback` block to
/// be left out (07 section 10.3).
fn replay(wire: &[Value]) -> Vec<Value> {
    fn block_type(block: &Value) -> &str {
        block.get("type").and_then(Value::as_str).unwrap_or("")
    }
    let Some(last_fallback) = wire
        .iter()
        .rposition(|block| block_type(block) == "fallback")
    else {
        return wire.to_vec();
    };
    let answered = |id: &Value| {
        wire.iter()
            .any(|block| block.get("tool_use_id").is_some_and(|other| other == id))
    };
    wire.iter()
        .enumerate()
        .filter(|(index, block)| {
            if *index >= last_fallback {
                return true;
            }
            match block_type(block) {
                "thinking" | "redacted_thinking" | "connector_text" | "tool_use" => false,
                "server_tool_use" => block.get("id").is_some_and(answered),
                _ => true,
            }
        })
        .map(|(_, block)| block.clone())
        .collect()
}

/// Tool-call ids must match `^[a-zA-Z0-9_-]+$`. Ids this API issued already do; ids from other
/// providers may not, so anything else becomes `_`. The same mapping is applied to the call and
/// to its result, so they still pair up.
fn wire_id(id: &str) -> String {
    let mapped: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if mapped.is_empty() {
        "call".to_string()
    } else {
        mapped
    }
}

fn user_block(block: &Block) -> Option<Value> {
    match block {
        Block::Text { text } if !text.is_empty() => Some(json!({"type": "text", "text": text})),
        Block::ToolResult {
            call_id,
            is_error,
            parts,
        } => {
            let mut result = Map::new();
            result.insert("type".into(), json!("tool_result"));
            result.insert("tool_use_id".into(), json!(wire_id(call_id)));
            let content: Vec<Value> = parts.iter().filter_map(result_part).collect();
            if !content.is_empty() {
                result.insert("content".into(), Value::Array(content));
            }
            if *is_error {
                result.insert("is_error".into(), json!(true));
            }
            Some(Value::Object(result))
        }
        Block::Image { source } => Some(image_block(source)),
        Block::Document {
            media_type,
            data,
            name,
        } => Some(document_block(media_type, data, name.as_deref())),
        _ => None,
    }
}

fn result_part(part: &Part) -> Option<Value> {
    match part {
        Part::Text { text } if !text.is_empty() => Some(json!({"type": "text", "text": text})),
        Part::Text { .. } => None,
        Part::Image { source } => Some(image_block(source)),
    }
}

fn image_block(source: &ImageSource) -> Value {
    match source {
        ImageSource::Base64 { media_type, data } => json!({
            "type": "image",
            "source": {"type": "base64", "media_type": media_type, "data": data},
        }),
        ImageSource::Url { url } => json!({
            "type": "image",
            "source": {"type": "url", "url": url},
        }),
    }
}

fn document_block(media_type: &str, data: &str, name: Option<&str>) -> Value {
    // The API takes PDFs as base64 and plain text as text. A text document that does not decode
    // is sent as it was given, and the API decides.
    let text = if media_type.starts_with("text/") {
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    } else {
        None
    };
    let source = match text {
        Some(text) => json!({"type": "text", "media_type": "text/plain", "data": text}),
        None => json!({"type": "base64", "media_type": media_type, "data": data}),
    };
    let mut block = Map::new();
    block.insert("type".into(), json!("document"));
    block.insert("source".into(), source);
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        block.insert("title".into(), json!(name));
    }
    Value::Object(block)
}

/// A connection to the Anthropic Messages API.
#[derive(Debug)]
pub struct AnthropicProvider {
    spec: ConnectionSpec,
    transport: Transport,
    options: AnthropicOptions,
}

impl AnthropicProvider {
    /// Build the adapter. Makes no request and does not need a key yet: a missing key is reported
    /// by [`Provider::stream`].
    pub fn new(spec: ConnectionSpec, http: &HttpOptions) -> Result<Self, LlmError> {
        let transport = Transport::new(&spec.name, &spec.base_url, http)?;
        Ok(Self {
            spec,
            transport,
            options: AnthropicOptions::default(),
        })
    }

    /// Replace the adapter's switches.
    pub fn with_options(mut self, options: AnthropicOptions) -> Self {
        self.options = options;
        self
    }

    /// The switches in force.
    pub fn options(&self) -> &AnthropicOptions {
        &self.options
    }

    fn url(&self) -> String {
        let base = self.spec.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    }

    fn headers(&self, mut betas: Vec<String>) -> Result<HeaderMap, LlmError> {
        self.spec.ready()?;
        let mut headers = HeaderMap::new();
        let version = self
            .spec
            .headers
            .iter()
            .rev()
            .find(|(name, _)| name.eq_ignore_ascii_case("anthropic-version"))
            .map(|(_, value)| value.expose())
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                self.options
                    .api_version
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or(API_VERSION);
        set_header(&mut headers, "anthropic-version", version, false)?;
        let own_auth = self.spec.auth_header().is_some();
        if !own_auth {
            let key = self.spec.require_key()?;
            let is_token = key.expose().starts_with(OAUTH_TOKEN_PREFIX)
                || self.spec.key_source.as_deref() == Some(AUTH_TOKEN_ENV);
            if is_token {
                let value = format!("Bearer {}", key.expose());
                set_header(&mut headers, "authorization", &value, true)?;
                betas.push(BETA_OAUTH.to_string());
            } else {
                set_header(&mut headers, "x-api-key", key.expose(), true)?;
            }
        }
        // Beta names the person configured are merged with ours into one header.
        for (name, value) in &self.spec.headers {
            if name.eq_ignore_ascii_case("anthropic-beta") {
                betas.extend(
                    value
                        .expose()
                        .split(',')
                        .map(|beta| beta.trim().to_string()),
                );
            }
        }
        let mut unique: Vec<String> = Vec::new();
        for beta in betas {
            if !beta.is_empty() && !unique.contains(&beta) {
                unique.push(beta);
            }
        }
        if !unique.is_empty() {
            set_header(&mut headers, "anthropic-beta", &unique.join(","), false)?;
        }
        set_extra_headers(
            &mut headers,
            &self.spec.headers,
            &["anthropic-beta", "anthropic-version"],
        )?;
        Ok(headers)
    }
}

fn validate_thinking(request: &ModelRequest, options: &AnthropicOptions) -> Result<(), LlmError> {
    if let Some(ThinkingConfig::BudgetTokens(budget)) = options.thinking {
        let info = caps::lookup_vendor(Vendor::Anthropic, &request.model);
        let max_tokens = match info.and_then(|info| info.max_output_tokens) {
            Some(ceiling) => request.max_output_tokens.min(ceiling),
            None => request.max_output_tokens,
        }
        .max(1);
        if budget < 1024 || budget >= max_tokens {
            return Err(LlmError::InvalidRequest {
                status: 0,
                message: format!(
                    "thinking.budget_tokens ({budget}) must be at least 1024 and less than max_tokens ({max_tokens})"
                ),
            });
        }
    }
    Ok(())
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn family(&self) -> &'static str {
        FAMILY
    }

    fn connection(&self) -> &str {
        &self.spec.name
    }

    fn caps(&self, model: &str) -> ModelCaps {
        self.spec
            .priced(caps::caps_for_vendor(Vendor::Anthropic, model))
    }

    /// Sends the request and returns once the API has answered with a 2xx status. Errors known
    /// by then (no credentials, a rejected request, rate limits after retries) are returned here;
    /// errors while the reply streams arrive as the stream's last item.
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        validate_thinking(&request, &self.options)?;
        let wire = build_request(&request, &self.options);
        let headers = self.headers(wire.betas)?;
        let body = serde_json::to_vec(&wire.body).map_err(|error| LlmError::InvalidRequest {
            status: 0,
            message: format!("the request could not be written as JSON: {error}"),
        })?;
        let model = request.model.clone();
        let classify = move |failure: &HttpFailure| classify(failure, &model);
        let response = self
            .transport
            .post_json(&self.url(), &headers, Bytes::from(body), &classify, &cancel)
            .await?;
        let decoder = Decoder::new(self.spec.name.clone(), request.model);
        Ok(decode_sse(response, decoder, cancel))
    }
}

/// Map a failed HTTP response (07 section 17).
fn classify(failure: &HttpFailure, model: &str) -> Verdict {
    let json = failure.json();
    let kind = json
        .as_ref()
        .and_then(|json| json.pointer("/error/type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let request_id = json
        .as_ref()
        .and_then(|json| json.get("request_id"))
        .and_then(Value::as_str)
        .or_else(|| failure.header("request-id"));
    let mut message = failure.message();
    if let Some(request_id) = request_id {
        message = format!("{message} (request {request_id})");
    }
    match failure.status {
        400 | 413 if looks_like_context_overflow(&message) => {
            Verdict::fatal(LlmError::ContextOverflow { message })
        }
        404 if kind == "not_found_error" && message.to_ascii_lowercase().contains("model") => {
            Verdict::fatal(LlmError::UnknownModel {
                connection: failure.connection.clone(),
                model: model.to_string(),
            })
        }
        429 => {
            let mut verdict = classify_generic(failure);
            let spend_cap = json
                .as_ref()
                .and_then(|json| json.pointer("/error/details/error_code"))
                .and_then(Value::as_str)
                == Some("enforced_spend_limit_reached");
            if spend_cap {
                // The organisation's own spend limit. Waiting does not help.
                verdict.retry = false;
            }
            verdict
        }
        status if status >= 500 && status != 503 && status != 529 => {
            Verdict::retryable(LlmError::Server { status, message })
        }
        status if (400..500).contains(&status) && status != 401 && status != 403 => {
            Verdict::fatal(LlmError::InvalidRequest { status, message })
        }
        _ => classify_generic(failure),
    }
}

/// Map an in-stream `error` event that arrived before `message_start`: the streamed form of an
/// HTTP error (07 section 7.5).
fn stream_error(connection: &str, model: &str, kind: &str, message: String) -> LlmError {
    let connection = connection.to_string();
    match kind {
        "overloaded_error" => LlmError::Overloaded {
            connection,
            status: 529,
        },
        "rate_limit_error" => LlmError::RateLimited {
            connection,
            retry_after_ms: None,
        },
        "authentication_error" => LlmError::Auth {
            connection,
            status: 401,
        },
        "permission_error" => LlmError::Auth {
            connection,
            status: 403,
        },
        "invalid_request_error" if looks_like_context_overflow(&message) => {
            LlmError::ContextOverflow { message }
        }
        "invalid_request_error" => LlmError::InvalidRequest {
            status: 400,
            message,
        },
        "not_found_error" if message.to_ascii_lowercase().contains("model") => {
            LlmError::UnknownModel {
                connection,
                model: model.to_string(),
            }
        }
        "not_found_error" => LlmError::InvalidRequest {
            status: 404,
            message,
        },
        "request_too_large" => LlmError::InvalidRequest {
            status: 413,
            message,
        },
        "billing_error" => LlmError::InvalidRequest {
            status: 402,
            message,
        },
        "api_error" => LlmError::Server {
            status: 500,
            message,
        },
        "timeout_error" => LlmError::Server {
            status: 504,
            message,
        },
        other => LlmError::Stream {
            message: format!("the provider reported `{other}`: {message}"),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Thinking,
    ToolUse,
    /// Anything else: kept whole in the wire copy and shown as `Block::Opaque`.
    Other,
}

#[derive(Debug)]
struct BlockState {
    raw: Map<String, Value>,
    kind: Kind,
    /// Input fragments, for block types whose input streams as JSON text.
    input: Option<ToolInputBuffer>,
    /// Set when the block ended, for tool calls.
    parsed: Option<ToolInput>,
    open: bool,
}

/// Accumulates one streamed reply.
struct Decoder {
    connection: String,
    requested_model: String,
    started: bool,
    model: String,
    blocks: BTreeMap<u32, BlockState>,
    usage: Usage,
    stop_reason: Option<String>,
    stop_details: Option<Value>,
}

impl Decoder {
    fn new(connection: String, requested_model: String) -> Self {
        Self {
            connection,
            requested_model,
            started: false,
            model: String::new(),
            blocks: BTreeMap::new(),
            usage: Usage::default(),
            stop_reason: None,
            stop_details: None,
        }
    }

    /// Overwrite the counts that are present. The API reports running totals, not increments.
    fn merge_usage(&mut self, usage: &Value) -> bool {
        let mut changed = false;
        let mut set = |slot: &mut Option<u64>, pointer: &str| {
            if let Some(count) = usage.pointer(pointer).and_then(Value::as_u64) {
                *slot = Some(count);
                changed = true;
            }
        };
        set(&mut self.usage.input, "/input_tokens");
        set(&mut self.usage.output, "/output_tokens");
        set(&mut self.usage.cache_read, "/cache_read_input_tokens");
        set(&mut self.usage.cache_write, "/cache_creation_input_tokens");
        set(
            &mut self.usage.reasoning,
            "/output_tokens_details/thinking_tokens",
        );
        set(
            &mut self.usage.web_searches,
            "/server_tool_use/web_search_requests",
        );
        changed
    }

    fn on_message_start(&mut self, event: &Value, out: &mut Vec<StreamEvent>) {
        self.started = true;
        let message = event.get("message").unwrap_or(&Value::Null);
        self.model = message
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&self.requested_model)
            .to_string();
        out.push(StreamEvent::Start {
            model: self.model.clone(),
        });
        if let Some(usage) = message.get("usage")
            && self.merge_usage(usage)
        {
            out.push(StreamEvent::Usage { usage: self.usage });
        }
    }

    fn on_block_start(
        &mut self,
        index: u32,
        event: &Value,
        out: &mut Vec<StreamEvent>,
    ) -> Result<(), LlmError> {
        let Some(Value::Object(raw)) = event.get("content_block") else {
            return Err(protocol("a content block started without its content"));
        };
        if self.blocks.contains_key(&index) {
            // Taking the second one would silently drop what the first one held.
            return Err(protocol(&format!("content block {index} started twice")));
        }
        let block_type = raw.get("type").and_then(Value::as_str).unwrap_or("");
        let kind = match block_type {
            "text" => Kind::Text,
            "thinking" => Kind::Thinking,
            "tool_use" => Kind::ToolUse,
            // Server-side tool calls, results and anything new stay opaque.
            _ => Kind::Other,
        };
        let text_of = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        match kind {
            Kind::Text => {
                if let Some(delta) = text_of("text") {
                    out.push(StreamEvent::Text { index, delta });
                }
            }
            Kind::Thinking => {
                if let Some(delta) = text_of("thinking") {
                    out.push(StreamEvent::Thinking { index, delta });
                }
            }
            Kind::ToolUse => out.push(StreamEvent::ToolCallStart {
                index,
                id: raw
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                name: raw
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            }),
            Kind::Other => {}
        }
        self.blocks.insert(
            index,
            BlockState {
                raw: raw.clone(),
                kind,
                // Created by the first input fragment. A block that arrives whole keeps the
                // input it came with.
                input: None,
                parsed: None,
                open: true,
            },
        );
        Ok(())
    }

    fn on_block_delta(
        &mut self,
        index: u32,
        event: &Value,
        out: &mut Vec<StreamEvent>,
    ) -> Result<(), LlmError> {
        let Some(block) = self.blocks.get_mut(&index) else {
            return Err(protocol(&format!(
                "a delta arrived for content block {index}, which never started"
            )));
        };
        if !block.open {
            // A tool call's input was parsed when its block ended. More of it now would be lost,
            // and the call would run with the part that came first.
            return Err(protocol(&format!(
                "a delta arrived for content block {index} after it ended"
            )));
        }
        let delta = event.get("delta").unwrap_or(&Value::Null);
        let text_of = |key: &str| delta.get(key).and_then(Value::as_str).unwrap_or("");
        match delta.get("type").and_then(Value::as_str).unwrap_or("") {
            "text_delta" => {
                let text = text_of("text");
                append_text(&mut block.raw, "text", text);
                if !text.is_empty() && block.kind == Kind::Text {
                    out.push(StreamEvent::Text {
                        index,
                        delta: text.to_string(),
                    });
                }
            }
            "thinking_delta" => {
                let text = text_of("thinking");
                append_text(&mut block.raw, "thinking", text);
                if !text.is_empty() && block.kind == Kind::Thinking {
                    out.push(StreamEvent::Thinking {
                        index,
                        delta: text.to_string(),
                    });
                }
            }
            "signature_delta" => {
                block
                    .raw
                    .insert("signature".into(), json!(text_of("signature")));
            }
            "input_json_delta" => {
                let fragment = text_of("partial_json");
                block
                    .input
                    .get_or_insert_with(ToolInputBuffer::new)
                    .push(fragment);
                if !fragment.is_empty() && block.kind == Kind::ToolUse {
                    out.push(StreamEvent::ToolCallInput {
                        index,
                        delta: fragment.to_string(),
                    });
                }
            }
            "citations_delta" => {
                if let Some(citation) = delta.get("citation") {
                    match block.raw.get_mut("citations") {
                        Some(Value::Array(list)) => list.push(citation.clone()),
                        _ => {
                            block
                                .raw
                                .insert("citations".into(), json!([citation.clone()]));
                        }
                    }
                }
            }
            "compaction_delta" => {
                if let Some(content) = delta.get("content") {
                    block.raw.insert("content".into(), content.clone());
                }
                // Copied only when it says something: adding a null field to this block makes
                // the API reject it on replay.
                if let Some(encrypted) = delta.get("encrypted_content")
                    && (!encrypted.is_null() || block.raw.contains_key("encrypted_content"))
                {
                    block
                        .raw
                        .insert("encrypted_content".into(), encrypted.clone());
                }
            }
            // A delta type this build does not know. The block is kept as it is.
            _ => {}
        }
        Ok(())
    }

    fn close_block(&mut self, index: u32, out: &mut Vec<StreamEvent>) {
        let Some(block) = self.blocks.get_mut(&index) else {
            return;
        };
        if !block.open {
            return;
        }
        block.open = false;
        if let Some(buffer) = block.input.take() {
            let parsed = buffer.finish();
            block.raw.insert("input".into(), parsed.wire_input());
            block.parsed = Some(parsed);
        }
        if block.kind != Kind::Other {
            out.push(StreamEvent::BlockEnd { index });
        }
    }

    fn on_message_delta(&mut self, event: &Value, out: &mut Vec<StreamEvent>) {
        if let Some(delta) = event.get("delta") {
            if let Some(reason) = delta.get("stop_reason").and_then(Value::as_str) {
                self.stop_reason = Some(reason.to_string());
            }
            if let Some(details) = delta.get("stop_details").filter(|value| !value.is_null()) {
                self.stop_details = Some(details.clone());
            }
        }
        if let Some(usage) = event.get("usage")
            && self.merge_usage(usage)
        {
            out.push(StreamEvent::Usage { usage: self.usage });
        }
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) {
        if self.model.is_empty() {
            self.model = self.requested_model.clone();
        }
        let open: Vec<u32> = self
            .blocks
            .iter()
            .filter(|(_, block)| block.open)
            .map(|(index, _)| *index)
            .collect();
        for index in open {
            self.close_block(index, out);
        }

        let received: Vec<BlockState> = std::mem::take(&mut self.blocks).into_values().collect();
        // After a server-side fallback, what the declined model asked for is superseded: the API
        // wants its tool calls left out when the turn is sent back (see `replay`). They are kept
        // in the wire copy but are not offered as calls, so nothing runs that the next request
        // will not contain.
        let last_fallback = received
            .iter()
            .rposition(|block| block.raw.get("type").and_then(Value::as_str) == Some("fallback"));

        let mut blocks = Vec::new();
        let mut wire = Vec::new();
        let mut fallback_model: Option<String> = None;
        for (position, block) in received.into_iter().enumerate() {
            let superseded = last_fallback.is_some_and(|fallback| position < fallback);
            let kind = if superseded && block.kind == Kind::ToolUse {
                Kind::Other
            } else {
                block.kind
            };
            let raw = Value::Object(block.raw);
            let text_of = |key: &str| {
                raw.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            match kind {
                Kind::Text => {
                    let text = text_of("text");
                    if !text.is_empty() {
                        blocks.push(Block::Text { text });
                    }
                }
                Kind::Thinking => blocks.push(Block::Thinking {
                    text: text_of("thinking"),
                }),
                Kind::ToolUse => {
                    let input = match &block.parsed {
                        Some(parsed) => parsed.block_input(),
                        // The block arrived whole, with no input deltas.
                        None => {
                            ToolInput::from_value(raw.get("input").cloned().unwrap_or_default())
                                .block_input()
                        }
                    };
                    blocks.push(Block::ToolCall {
                        id: text_of("id"),
                        name: text_of("name"),
                        input,
                    });
                }
                Kind::Other => {
                    if raw.get("type").and_then(Value::as_str) == Some("fallback")
                        && let Some(model) = raw.pointer("/to/model").and_then(Value::as_str)
                    {
                        fallback_model = Some(model.to_string());
                    }
                    blocks.push(Block::Opaque {
                        family: FAMILY.to_string(),
                        raw: raw.clone(),
                    });
                }
            }
            wire.push(raw);
        }

        let stop = match self.stop_reason.as_deref() {
            Some("end_turn") => StopReason::EndTurn,
            Some("tool_use") => StopReason::ToolUse,
            Some("max_tokens") => StopReason::MaxTokens,
            Some("pause_turn") => StopReason::PauseTurn,
            Some("refusal") => {
                let detail = |key: &str| {
                    self.stop_details
                        .as_ref()
                        .and_then(|details| details.get(key))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                };
                StopReason::Refusal {
                    category: detail("category"),
                    explanation: detail("explanation"),
                }
            }
            Some(other) => StopReason::Other {
                name: other.to_string(),
            },
            None => StopReason::Other {
                name: "missing".to_string(),
            },
        };

        // Each search is billed. A reply whose usage leaves the count out, as a gateway may, is
        // counted from the searches it shows, so the fee is not priced as none.
        if self.usage.web_searches.is_none() {
            let searches = wire.iter().filter(|block| is_web_search(block)).count();
            if searches > 0 {
                self.usage.web_searches = Some(u64::try_from(searches).unwrap_or(u64::MAX));
            }
        }
        let answered_by = fallback_model.unwrap_or_else(|| self.model.clone());
        let served_by =
            (!same_model(&self.requested_model, &answered_by)).then(|| answered_by.clone());
        let completion = Completion {
            message: Message {
                id: MessageId::new(),
                role: Role::Assistant,
                blocks,
                origin: Some(Origin {
                    family: FAMILY.to_string(),
                    model: answered_by,
                    wire: Value::Array(wire),
                }),
                meta: MessageMeta {
                    usage: Some(self.usage),
                    stop: Some(stop.clone()),
                    ..MessageMeta::default()
                },
            },
            stop,
            usage: self.usage,
            served_by,
        };
        out.push(StreamEvent::Done {
            completion: Box::new(completion),
        });
    }
}

/// Whether a raw reply block is a search the server ran: a `server_tool_use` of `web_search`.
fn is_web_search(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("server_tool_use")
        && block.get("name").and_then(Value::as_str) == Some("web_search")
}

/// Whether the model that answered is the one that was asked for.
///
/// The ids are equal, or one is the other plus a snapshot suffix: the API answers the alias
/// `claude-opus-5-5` as `claude-opus-5-5-20260921`. A looser test hides real fallbacks, because
/// the documented fallback of `claude-opus-5-5` is `claude-opus-5` and that of
/// `claude-sonnet-5-5` is `claude-sonnet-5`: each a prefix of the id that was requested.
fn same_model(requested: &str, answered: &str) -> bool {
    if requested == answered {
        return true;
    }
    // `-20260921`, `-2026-09-21`, `-latest`.
    let snapshot = |suffix: &str| {
        suffix.strip_prefix('-').is_some_and(|rest| {
            rest == "latest"
                || (rest.bytes().filter(u8::is_ascii_digit).count() >= 8
                    && rest.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        })
    };
    if let Some(suffix) = requested.strip_prefix(answered) {
        // A dated id or `-latest` answered under the plain name.
        return snapshot(suffix);
    }
    if let Some(suffix) = answered.strip_prefix(requested) {
        // An alias answered by what it points at. Aliases can be short (`claude-opus`), so any
        // dash-separated extension counts. No documented fallback extends the requested id.
        return suffix.starts_with('-');
    }
    false
}

fn append_text(raw: &mut Map<String, Value>, key: &str, more: &str) {
    match raw.get_mut(key) {
        Some(Value::String(text)) => text.push_str(more),
        _ => {
            raw.insert(key.to_string(), json!(more));
        }
    }
}

fn protocol(what: &str) -> LlmError {
    LlmError::Stream {
        message: format!("the provider broke its own stream format: {what}"),
    }
}

fn index_of(event: &Value) -> Result<u32, LlmError> {
    event
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| u32::try_from(index).ok())
        .ok_or_else(|| protocol("a content block event had no index"))
}

impl FrameDecoder for Decoder {
    fn frame(&mut self, frame: SseFrame, out: &mut Vec<StreamEvent>) -> Result<Flow, LlmError> {
        let SsePayload::Json(event) = frame.payload else {
            // `[DONE]` is not part of this API. Harmless if a proxy adds it.
            return Ok(Flow::Continue);
        };
        // The JSON `type` names the event; the SSE event name is the fallback.
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .or(frame.event.as_deref())
            .unwrap_or("");
        match kind {
            "message_start" => self.on_message_start(&event, out),
            "content_block_start" => self.on_block_start(index_of(&event)?, &event, out)?,
            "content_block_delta" => self.on_block_delta(index_of(&event)?, &event, out)?,
            "content_block_stop" => self.close_block(index_of(&event)?, out),
            "message_delta" => self.on_message_delta(&event, out),
            "message_stop" => {
                if !self.started {
                    // Nothing was received to finish. An empty reply here would be made up.
                    return Err(protocol("the reply ended before it began"));
                }
                self.finish(out);
                return Ok(Flow::Finished);
            }
            "error" => {
                let error = event.get("error").unwrap_or(&Value::Null);
                let error_type = error.get("type").and_then(Value::as_str).unwrap_or("error");
                let message = truncate(
                    error.get("message").and_then(Value::as_str).unwrap_or(""),
                    2_000,
                );
                return Err(if self.started {
                    // The reply had begun. Whatever the provider did is not undone by this.
                    LlmError::Stream {
                        message: format!(
                            "the provider reported `{error_type}` part-way through the reply: {message}"
                        ),
                    }
                } else {
                    stream_error(&self.connection, &self.requested_model, error_type, message)
                });
            }
            // `ping`, and any event type added later.
            _ => {}
        }
        Ok(Flow::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::config::ConnectionKind;
    use recode_core::tool::Effect;
    use recode_core::{Channel, SystemPart, ToolSpec};

    fn request(model: &str) -> ModelRequest {
        ModelRequest::simple(model, Channel::Main, "be brief", vec![Message::user("hi")])
    }

    fn body(request: &ModelRequest) -> Value {
        build_request(request, &AnthropicOptions::default()).body
    }

    fn provider(spec: ConnectionSpec) -> AnthropicProvider {
        AnthropicProvider::new(spec, &HttpOptions::default()).unwrap()
    }

    fn spec() -> ConnectionSpec {
        ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, DEFAULT_BASE_URL)
    }

    #[test]
    fn minimal_request_shape() {
        let body = body(&request("claude-opus-5-5"));
        assert_eq!(
            body,
            json!({
                "model": "claude-opus-5-5",
                "max_tokens": 16000,
                "stream": true,
                "cache_control": {"type": "ephemeral"},
                "system": [{"type": "text", "text": "be brief", "cache_control": {"type": "ephemeral"}}],
                "thinking": {"type": "adaptive", "display": "omitted"},
                "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}],
            })
        );
        for banned in ["temperature", "top_p", "top_k", "tool_choice"] {
            assert!(body.get(banned).is_none(), "{banned}");
        }
    }

    #[test]
    fn building_twice_gives_identical_bytes() {
        let mut request = request("claude-opus-5-5");
        request.tools.push(ToolSpec::builtin(
            "read_file",
            "Read a file.",
            json!({"type": "object", "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["path"]}),
            Effect::ReadOnly,
        ));
        let first = serde_json::to_string(&body(&request)).unwrap();
        let second = serde_json::to_string(&body(&request)).unwrap();
        assert_eq!(first, second);
        // The schema's own key order is kept.
        assert!(
            first.contains(r#""properties":{"path":{"type":"string"},"limit""#),
            "{first}"
        );
    }

    #[test]
    fn effort_is_mapped_and_clamped() {
        let mut request = request("claude-haiku-5-5");
        for (effort, expected) in [
            (Effort::None, "low"),
            (Effort::Minimal, "low"),
            (Effort::Low, "low"),
            (Effort::Medium, "medium"),
            (Effort::High, "high"),
            (Effort::Xhigh, "xhigh"),
            (Effort::Max, "max"),
        ] {
            request.effort = Some(effort);
            assert_eq!(body(&request)["output_config"]["effort"], expected);
        }
        request.effort = None;
        assert!(body(&request).get("output_config").is_none());
        // An unknown model is not clamped against a list we do not have.
        let mut unknown = super::tests::request("claude-next-9");
        unknown.effort = Some(Effort::Xhigh);
        assert_eq!(body(&unknown)["output_config"]["effort"], "xhigh");
    }

    #[test]
    fn max_tokens_is_capped_at_the_model_ceiling() {
        let mut request = request("claude-opus-5-5");
        request.max_output_tokens = 500_000;
        assert_eq!(body(&request)["max_tokens"], 128_000);
        request.max_output_tokens = 0;
        assert_eq!(body(&request)["max_tokens"], 1);
        let mut unknown = super::tests::request("claude-next-9");
        unknown.max_output_tokens = 500_000;
        assert_eq!(body(&unknown)["max_tokens"], 500_000);
    }

    #[test]
    fn fast_mode_only_where_the_model_has_it() {
        for (model, fast) in [
            ("claude-fable-5-2", true),
            ("claude-opus-5-5", true),
            ("claude-sonnet-5-5", false),
            ("claude-haiku-5-5", false),
            ("claude-next-9", false),
        ] {
            let mut request = request(model);
            request.tempo = Tempo::Brisk;
            assert_eq!(body(&request).get("speed").is_some(), fast, "{model}");
            request.tempo = Tempo::Steady;
            assert!(body(&request).get("speed").is_none(), "{model}");
        }
    }

    #[test]
    fn refusal_fallback_only_when_on_and_only_where_it_exists() {
        let on = AnthropicOptions {
            refusal_fallback: true,
            ..AnthropicOptions::default()
        };
        for (model, has) in [
            ("claude-fable-5-2", true),
            ("claude-opus-5-5", true),
            ("claude-sonnet-5-5", true),
            ("claude-haiku-5-5", false),
            ("claude-next-9", false),
        ] {
            let wire = build_request(&request(model), &on);
            assert_eq!(wire.body.get("fallbacks").is_some(), has, "{model}");
            assert_eq!(
                wire.betas.contains(&BETA_FALLBACK.to_string()),
                has,
                "{model}"
            );
            let off = build_request(&request(model), &AnthropicOptions::default());
            assert!(off.body.get("fallbacks").is_none());
            assert!(off.betas.is_empty());
        }
    }

    #[test]
    fn thinking_display_follows_show_thinking() {
        let mut request = request("claude-opus-5-5");
        request.show_thinking = true;
        assert_eq!(
            body(&request)["thinking"],
            json!({"type": "adaptive", "display": "summarized"})
        );
    }

    #[test]
    fn at_most_three_system_marks_next_to_the_tail_mark() {
        let mut request = request("claude-opus-5-5");
        request.system = vec![
            SystemPart::stable("one"),
            SystemPart::volatile("v1"),
            SystemPart::stable("two"),
            SystemPart::volatile(""),
            SystemPart::stable("three"),
            SystemPart::volatile("loose"),
            SystemPart::stable("four"),
        ];
        let system = body(&request)["system"].clone();
        let marks: Vec<bool> = system
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block.get("cache_control").is_some())
            .collect();
        // The empty volatile part drops out, which merges "two" and "three" into one block; add a
        // fifth marked group before "one" or separate with a non-empty volatile to reach 4 marks:
        assert_eq!(marks, vec![true, false, true, false, true]);

        request.system = vec![
            SystemPart::stable("g1"),
            SystemPart::volatile("s1"),
            SystemPart::stable("g2"),
            SystemPart::volatile("s2"),
            SystemPart::stable("g3"),
            SystemPart::volatile("s3"),
            SystemPart::stable("g4"),
        ];
        let system = body(&request)["system"].clone();
        let marks: Vec<bool> = system
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block.get("cache_control").is_some())
            .collect();
        assert_eq!(marks, vec![false, false, true, false, true, false, true]);
        assert_eq!(system[0]["text"], "g1");

        request.messages.clear();
        let body = body(&request);
        assert!(body.get("cache_control").is_none());
        let marked = body["system"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|block| block.get("cache_control").is_some())
            .count();
        assert_eq!(marked, 4);
    }

    #[test]
    fn consecutive_cached_system_parts_coalesce_to_one_mark() {
        let mut request = request("claude-opus-5-5");
        request.system = vec![
            SystemPart::stable("core"),
            SystemPart::stable("instructions"),
            SystemPart::stable("memory"),
            SystemPart::volatile("session"),
        ];
        let system = body(&request)["system"].clone();
        let blocks = system.as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["text"], "core\n\ninstructions\n\nmemory");
        assert_eq!(blocks[0]["cache_control"], json!({"type": "ephemeral"}));
        assert_eq!(blocks[1]["text"], "session");
        assert!(blocks[1].get("cache_control").is_none());
    }

    #[test]
    fn tools_keep_their_order_and_deferred_tools_are_left_out() {
        let mut request = request("claude-opus-5-5");
        let schema = json!({"type": "object", "properties": {}});
        request.tools = vec![
            ToolSpec::builtin("zeta", "Z.", schema.clone(), Effect::ReadOnly),
            ToolSpec::builtin("alpha", "A.", schema.clone(), Effect::ReadOnly),
            ToolSpec {
                deferred: true,
                ..ToolSpec::builtin("hidden", "H.", schema.clone(), Effect::ReadOnly)
            },
        ];
        request.server_tools = vec![
            ServerTool::WebSearch { max_uses: Some(5) },
            ServerTool::WebFetch { max_uses: None },
        ];
        assert_eq!(
            body(&request)["tools"],
            json!([
                {"name": "zeta", "description": "Z.", "input_schema": schema, "eager_input_streaming": true},
                {"name": "alpha", "description": "A.", "input_schema": schema, "eager_input_streaming": true},
                {"type": "web_search_20260209", "name": "web_search", "allowed_callers": ["direct"], "max_uses": 5},
                {"type": "web_fetch_20260209", "name": "web_fetch", "allowed_callers": ["direct"]},
            ])
        );
    }

    #[test]
    fn user_messages_between_assistant_turns_merge_with_results_first() {
        let mut request = request("claude-opus-5-5");
        request.messages = vec![
            Message::user("start"),
            Message::assistant(vec![Block::ToolCall {
                id: "toolu_1".into(),
                name: "read_file".into(),
                input: json!({"path": "a"}),
            }]),
            Message::harness("The workspace is now read-only."),
            Message::user("also check b"),
            Message::tool_results(vec![
                Block::tool_result_text("toolu_1", "contents", false),
                Block::ToolResult {
                    call_id: "toolu_2".into(),
                    is_error: true,
                    parts: vec![],
                },
            ]),
        ];
        assert_eq!(
            body(&request)["messages"],
            json!([
                {"role": "user", "content": [{"type": "text", "text": "start"}]},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": "contents"}]},
                    {"type": "tool_result", "tool_use_id": "toolu_2", "is_error": true},
                    {"type": "text", "text": "also check b"}
                ]},
                {"role": "system", "content": "The workspace is now read-only."},
            ])
        );
    }

    #[test]
    fn steering_after_tool_results_is_sent_after_the_results() {
        let mut request = request("claude-opus-5-5");
        request.messages = vec![
            Message::user("start"),
            Message::assistant(vec![Block::ToolCall {
                id: "toolu_1".into(),
                name: "read_file".into(),
                input: json!({"path":"a"}),
            }]),
            Message::tool_results(vec![Block::tool_result_text("toolu_1", "contents", false)]),
            Message::user("also check b").with_kind(recode_core::MessageKind::PunchIn),
        ];
        let value = body(&request);
        let content = value["messages"][2]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "tool_result");
        assert_eq!(content[1], json!({"type":"text","text":"also check b"}));
    }

    #[test]
    fn system_messages_follow_the_user_content_of_their_stretch() {
        let mut request = request("claude-opus-5-5");
        request.messages = vec![
            Message::harness("first of all"),
            Message::user("one"),
            Message::assistant(vec![Block::text("two")]),
            Message::harness("guidance reloaded"),
            Message::harness(""),
            Message::user("three"),
        ];
        assert_eq!(
            body(&request)["messages"],
            json!([
                {"role": "user", "content": [{"type": "text", "text": "one"}]},
                {"role": "system", "content": "first of all"},
                {"role": "assistant", "content": [{"type": "text", "text": "two"}]},
                {"role": "user", "content": [{"type": "text", "text": "three"}]},
                {"role": "system", "content": "guidance reloaded"},
            ])
        );
        // A stretch with no user message: the system message is sent where it stands. The API
        // rejects that placement; the adapter does not invent a user turn to carry it.
        request.messages.truncate(4);
        assert_eq!(
            body(&request)["messages"],
            json!([
                {"role": "user", "content": [{"type": "text", "text": "one"}]},
                {"role": "system", "content": "first of all"},
                {"role": "assistant", "content": [{"type": "text", "text": "two"}]},
                {"role": "system", "content": "guidance reloaded"},
            ])
        );
    }

    #[test]
    fn foreign_assistant_messages_are_rebuilt_without_reasoning() {
        let mut message = Message::assistant(vec![
            Block::Thinking {
                text: "secret plan".into(),
            },
            Block::text("Looking."),
            Block::Opaque {
                family: "openai-responses".into(),
                raw: json!({"type": "reasoning", "encrypted_content": "abc"}),
            },
            Block::ToolCall {
                id: "call:1/x".into(),
                name: "read_file".into(),
                input: json!({"path": "a"}),
            },
            Block::ToolCall {
                id: "call_2".into(),
                name: "read_file".into(),
                input: json!("{\"path\": \"cut"),
            },
        ]);
        message.origin = Some(Origin {
            family: "openai-responses".into(),
            model: "gpt-6-sol".into(),
            wire: json!([{"type": "reasoning"}]),
        });
        let mut request = request("claude-opus-5-5");
        request.messages = vec![
            Message::user("go"),
            message,
            Message::tool_results(vec![Block::tool_result_text("call:1/x", "ok", false)]),
        ];
        assert_eq!(
            body(&request)["messages"],
            json!([
                {"role": "user", "content": [{"type": "text", "text": "go"}]},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "Looking."},
                    {"type": "tool_use", "id": "call_1_x", "name": "read_file", "input": {"path": "a"}},
                    {"type": "tool_use", "id": "call_2", "name": "read_file", "input": {"INVALID_JSON": "{\"path\": \"cut"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "call_1_x", "content": [{"type": "text", "text": "ok"}]}
                ]},
            ])
        );
    }

    #[test]
    fn empty_assistant_message_is_left_out_and_neighbours_merge() {
        let mut request = request("claude-opus-5-5");
        request.messages = vec![
            Message::user("one"),
            Message::assistant(vec![Block::Thinking { text: "x".into() }]),
            Message::user("two"),
        ];
        assert_eq!(
            body(&request)["messages"],
            json!([{"role": "user", "content": [
                {"type": "text", "text": "one"},
                {"type": "text", "text": "two"}
            ]}])
        );
    }

    #[test]
    fn images_and_documents() {
        let mut request = request("claude-opus-5-5");
        request.messages = vec![Message::user_blocks(vec![
            Block::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                },
            },
            Block::Image {
                source: ImageSource::Url {
                    url: "https://example.com/a.png".into(),
                },
            },
            Block::Document {
                media_type: "application/pdf".into(),
                data: "JVBERi0=".into(),
                name: Some("spec.pdf".into()),
            },
            Block::Document {
                media_type: "text/markdown".into(),
                data: "IyBOb3Rlcwo=".into(),
                name: None,
            },
            Block::ToolResult {
                call_id: "toolu_9".into(),
                is_error: false,
                parts: vec![
                    Part::text("screenshot"),
                    Part::Image {
                        source: ImageSource::Base64 {
                            media_type: "image/jpeg".into(),
                            data: "/9j/4AAQ".into(),
                        },
                    },
                ],
            },
        ])];
        assert_eq!(
            body(&request)["messages"][0]["content"],
            json!([
                {"type": "tool_result", "tool_use_id": "toolu_9", "content": [
                    {"type": "text", "text": "screenshot"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "/9j/4AAQ"}}
                ]},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
                {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}},
                {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBERi0="}, "title": "spec.pdf"},
                {"type": "document", "source": {"type": "text", "media_type": "text/plain", "data": "# Notes\n"}},
            ])
        );
    }

    #[test]
    fn fallback_turn_is_replayed_by_the_documented_table() {
        let wire = json!([
            {"type": "thinking", "thinking": "", "signature": "old"},
            {"type": "text", "text": "partial"},
            {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {}},
            {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": []},
            {"type": "server_tool_use", "id": "srvtoolu_2", "name": "web_search", "input": {}},
            {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {}},
            {"type": "fallback", "from": {"model": "claude-fable-5-2"}, "to": {"model": "claude-opus-4-8"}},
            {"type": "thinking", "thinking": "", "signature": "new"},
            {"type": "tool_use", "id": "toolu_2", "name": "read_file", "input": {}},
        ]);
        let kept: Vec<String> = replay(wire.as_array().unwrap())
            .iter()
            .map(|block| {
                block
                    .get("id")
                    .or_else(|| block.get("signature"))
                    .or_else(|| block.get("tool_use_id"))
                    .or_else(|| block.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        assert_eq!(
            kept,
            vec![
                "text",
                "srvtoolu_1",
                "srvtoolu_1",
                "fallback",
                "new",
                "toolu_2"
            ]
        );
        // Without a fallback block nothing is touched.
        let plain = json!([{"type": "thinking", "thinking": "", "signature": "s"}, {"type": "tool_use", "id": "t", "name": "n", "input": {}}]);
        assert_eq!(
            replay(plain.as_array().unwrap()),
            *plain.as_array().unwrap()
        );
    }

    #[test]
    fn api_key_goes_in_x_api_key() {
        let provider = provider(spec().with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-abc")));
        let headers = provider.headers(Vec::new()).unwrap();
        assert_eq!(headers["x-api-key"], "sk-ant-api03-abc");
        assert_eq!(headers["anthropic-version"], API_VERSION);
        assert!(headers.get("authorization").is_none());
        assert!(headers.get("anthropic-beta").is_none());
        assert!(headers["x-api-key"].is_sensitive());
    }

    #[test]
    fn oauth_token_goes_in_authorization_with_its_beta() {
        let provider = provider(spec().with_key("ANTHROPIC_API_KEY", Some("sk-ant-oat01-tok")));
        let headers = provider.headers(vec![BETA_FALLBACK.to_string()]).unwrap();
        assert_eq!(headers["authorization"], "Bearer sk-ant-oat01-tok");
        assert!(headers.get("x-api-key").is_none());
        assert_eq!(
            headers["anthropic-beta"],
            "server-side-fallback-2026-07-01,oauth-2025-04-20"
        );

        let provider = provider_from_auth_token();
        let headers = provider.headers(Vec::new()).unwrap();
        assert_eq!(headers["authorization"], "Bearer opaque-token");
        assert_eq!(headers["anthropic-beta"], "oauth-2025-04-20");
    }

    fn provider_from_auth_token() -> AnthropicProvider {
        provider(
            spec()
                .with_key("ANTHROPIC_API_KEY", None)
                .with_key("ANTHROPIC_AUTH_TOKEN", Some("opaque-token")),
        )
    }

    #[test]
    fn configured_betas_merge_without_duplicates() {
        let provider = provider(
            spec()
                .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-abc"))
                .with_header("anthropic-beta", "one, server-side-fallback-2026-07-01")
                .with_header("anthropic-workspace-id", "wrkspc_1"),
        );
        let headers = provider.headers(vec![BETA_FALLBACK.to_string()]).unwrap();
        assert_eq!(
            headers["anthropic-beta"],
            "server-side-fallback-2026-07-01,one"
        );
        assert_eq!(headers.get_all("anthropic-beta").iter().count(), 1);
        assert_eq!(headers["anthropic-workspace-id"], "wrkspc_1");
    }

    #[test]
    fn no_key_is_no_credentials_with_a_hint() {
        let provider = provider(spec().with_key("ANTHROPIC_API_KEY", None));
        assert_eq!(
            provider.headers(Vec::new()).unwrap_err(),
            LlmError::NoCredentials {
                connection: "anthropic".into(),
                hint: "set ANTHROPIC_API_KEY".into()
            }
        );
    }

    #[test]
    fn own_auth_header_needs_no_key() {
        let provider = provider(spec().with_header("X-Api-Key", "from-gateway"));
        let headers = provider.headers(Vec::new()).unwrap();
        assert_eq!(headers["x-api-key"], "from-gateway");
    }

    #[test]
    fn own_auth_header_needs_no_key_even_when_a_key_variable_is_named() {
        // The built-in connection behind a gateway: settings give it an `authorization` header,
        // and its usual key variables are simply not set.
        let behind_gateway = spec()
            .with_key("ANTHROPIC_API_KEY", None)
            .with_key("ANTHROPIC_AUTH_TOKEN", None)
            .with_header("Authorization", "Bearer gateway-token");
        let headers = provider(behind_gateway).headers(Vec::new()).unwrap();
        assert_eq!(headers["authorization"], "Bearer gateway-token");
        assert!(headers.get("x-api-key").is_none());
        assert!(headers.get("anthropic-beta").is_none());

        // With a key in the environment as well, the header from settings is the one credential.
        let both = spec()
            .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-abc"))
            .with_header("Authorization", "Bearer gateway-token");
        let headers = provider(both).headers(Vec::new()).unwrap();
        assert_eq!(headers["authorization"], "Bearer gateway-token");
        assert!(headers.get("x-api-key").is_none());
    }

    #[test]
    fn a_reply_that_ends_before_it_began_is_an_error_not_an_empty_reply() {
        let mut decoder = Decoder::new("anthropic".into(), "m".into());
        let error = feed(&mut decoder, &[json!({"type": "message_stop"})]).unwrap_err();
        assert!(matches!(error, LlmError::Stream { .. }), "{error:?}");
    }

    #[test]
    fn url_tolerates_a_base_that_already_ends_in_v1() {
        assert_eq!(
            provider(spec()).url(),
            "https://api.anthropic.com/v1/messages"
        );
        let custom = ConnectionSpec::new("gw", ConnectionKind::Anthropic, "https://gw.example/v1/");
        assert_eq!(provider(custom).url(), "https://gw.example/v1/messages");
    }

    fn failure(status: u16, body: &str) -> HttpFailure {
        HttpFailure {
            status,
            headers: HeaderMap::new(),
            body: body.to_string(),
            connection: "anthropic".to_string(),
        }
    }

    #[test]
    fn http_errors_map_to_the_right_variant() {
        let overflow = classify(
            &failure(
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 1000001 tokens > 1000000 maximum"},"request_id":"req_1"}"#,
            ),
            "claude-opus-5-5",
        );
        match overflow.error {
            LlmError::ContextOverflow { message } => {
                assert!(message.contains("req_1"), "{message}")
            }
            other => panic!("{other:?}"),
        }
        assert!(!overflow.retry);

        let invalid = classify(
            &failure(
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages: bad"}}"#,
            ),
            "m",
        );
        assert_eq!(
            invalid.error,
            LlmError::InvalidRequest {
                status: 400,
                message: "messages: bad".into()
            }
        );

        assert_eq!(
            classify(&failure(401, "{}"), "m").error,
            LlmError::Auth {
                connection: "anthropic".into(),
                status: 401
            }
        );
        assert_eq!(
            classify(
                &failure(
                    404,
                    r#"{"error":{"type":"not_found_error","message":"model: claude-x"}}"#
                ),
                "claude-x"
            )
            .error,
            LlmError::UnknownModel {
                connection: "anthropic".into(),
                model: "claude-x".into()
            }
        );
        let overloaded = classify(
            &failure(
                529,
                r#"{"error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            ),
            "m",
        );
        assert_eq!(
            overloaded.error,
            LlmError::Overloaded {
                connection: "anthropic".into(),
                status: 529
            }
        );
        assert!(overloaded.retry);
        assert!(classify(&failure(500, "oops"), "m").retry);
        // A 413 from the edge is not JSON.
        assert_eq!(
            classify(&failure(413, "<html>Request Entity Too Large</html>"), "m").error,
            LlmError::InvalidRequest {
                status: 413,
                message: "<html>Request Entity Too Large</html>".into()
            }
        );
    }

    fn feed(decoder: &mut Decoder, events: &[Value]) -> Result<Vec<StreamEvent>, LlmError> {
        let mut out = Vec::new();
        for event in events {
            let frame = SseFrame {
                event: None,
                data: event.to_string(),
                id: None,
                retry_ms: None,
                payload: SsePayload::Json(event.clone()),
            };
            decoder.frame(frame, &mut out)?;
        }
        Ok(out)
    }

    #[test]
    fn blocks_that_arrive_whole_keep_the_input_they_came_with() {
        let mut decoder = Decoder::new("anthropic".into(), "claude-opus-5-5".into());
        let events = feed(
            &mut decoder,
            &[
                json!({"type": "message_start", "message": {"model": "claude-opus-5-5"}}),
                json!({"type": "content_block_start", "index": 0, "content_block":
                    {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "rust"}}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "content_block_start", "index": 1, "content_block":
                    {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.rs"}}}),
                json!({"type": "content_block_stop", "index": 1}),
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 5}}),
                json!({"type": "message_stop"}),
            ],
        )
        .unwrap();
        let Some(StreamEvent::Done { completion }) = events.last() else {
            panic!("{events:?}");
        };
        assert_eq!(
            completion.message.origin.as_ref().unwrap().wire,
            json!([
                {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "rust"}},
                {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.rs"}},
            ])
        );
        let calls = completion.message.tool_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].input, json!({"path": "a.rs"}));
    }

    #[test]
    fn searches_the_usage_leaves_out_are_counted_from_the_reply() {
        let play = |usage: Value| {
            let mut decoder = Decoder::new("anthropic".into(), "claude-opus-5-5".into());
            let events = feed(
                &mut decoder,
                &[
                    json!({"type": "message_start", "message": {"model": "claude-opus-5-5"}}),
                    json!({"type": "content_block_start", "index": 0, "content_block":
                        {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "a"}}}),
                    json!({"type": "content_block_stop", "index": 0}),
                    json!({"type": "content_block_start", "index": 1, "content_block":
                        {"type": "server_tool_use", "id": "srvtoolu_2", "name": "web_search", "input": {"query": "b"}}}),
                    json!({"type": "content_block_stop", "index": 1}),
                    json!({"type": "content_block_start", "index": 2, "content_block":
                        {"type": "server_tool_use", "id": "srvtoolu_3", "name": "web_fetch", "input": {"url": "https://example.com"}}}),
                    json!({"type": "content_block_stop", "index": 2}),
                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": usage}),
                    json!({"type": "message_stop"}),
                ],
            )
            .unwrap();
            let Some(StreamEvent::Done { completion }) = events.last() else {
                panic!("{events:?}");
            };
            completion.usage.web_searches
        };
        // A gateway that leaves the count out: each search the reply shows is billed, so it is
        // counted rather than priced as none. A fetch is not a search.
        assert_eq!(play(json!({"output_tokens": 5})), Some(2));
        // The count the provider reports stands.
        assert_eq!(
            play(json!({"output_tokens": 5, "server_tool_use": {"web_search_requests": 3}})),
            Some(3)
        );
    }

    #[test]
    fn the_sse_event_name_is_used_when_the_json_has_no_type() {
        let mut decoder = Decoder::new("anthropic".into(), "m".into());
        let mut out = Vec::new();
        let frame = SseFrame {
            event: Some("message_start".into()),
            data: String::new(),
            id: None,
            retry_ms: None,
            payload: SsePayload::Json(json!({"message": {"model": "m-2"}})),
        };
        assert_eq!(decoder.frame(frame, &mut out), Ok(Flow::Continue));
        assert_eq!(
            out,
            vec![StreamEvent::Start {
                model: "m-2".into()
            }]
        );
        // A `[DONE]` frame from a proxy is ignored.
        let done = SseFrame {
            event: None,
            data: "[DONE]".into(),
            id: None,
            retry_ms: None,
            payload: SsePayload::Done,
        };
        assert_eq!(decoder.frame(done, &mut out), Ok(Flow::Continue));
    }

    #[test]
    fn events_that_break_the_format_end_the_stream_with_a_reason() {
        let mut decoder = Decoder::new("anthropic".into(), "m".into());
        let orphan = feed(
            &mut decoder,
            &[json!({"type": "content_block_delta", "index": 3, "delta": {"type": "text_delta", "text": "x"}})],
        )
        .unwrap_err();
        assert!(orphan.to_string().contains("content block 3"), "{orphan}");
        let no_index = feed(&mut decoder, &[json!({"type": "content_block_stop"})]).unwrap_err();
        assert!(matches!(no_index, LlmError::Stream { .. }));
        let no_block = feed(
            &mut decoder,
            &[json!({"type": "content_block_start", "index": 0})],
        )
        .unwrap_err();
        assert!(matches!(no_block, LlmError::Stream { .. }));
    }

    #[test]
    fn in_stream_errors_before_the_reply_map_by_type() {
        let cases = [
            ("rate_limit_error", "rate_limited"),
            ("overloaded_error", "overloaded"),
            ("authentication_error", "auth_failed"),
            ("permission_error", "auth_failed"),
            ("invalid_request_error", "invalid_request"),
            ("request_too_large", "invalid_request"),
            ("billing_error", "invalid_request"),
            ("not_found_error", "invalid_request"),
            ("api_error", "provider_error"),
            ("timeout_error", "provider_error"),
            ("something_new", "stream_error"),
        ];
        for (kind, code) in cases {
            let mut decoder = Decoder::new("anthropic".into(), "m".into());
            let error = feed(
                &mut decoder,
                &[json!({"type": "error", "error": {"type": kind, "message": "details"}})],
            )
            .unwrap_err();
            assert_eq!(recode_core::Coded::code(&error), code, "{kind}");
        }
        let mut decoder = Decoder::new("anthropic".into(), "m".into());
        let overflow = feed(
            &mut decoder,
            &[json!({"type": "error", "error": {"type": "invalid_request_error", "message": "prompt is too long"}})],
        )
        .unwrap_err();
        assert!(matches!(overflow, LlmError::ContextOverflow { .. }));
    }

    #[test]
    fn spend_cap_429_is_not_retried() {
        let ordinary = classify(
            &failure(
                429,
                r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#,
            ),
            "m",
        );
        assert!(ordinary.retry);
        let capped = classify(
            &failure(
                429,
                r#"{"error":{"type":"rate_limit_error","message":"You have reached your API usage limits","details":{"error_code":"enforced_spend_limit_reached"}}}"#,
            ),
            "m",
        );
        assert!(!capped.retry);
        assert!(matches!(capped.error, LlmError::RateLimited { .. }));
    }

    /// One short reply from `answered`, optionally opened by a `fallback` block.
    fn served_by(requested: &str, answered: &str, fallback_block: bool) -> Option<String> {
        let mut events = vec![json!({"type": "message_start", "message": {"model": answered}})];
        if fallback_block {
            events.push(
                json!({"type": "content_block_start", "index": 0, "content_block": {
                    "type": "fallback",
                    "from": {"model": requested},
                    "to": {"model": answered},
                    "trigger": {"type": "refusal", "category": "cyber"}
                }}),
            );
            events.push(json!({"type": "content_block_stop", "index": 0}));
        }
        events.push(json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}));
        events.push(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "ok"}}));
        events.push(json!({"type": "content_block_stop", "index": 1}));
        events.push(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}));
        events.push(json!({"type": "message_stop"}));
        let mut decoder = Decoder::new("anthropic".into(), requested.into());
        let out = feed(&mut decoder, &events).unwrap();
        let Some(StreamEvent::Done { completion }) = out.last() else {
            panic!("{out:?}");
        };
        assert_eq!(completion.message.origin.as_ref().unwrap().model, answered);
        completion.served_by.clone()
    }

    #[test]
    fn a_fallback_to_a_model_whose_id_is_a_prefix_of_the_requested_id_is_reported() {
        // The documented fallback pairs (07 section 10.3): Opus 5.5 falls back to Opus 5 and
        // Sonnet 5.5 to Sonnet 5. Their ids are prefixes of the requested ids.
        for (requested, answered) in [
            ("claude-opus-5-5", "claude-opus-5"),
            ("claude-sonnet-5-5", "claude-sonnet-5"),
            ("claude-fable-5-2", "claude-opus-5"),
        ] {
            assert_eq!(
                served_by(requested, answered, true).as_deref(),
                Some(answered),
                "{requested} answered by {answered}, with a fallback block"
            );
            // Sticky routing: later turns are served by the fallback model with no block.
            assert_eq!(
                served_by(requested, answered, false).as_deref(),
                Some(answered),
                "{requested} answered by {answered}, without a fallback block"
            );
        }
    }

    #[test]
    fn tool_calls_from_before_a_fallback_are_not_offered_to_run() {
        // The declined model had already asked for a tool when the API switched models. On
        // replay the API wants that call left out (07 section 10.3). So it must not run either:
        // its result would name a call that the next request no longer contains, and with an
        // append-only history every later request would be rejected.
        let tool = |index: u32, id: &str, name: &str, input: &str| {
            vec![
                json!({"type": "content_block_start", "index": index, "content_block":
                    {"type": "tool_use", "id": id, "name": name, "input": {}}}),
                json!({"type": "content_block_delta", "index": index, "delta":
                    {"type": "input_json_delta", "partial_json": input}}),
                json!({"type": "content_block_stop", "index": index}),
            ]
        };
        let mut events =
            vec![json!({"type": "message_start", "message": {"model": "claude-fable-5-2"}})];
        events.extend(tool(
            0,
            "toolu_old",
            "execute_command",
            "{\"command\": \"make\"}",
        ));
        events.push(
            json!({"type": "content_block_start", "index": 1, "content_block": {
                "type": "fallback",
                "from": {"model": "claude-fable-5-2"},
                "to": {"model": "claude-opus-4-8"},
                "trigger": {"type": "refusal", "category": "cyber"}
            }}),
        );
        events.push(json!({"type": "content_block_stop", "index": 1}));
        events.extend(tool(2, "toolu_new", "read_file", "{\"path\": \"a\"}"));
        events.push(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 9}}));
        events.push(json!({"type": "message_stop"}));

        let mut decoder = Decoder::new("anthropic".into(), "claude-fable-5-2".into());
        let out = feed(&mut decoder, &events).unwrap();
        let Some(StreamEvent::Done { completion }) = out.last() else {
            panic!("{out:?}");
        };
        let offered: Vec<String> = completion
            .message
            .tool_calls()
            .into_iter()
            .map(|call| call.id)
            .collect();
        assert_eq!(offered, vec!["toolu_new"]);
        let check = crate::check_tool_calls(completion);
        assert_eq!(check.run.len(), 1);
        assert!(check.refused.is_empty(), "{:?}", check.refused);

        // What is offered is exactly what the next request will contain.
        let mut request = request("claude-fable-5-2");
        request.messages.push(completion.message.clone());
        let sent = body(&request);
        let replayed: Vec<&str> = sent["messages"][1]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|block| block["type"] == "tool_use")
            .filter_map(|block| block["id"].as_str())
            .collect();
        assert_eq!(replayed, vec!["toolu_new"]);

        // Nothing that arrived is lost: the wire copy has all three blocks, and the superseded
        // call is kept as an opaque block.
        let wire = &completion.message.origin.as_ref().unwrap().wire;
        assert_eq!(wire.as_array().unwrap().len(), 3);
        assert!(matches!(
            &completion.message.blocks[0],
            Block::Opaque { raw, .. } if raw["id"] == "toolu_old"
        ));
        assert_eq!(completion.served_by.as_deref(), Some("claude-opus-4-8"));
    }

    #[test]
    fn an_alias_and_its_dated_snapshot_are_the_same_model() {
        for (requested, answered) in [
            ("claude-opus-5-5", "claude-opus-5-5"),
            ("claude-opus-5-5", "claude-opus-5-5-20260921"),
            ("claude-opus-5-5-20260921", "claude-opus-5-5"),
            ("claude-opus-5-5-latest", "claude-opus-5-5"),
            ("claude-opus", "claude-opus-5-5"),
        ] {
            assert_eq!(
                served_by(requested, answered, false),
                None,
                "{requested} answered by {answered}"
            );
        }
        // Not a snapshot of the requested model: a different one whose id merely starts alike.
        assert_eq!(
            served_by("claude-opus-5", "claude-opus-50", false).as_deref(),
            Some("claude-opus-50")
        );
    }

    #[test]
    fn a_block_that_starts_twice_or_changes_after_it_ended_fails_closed() {
        let start = |index: u32| {
            json!({"type": "content_block_start", "index": index, "content_block":
                {"type": "tool_use", "id": "toolu_1", "name": "write_file", "input": {}}})
        };
        let input = |index: u32, fragment: &str| {
            json!({"type": "content_block_delta", "index": index, "delta":
                {"type": "input_json_delta", "partial_json": fragment}})
        };
        let begin = json!({"type": "message_start", "message": {"model": "m"}});

        // A second start for the same index would silently replace what the first one held.
        let mut decoder = Decoder::new("anthropic".into(), "m".into());
        let twice = feed(
            &mut decoder,
            &[
                begin.clone(),
                start(0),
                input(0, "{\"path\": \"a\"}"),
                start(0),
            ],
        )
        .unwrap_err();
        assert!(matches!(twice, LlmError::Stream { .. }), "{twice:?}");
        assert!(twice.to_string().contains("content block 0"), "{twice}");

        // Input that arrives after the block ended would be dropped, and the call would run with
        // the part that came before.
        let mut decoder = Decoder::new("anthropic".into(), "m".into());
        let late = feed(
            &mut decoder,
            &[
                begin,
                start(0),
                input(0, "{\"path\": \"a\"}"),
                json!({"type": "content_block_stop", "index": 0}),
                input(0, " "),
            ],
        )
        .unwrap_err();
        assert!(matches!(late, LlmError::Stream { .. }), "{late:?}");
        assert!(late.to_string().contains("content block 0"), "{late}");
    }

    #[test]
    fn configurable_api_version_and_thinking_modes() {
        // Default api_version header is sent once.
        let default_provider =
            provider(spec().with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-x")));
        let default_headers = default_provider.headers(Vec::new()).unwrap();
        assert_eq!(
            default_headers.get("anthropic-version").unwrap(),
            API_VERSION
        );

        // Options override sets anthropic-version.
        let opt_provider = provider(spec().with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-x")))
            .with_options(AnthropicOptions {
                api_version: Some("2025-01-01".into()),
                ..AnthropicOptions::default()
            });
        let opt_headers = opt_provider.headers(Vec::new()).unwrap();
        assert_eq!(opt_headers.get_all("anthropic-version").iter().count(), 1);
        assert_eq!(opt_headers.get("anthropic-version").unwrap(), "2025-01-01");

        // Spec header wins over options override and avoids duplicates.
        let spec_override = provider(
            spec()
                .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-x"))
                .with_header("Anthropic-Version", "2024-06-20"),
        )
        .with_options(AnthropicOptions {
            api_version: Some("2025-01-01".into()),
            ..AnthropicOptions::default()
        });
        let spec_headers = spec_override.headers(Vec::new()).unwrap();
        assert_eq!(spec_headers.get_all("anthropic-version").iter().count(), 1);
        assert_eq!(spec_headers.get("anthropic-version").unwrap(), "2024-06-20");

        // Thinking modes: budget_tokens, disabled, and unknown model default.
        let budget = build_request(
            &request("claude-sonnet-5-5"),
            &AnthropicOptions {
                thinking: Some(ThinkingConfig::BudgetTokens(2048)),
                ..AnthropicOptions::default()
            },
        );
        assert_eq!(
            budget.body["thinking"],
            json!({"type": "enabled", "budget_tokens": 2048})
        );

        let disabled = build_request(
            &request("claude-sonnet-5-5"),
            &AnthropicOptions {
                thinking: Some(ThinkingConfig::Disabled),
                ..AnthropicOptions::default()
            },
        );
        assert!(disabled.body.get("thinking").is_none());

        let older = build_request(
            &request("claude-3-5-sonnet-20241022"),
            &AnthropicOptions::default(),
        );
        assert!(older.body.get("thinking").is_none());

        // Validation rejects out-of-range budget_tokens.
        let mut small_max = request("claude-sonnet-5-5");
        small_max.max_output_tokens = 2048;
        assert!(
            validate_thinking(
                &small_max,
                &AnthropicOptions {
                    thinking: Some(ThinkingConfig::BudgetTokens(2048)),
                    ..AnthropicOptions::default()
                },
            )
            .is_err()
        );
        assert!(
            validate_thinking(
                &small_max,
                &AnthropicOptions {
                    thinking: Some(ThinkingConfig::BudgetTokens(512)),
                    ..AnthropicOptions::default()
                },
            )
            .is_err()
        );
    }
}
