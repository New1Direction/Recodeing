//! Google Gemini (`streamGenerateContent?alt=sse`), family `gemini`.

use crate::caps;
use crate::conn::ConnectionSpec;
use crate::counts;
use crate::http::{
    Flow, FrameDecoder, HttpOptions, Transport, classify_generic, decode_sse, set_extra_headers,
    set_header,
};
use crate::json::ToolInput;
use crate::sse::{SseFrame, SsePayload};
use async_trait::async_trait;
use bytes::Bytes;
use recode_core::{
    Block, CancellationToken, Completion, Effort, EventStream, ImageSource, LlmError, Message,
    ModelCaps, ModelRequest, Origin, Part, Provider, Role, StopReason, StreamEvent, Usage,
};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::collections::HashMap;

/// The wire family name.
pub const FAMILY: &str = "gemini";

/// A connection to the Gemini API.
#[derive(Debug)]
pub struct GeminiProvider {
    spec: ConnectionSpec,
    transport: Transport,
}

impl GeminiProvider {
    /// Build the adapter. Makes no request and does not need a key yet.
    pub fn new(spec: ConnectionSpec, http: &HttpOptions) -> Result<Self, LlmError> {
        let transport = Transport::new(&spec.name, &spec.base_url, http)?;
        Ok(Self { spec, transport })
    }

    /// The connection this adapter was built for.
    pub fn spec(&self) -> &ConnectionSpec {
        &self.spec
    }

    /// The transport requests will go through.
    pub fn transport(&self) -> &Transport {
        &self.transport
    }
}

fn invalid_reply(what: &str) -> LlmError {
    LlmError::Stream {
        message: format!("Gemini response {what}"),
    }
}

fn request_body(request: &ModelRequest) -> Result<Value, LlmError> {
    if request.model.trim().is_empty() || request.max_output_tokens == 0 {
        return Err(LlmError::Routing(
            "Gemini request requires a non-empty model and output token budget".into(),
        ));
    }
    if !request.server_tools.is_empty() {
        return Err(LlmError::Routing(
            "Gemini adapter does not support provider server tools".into(),
        ));
    }

    let mut tool_names_by_id: HashMap<&str, &str> = HashMap::new();
    for msg in &request.messages {
        for block in &msg.blocks {
            if let Block::ToolCall { id, name, .. } = block {
                tool_names_by_id.insert(id.as_str(), name.as_str());
            }
        }
    }

    let mut contents = Vec::new();
    for message in &request.messages {
        if message.role == Role::Assistant
            && let Some(origin) = &message.origin
            && origin.family == FAMILY
            && origin.wire.is_object()
        {
            contents.push(origin.wire.clone());
            continue;
        }
        let role = match message.role {
            Role::Assistant => "model",
            Role::User | Role::System => "user",
        };
        let mut parts = Vec::new();
        for block in &message.blocks {
            match block {
                Block::Text { text } => {
                    if !text.is_empty() {
                        parts.push(json!({ "text": text }));
                    }
                }
                Block::Image {
                    source: ImageSource::Base64 { media_type, data },
                } => {
                    parts.push(json!({
                        "inlineData": {
                            "mimeType": media_type,
                            "data": data,
                        }
                    }));
                }
                Block::ToolCall { name, input, .. } if message.role == Role::Assistant => {
                    let args = if input.is_object() {
                        input.clone()
                    } else {
                        json!({})
                    };
                    parts.push(json!({
                        "functionCall": {
                            "name": name,
                            "args": args,
                        }
                    }));
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts: res_parts,
                } if message.role == Role::User => {
                    let mut texts = Vec::new();
                    for p in res_parts {
                        if let Part::Text { text } = p {
                            texts.push(text.as_str());
                        }
                    }
                    let fn_name = tool_names_by_id
                        .get(call_id.as_str())
                        .copied()
                        .unwrap_or("tool");
                    parts.push(json!({
                        "functionResponse": {
                            "name": fn_name,
                            "response": {
                                "content": texts.join("\n"),
                                "is_error": is_error,
                            }
                        }
                    }));
                }
                Block::Thinking { .. } | Block::Opaque { .. } => {}
                _ => {
                    return Err(LlmError::Routing(
                        "Gemini adapter does not support this block kind".into(),
                    ));
                }
            }
        }
        if !parts.is_empty() {
            contents.push(json!({ "role": role, "parts": parts }));
        }
    }

    let model_caps = caps::caps(&request.model);
    let max_output_tokens = match model_caps.max_output_tokens {
        Some(ceiling) => request.max_output_tokens.min(ceiling),
        None => request.max_output_tokens,
    };
    let mut generation_config = json!({
        "maxOutputTokens": max_output_tokens.max(1),
    });
    let mut thinking_config = serde_json::Map::new();
    if request.show_thinking {
        thinking_config.insert("includeThoughts".into(), json!(true));
    }
    if let Some(effort) = request.effort
        && let Some(chosen) = caps::clamp_effort(effort, &model_caps.efforts)
    {
        let level = match chosen {
            Effort::None | Effort::Minimal => "MINIMAL",
            Effort::Low => "LOW",
            Effort::Medium => "MEDIUM",
            Effort::High => "HIGH",
            Effort::Xhigh | Effort::Max => "XHIGH",
        };
        thinking_config.insert("thinkingLevel".into(), json!(level));
    }
    if !thinking_config.is_empty() {
        generation_config["thinkingConfig"] = Value::Object(thinking_config);
    }

    let mut body = json!({
        "contents": contents,
        "generationConfig": generation_config,
    });

    let sys_text = request
        .system
        .iter()
        .map(|s| s.text.as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !sys_text.is_empty() {
        body["systemInstruction"] = json!({
            "parts": [{ "text": sys_text }]
        });
    }

    let declarations: Vec<Value> = request
        .tools
        .iter()
        .filter(|tool| !tool.deferred)
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.input_schema,
            })
        })
        .collect();
    if !declarations.is_empty() {
        body["tools"] = json!([{ "functionDeclarations": declarations }]);
    }

    Ok(body)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveKind {
    Text(u32),
    Thinking(u32),
}

struct GeminiDecoder {
    connection: String,
    requested_model: String,
    served_model: Option<String>,
    started: bool,
    next_index: u32,
    active: Option<ActiveKind>,
    blocks: Vec<Block>,
    raw_parts: Vec<Value>,
    usage: Usage,
    finish_reason: Option<String>,
    tool_seq: u64,
    finished: bool,
}

impl GeminiDecoder {
    fn new(connection: &str, requested_model: &str) -> Self {
        Self {
            connection: connection.to_owned(),
            requested_model: requested_model.to_owned(),
            served_model: None,
            started: false,
            next_index: 0,
            active: None,
            blocks: Vec::new(),
            raw_parts: Vec::new(),
            usage: Usage::default(),
            finish_reason: None,
            tool_seq: 0,
            finished: false,
        }
    }

    fn close_active(&mut self, out: &mut Vec<StreamEvent>) {
        if let Some(ActiveKind::Text(idx) | ActiveKind::Thinking(idx)) = self.active.take() {
            out.push(StreamEvent::BlockEnd { index: idx });
        }
    }

    fn append_text(&mut self, thought: bool, delta: &str, out: &mut Vec<StreamEvent>) {
        if delta.is_empty() {
            return;
        }
        match (thought, self.active) {
            (true, Some(ActiveKind::Thinking(idx))) => {
                if let Some(Block::Thinking { text }) = self.blocks.last_mut() {
                    text.push_str(delta);
                }
                out.push(StreamEvent::Thinking {
                    index: idx,
                    delta: delta.to_owned(),
                });
            }
            (false, Some(ActiveKind::Text(idx))) => {
                if let Some(Block::Text { text }) = self.blocks.last_mut() {
                    text.push_str(delta);
                }
                out.push(StreamEvent::Text {
                    index: idx,
                    delta: delta.to_owned(),
                });
            }
            (true, _) => {
                self.close_active(out);
                let idx = self.next_index;
                self.next_index = self.next_index.saturating_add(1);
                self.active = Some(ActiveKind::Thinking(idx));
                self.blocks.push(Block::Thinking {
                    text: delta.to_owned(),
                });
                out.push(StreamEvent::Thinking {
                    index: idx,
                    delta: delta.to_owned(),
                });
            }
            (false, _) => {
                self.close_active(out);
                let idx = self.next_index;
                self.next_index = self.next_index.saturating_add(1);
                self.active = Some(ActiveKind::Text(idx));
                self.blocks.push(Block::Text {
                    text: delta.to_owned(),
                });
                out.push(StreamEvent::Text {
                    index: idx,
                    delta: delta.to_owned(),
                });
            }
        }
    }

    fn push_tool_call(&mut self, name: &str, args: Value, out: &mut Vec<StreamEvent>) {
        self.close_active(out);
        self.tool_seq = self.tool_seq.saturating_add(1);
        let call_id = format!("gem_call_{}", self.tool_seq);
        let parsed = ToolInput::from_value(args);
        let raw_json = parsed
            .block_input()
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| parsed.block_input().to_string());
        let idx = self.next_index;
        self.next_index = self.next_index.saturating_add(1);
        out.push(StreamEvent::ToolCallStart {
            index: idx,
            id: call_id.clone(),
            name: name.to_owned(),
        });
        out.push(StreamEvent::ToolCallInput {
            index: idx,
            delta: raw_json,
        });
        out.push(StreamEvent::BlockEnd { index: idx });
        self.blocks.push(Block::ToolCall {
            id: call_id,
            name: name.to_owned(),
            input: parsed.block_input(),
        });
    }

    fn finalize(&mut self, out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        self.close_active(out);
        if !self.started {
            return Err(LlmError::Incomplete);
        }
        let has_tools = self
            .blocks
            .iter()
            .any(|b| matches!(b, Block::ToolCall { .. }));
        let stop = match self.finish_reason.as_deref() {
            Some("MAX_TOKENS") => StopReason::MaxTokens,
            Some(r @ ("SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII")) => {
                StopReason::Refusal {
                    category: Some(r.to_owned()),
                    explanation: None,
                }
            }
            Some("STOP") | None => {
                if has_tools {
                    StopReason::ToolUse
                } else {
                    StopReason::EndTurn
                }
            }
            Some(other) => StopReason::Other {
                name: other.to_owned(),
            },
        };
        let model = self
            .served_model
            .clone()
            .unwrap_or_else(|| self.requested_model.clone());
        let mut message = Message::assistant(std::mem::take(&mut self.blocks));
        message.origin = Some(Origin {
            family: FAMILY.into(),
            model: model.clone(),
            wire: json!({
                "role": "model",
                "parts": std::mem::take(&mut self.raw_parts),
            }),
        });
        message.meta.usage = Some(self.usage);
        message.meta.stop = Some(stop.clone());
        out.push(StreamEvent::Done {
            completion: Box::new(Completion {
                message,
                stop,
                usage: self.usage,
                served_by: (model != self.requested_model).then_some(model),
            }),
        });
        Ok(())
    }
}

impl FrameDecoder for GeminiDecoder {
    fn frame(&mut self, frame: SseFrame, out: &mut Vec<StreamEvent>) -> Result<Flow, LlmError> {
        let value = match frame.payload {
            SsePayload::Done => {
                self.finalize(out)?;
                return Ok(Flow::Finished);
            }
            SsePayload::Json(v) => v,
            SsePayload::Invalid => return Err(invalid_reply("sent malformed JSON")),
        };

        if let Some(err) = value.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown Gemini stream error");
            return Err(LlmError::Stream {
                message: format!("{}: {msg}", self.connection),
            });
        }

        if let Some(mv) = value.get("modelVersion").and_then(Value::as_str)
            && !mv.is_empty()
        {
            self.served_model = Some(mv.to_owned());
        }

        if !self.started {
            self.started = true;
            out.push(StreamEvent::Start {
                model: self
                    .served_model
                    .clone()
                    .unwrap_or_else(|| self.requested_model.clone()),
            });
        }

        if let Some(u) = value.get("usageMetadata") {
            let prompt = u.get("promptTokenCount").and_then(Value::as_u64);
            let cached = u.get("cachedContentTokenCount").and_then(Value::as_u64);
            let report = Usage {
                input: prompt.map(|all| all.saturating_sub(cached.unwrap_or(0))),
                output: u.get("candidatesTokenCount").and_then(Value::as_u64),
                cache_read: cached,
                reasoning: u.get("thoughtsTokenCount").and_then(Value::as_u64),
                ..Usage::default()
            };
            self.usage = counts::grown(self.usage, report);
            out.push(StreamEvent::Usage { usage: self.usage });
        }

        if let Some(cand) = value.pointer("/candidates/0") {
            if let Some(parts) = cand.pointer("/content/parts").and_then(Value::as_array) {
                for part in parts {
                    self.raw_parts.push(part.clone());
                    if let Some(fc) = part.get("functionCall") {
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|n| !n.is_empty())
                            .ok_or_else(|| invalid_reply("sent a functionCall without a name"))?;
                        let args = fc.get("args").cloned().unwrap_or(Value::Null);
                        self.push_tool_call(name, args, out);
                    } else if let Some(text) = part.get("text").and_then(Value::as_str) {
                        let is_thought = part
                            .get("thought")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        self.append_text(is_thought, text, out);
                    }
                }
            }
            if let Some(reason) = cand.get("finishReason").and_then(Value::as_str)
                && !reason.is_empty()
            {
                self.finish_reason = Some(reason.to_owned());
            }
        }

        Ok(Flow::Continue)
    }

    fn eof(&mut self, out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        self.finalize(out)
    }
}

/// The headers of every request: the key, and the ones the person set.
pub(crate) fn headers(spec: &ConnectionSpec) -> Result<HeaderMap, LlmError> {
    spec.ready()?;
    let key = spec.require_key()?;
    let mut headers = HeaderMap::new();
    set_header(&mut headers, "x-goog-api-key", key.expose(), true)?;
    set_extra_headers(&mut headers, &spec.headers, &["x-goog-api-key"])?;
    Ok(headers)
}

#[async_trait]
impl Provider for GeminiProvider {
    fn family(&self) -> &'static str {
        FAMILY
    }

    fn connection(&self) -> &str {
        &self.spec.name
    }

    fn caps(&self, model: &str) -> ModelCaps {
        self.spec.completed(model, caps::caps(model))
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let headers = headers(&self.spec)?;

        let body_bytes = serde_json::to_vec(&request_body(&request)?)
            .map_err(|_| LlmError::Routing("could not encode Gemini request".into()))?;
        let base = self.spec.base_url.trim_end_matches('/');
        let url = if base.ends_with("/v1beta") {
            format!(
                "{base}/models/{}:streamGenerateContent?alt=sse",
                request.model
            )
        } else {
            format!(
                "{base}/v1beta/models/{}:streamGenerateContent?alt=sse",
                request.model
            )
        };
        let response_body = self
            .transport
            .post_json(
                &url,
                &headers,
                Bytes::from(body_bytes),
                &classify_generic,
                &cancel,
            )
            .await?;
        let decoder = GeminiDecoder::new(&self.spec.name, &request.model);
        Ok(decode_sse(response_body, decoder, cancel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use recode_core::config::ConnectionKind;
    use recode_core::{Channel, Message};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn missing_key_reports_auth_error() {
        let spec = ConnectionSpec::new("google", ConnectionKind::Gemini, "http://127.0.0.1:9")
            .with_key("GEMINI_API_KEY", None);
        let provider = GeminiProvider::new(spec, &HttpOptions::default()).unwrap();
        let request = ModelRequest::simple(
            "gemini-2.5-pro",
            Channel::Main,
            "sys",
            vec![Message::user("hi")],
        );
        let error = provider
            .stream(request, CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert!(matches!(error, LlmError::NoCredentials { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn streams_thinking_text_function_calls_and_usage() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let sse = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Checking files.\",\"thought\":true}]}}],\"modelVersion\":\"gemini-2.5-pro\"}\n\n",
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello from Gemini.\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"src/lib.rs\"}}}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":20,\"cachedContentTokenCount\":5,\"candidatesTokenCount\":12,\"thoughtsTokenCount\":4}}\n\n",
            // Counts that come again from the start do not undo what was used.
            "data: {\"usageMetadata\":{\"promptTokenCount\":20,\"cachedContentTokenCount\":0,\"candidatesTokenCount\":0}}\n\n"
        );
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req_buf = vec![0u8; 4096];
            let _ = socket.read(&mut req_buf).await.unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let spec = ConnectionSpec::new("google", ConnectionKind::Gemini, format!("http://{addr}"))
            .with_key("GEMINI_API_KEY", Some("test-gemini-key"));
        let provider = GeminiProvider::new(spec, &HttpOptions::default()).unwrap();
        let mut request = ModelRequest::simple(
            "gemini-2.5-pro",
            Channel::Main,
            "be crisp",
            vec![Message::user("hi")],
        );
        request.show_thinking = true;

        let mut stream = provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        let mut items = Vec::new();
        while let Some(ev) = stream.next().await {
            items.push(ev.unwrap());
        }
        server.await.unwrap();

        assert!(items.iter().any(
            |e| matches!(e, StreamEvent::Thinking { delta, .. } if delta == "Checking files.")
        ));
        assert!(items.iter().any(
            |e| matches!(e, StreamEvent::Text { delta, .. } if delta == "Hello from Gemini.")
        ));
        assert!(
            items.iter().any(
                |e| matches!(e, StreamEvent::ToolCallStart { name, .. } if name == "read_file")
            )
        );
        let Some(StreamEvent::Done { completion }) = items.last() else {
            panic!("expected Done");
        };
        assert_eq!(completion.stop, StopReason::ToolUse);
        assert_eq!(completion.usage.input, Some(15));
        assert_eq!(completion.usage.cache_read, Some(5));
        assert_eq!(completion.usage.output, Some(12));
        assert_eq!(completion.usage.reasoning, Some(4));
    }

    #[test]
    fn effort_maps_to_thinking_level_when_model_accepts_efforts() {
        let mut request = ModelRequest::simple(
            "gemini-4-carbon",
            Channel::Main,
            "be crisp",
            vec![Message::user("hi")],
        );
        request.effort = Some(Effort::Minimal);
        request.show_thinking = true;
        let body = request_body(&request).unwrap();
        assert_eq!(
            body["generationConfig"]["thinkingConfig"],
            json!({"includeThoughts": true, "thinkingLevel": "LOW"})
        );

        let mut legacy = ModelRequest::simple(
            "gemini-2.5-pro",
            Channel::Main,
            "be crisp",
            vec![Message::user("hi")],
        );
        legacy.effort = Some(Effort::Low);
        let legacy_body = request_body(&legacy).unwrap();
        assert!(
            legacy_body["generationConfig"]
                .get("thinkingConfig")
                .is_none()
        );
    }

    #[test]
    fn gemini_4_neon_emits_xhigh_while_carbon_clamps_to_high() {
        let mut neon = ModelRequest::simple(
            "gemini-4-neon",
            Channel::Main,
            "be crisp",
            vec![Message::user("hi")],
        );
        neon.effort = Some(Effort::Xhigh);
        let neon_body = request_body(&neon).unwrap();
        assert_eq!(
            neon_body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("XHIGH")
        );

        let mut carbon = ModelRequest::simple(
            "gemini-4-carbon",
            Channel::Main,
            "be crisp",
            vec![Message::user("hi")],
        );
        carbon.effort = Some(Effort::Xhigh);
        let carbon_body = request_body(&carbon).unwrap();
        assert_eq!(
            carbon_body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("HIGH")
        );
    }
}
