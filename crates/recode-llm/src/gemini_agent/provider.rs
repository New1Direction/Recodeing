//! [`GeminiAgentProvider`]: implements [`recode_core::Provider`] over a local `gemini` CLI
//! session (`--output-format stream-json`).

use super::probe::resolve_executable;
use super::process::{GeminiProcess, ProcessEvent, SpawnOptions};
use super::protocol::{
    join_system_parts, messages_to_prompt_text, model_matches_requested, original_tool_name,
    tool_result_to_mcp,
};
use super::{CONNECTION, FAMILY, GeminiAgentConfig};
use crate::caps::{self, Vendor};
use crate::sent_history::SentHistory;
use async_trait::async_trait;
use futures_util::stream;
use recode_core::{
    Block, CancellationToken, Channel, Completion, EventStream, LlmError, Message, MessageId,
    MessageMeta, ModelCaps, ModelRequest, Origin, Provider, Role, StopReason, StreamEvent,
    ToolSpec, Usage,
};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

const TOOL_BATCH_DRAIN: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, PartialEq, Eq)]
struct LaunchKey {
    model: String,
    system: String,
    tools_hash: u64,
}

impl LaunchKey {
    fn from_request(request: &ModelRequest, system: &str) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for tool in &request.tools {
            if !tool.deferred {
                tool.name.hash(&mut hasher);
                tool.description.hash(&mut hasher);
                tool.input_schema.to_string().hash(&mut hasher);
            }
        }
        Self {
            model: request.model.clone(),
            system: system.to_string(),
            tools_hash: hasher.finish(),
        }
    }
}

#[derive(Debug)]
struct LiveSession {
    process: Option<GeminiProcess>,
    session_id: Option<String>,
    launch_key: LaunchKey,
    /// What the session holds: it is reused or resumed only for a request that adds to this.
    sent: SentHistory,
    synced_len: usize,
    waiting_tool_ids: Vec<String>,
}

/// The `gemini-agent` connection: runs Gemini CLI locally via `stream-json` + localhost MCP.
#[derive(Debug)]
pub struct GeminiAgentProvider {
    config: GeminiAgentConfig,
    live: Arc<Mutex<Option<LiveSession>>>,
}

impl GeminiAgentProvider {
    /// Create a provider with the given configuration. Makes no subprocess calls until
    /// [`Provider::stream`] is invoked.
    pub fn new(config: GeminiAgentConfig) -> Self {
        Self {
            config,
            live: Arc::new(Mutex::new(None)),
        }
    }

    pub fn config(&self) -> &GeminiAgentConfig {
        &self.config
    }
}

fn map_alias_for_caps(model: &str) -> &str {
    let trimmed = model.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "auto" | "default" | "" => "gemini-4-neon",
        _ => trimmed,
    }
}

#[async_trait]
impl Provider for GeminiAgentProvider {
    fn family(&self) -> &'static str {
        FAMILY
    }

    fn connection(&self) -> &str {
        CONNECTION
    }

    fn caps(&self, model: &str) -> ModelCaps {
        let mapped = map_alias_for_caps(model);
        let mut caps = caps::caps_for_vendor(Vendor::Google, mapped);
        // Subscription usage has no per-token dollar price here; unknown, not zero.
        caps.price = None;
        // The Gemini CLI takes no output limit, so a reply is bounded only by the model.
        caps.ignores_output_cap = true;
        if caps.context_window.is_none() {
            caps.tools = true;
            caps.vision = true;
        }
        caps
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }

        let executable = resolve_executable(self.config.executable.as_deref())
            .map_err(|err| err.into_llm_error())?;

        let system_text = join_system_parts(&request.system);
        let is_main = request.channel == Channel::Main;
        let launch_key = LaunchKey::from_request(&request, &system_text);
        let existing = if is_main {
            self.live.lock().await.take()
        } else {
            None
        };
        let (sent, matches) =
            SentHistory::inspect(&request.messages, existing.as_ref().map(|s| s.sent));
        let mut reused_process: Option<GeminiProcess> = None;
        let mut carried_session_id: Option<String> = None;
        let mut resume_prompt: Option<(String, String)> = None;

        if let Some(mut session) = existing
            && session.launch_key == launch_key
            && matches
        {
            if !session.waiting_tool_ids.is_empty()
                && let Some(proc) = session.process.take()
                && let Some(results) = try_build_tool_delivery(
                    &request.messages,
                    session.synced_len,
                    &session.waiting_tool_ids,
                )
                && proc.deliver_tool_results(results).is_ok()
            {
                reused_process = Some(proc);
                carried_session_id = session.session_id;
            } else if let Some(sid) = session.session_id.take()
                && request.messages.len() > session.synced_len
                && request.messages[session.synced_len..]
                    .iter()
                    .all(|m| m.role == Role::User && !has_tool_results(m))
            {
                let prompt =
                    messages_to_prompt_text(&request.messages[session.synced_len..], false);
                resume_prompt = Some((sid, prompt));
            }
        }

        let is_resumed_process = reused_process.is_some();
        let process = match reused_process {
            Some(proc) => proc,
            None => {
                let (resume_sid, prompt_text) = match resume_prompt {
                    Some((sid, prompt)) => {
                        carried_session_id = Some(sid.clone());
                        (Some(sid), prompt)
                    }
                    None => {
                        let checkpoint = request.messages.len() != 1
                            || request.messages[0].role != Role::User
                            || has_tool_results(&request.messages[0]);
                        (None, messages_to_prompt_text(&request.messages, checkpoint))
                    }
                };
                GeminiProcess::spawn(SpawnOptions {
                    executable: &executable,
                    cwd: self.config.cwd.as_deref(),
                    gemini_home: self.config.gemini_home.as_deref(),
                    work_dir: self.config.work_dir.as_deref(),
                    model: Some(request.model.as_str()),
                    resume_session_id: resume_sid.as_deref(),
                    system_prompt: &system_text,
                    tools: &request.tools,
                    prompt_text: &prompt_text,
                })
                .await?
            }
        };

        let return_slot = if is_main {
            Some(Arc::clone(&self.live))
        } else {
            None
        };

        let pump = TurnPump {
            process: Some(process),
            return_slot,
            launch_key,
            sent,
            next_synced_len: request.messages.len().saturating_add(1),
            requested_model: request.model.clone(),
            tools: request.tools,
            cancel,
            queue: VecDeque::new(),
            done: false,
            started: is_resumed_process,
            reply_began: false,
            session_id: carried_session_id,
            current_model: if is_resumed_process {
                Some(request.model)
            } else {
                None
            },
            block_counter: 0,
            text_accum: String::new(),
            raw_wire: Vec::new(),
            pending_bridge_calls: Vec::new(),
            usage: Usage::default(),
            deferred_eof: false,
        };

        if is_resumed_process {
            // Ensure StreamEvent::Start is emitted for this new assistant turn over the same process.
            let mut pump = pump;
            pump.started = true;
            let model = pump
                .current_model
                .clone()
                .unwrap_or_else(|| pump.requested_model.clone());
            pump.queue.push_back(Ok(StreamEvent::Start { model }));
            return Ok(Box::pin(stream::unfold(pump, |mut pump| async move {
                pump.next().await.map(|item| (item, pump))
            })));
        }

        Ok(Box::pin(stream::unfold(pump, |mut pump| async move {
            pump.next().await.map(|item| (item, pump))
        })))
    }
}

fn has_tool_results(message: &Message) -> bool {
    message
        .blocks
        .iter()
        .any(|b| matches!(b, Block::ToolResult { .. }))
}

fn try_build_tool_delivery(
    messages: &[Message],
    synced_len: usize,
    waiting_ids: &[String],
) -> Option<Vec<(String, Value)>> {
    if messages.len() <= synced_len {
        return None;
    }
    let tool_msg = &messages[synced_len];
    if tool_msg.role != Role::User {
        return None;
    }
    let mut by_id: HashMap<&str, (&[recode_core::Part], bool)> = HashMap::new();
    for block in &tool_msg.blocks {
        if let Block::ToolResult {
            call_id,
            is_error,
            parts,
        } = block
        {
            by_id.insert(call_id.as_str(), (parts.as_slice(), *is_error));
        }
    }
    let mut results = Vec::with_capacity(waiting_ids.len());
    for id in waiting_ids {
        let (parts, is_error) = by_id.get(id.as_str())?;
        results.push((id.clone(), tool_result_to_mcp(parts, *is_error)));
    }
    if messages[synced_len + 1..]
        .iter()
        .any(|m| m.role != Role::User || has_tool_results(m))
    {
        return None;
    }
    Some(results)
}

struct TurnPump {
    process: Option<GeminiProcess>,
    return_slot: Option<Arc<Mutex<Option<LiveSession>>>>,
    launch_key: LaunchKey,
    sent: SentHistory,
    next_synced_len: usize,
    requested_model: String,
    tools: Vec<ToolSpec>,
    cancel: CancellationToken,
    queue: VecDeque<Result<StreamEvent, LlmError>>,
    done: bool,
    started: bool,
    /// Whether this turn's reply has begun: text, a tool call, or a tool the CLI ran. `started`
    /// is not that: it is set by the CLI's `init`, before any model request, and is already set
    /// on a resumed process.
    reply_began: bool,
    session_id: Option<String>,
    current_model: Option<String>,
    block_counter: u32,
    text_accum: String,
    raw_wire: Vec<Value>,
    pending_bridge_calls: Vec<(String, String, Value)>,
    usage: Usage,
    deferred_eof: bool,
}

impl TurnPump {
    async fn next(&mut self) -> Option<Result<StreamEvent, LlmError>> {
        loop {
            if let Some(item) = self.queue.pop_front() {
                if item.is_err() {
                    self.queue.clear();
                    self.done = true;
                    if let Some(proc) = self.process.take() {
                        proc.abort_mcp();
                    }
                }
                return Some(item);
            }
            if self.done {
                return None;
            }
            if self.cancel.is_cancelled() {
                self.handle_cancel();
                continue;
            }
            if self.deferred_eof {
                self.finish_on_eof();
                continue;
            }
            let Some(proc) = self.process.as_mut() else {
                self.done = true;
                return Some(Err(LlmError::Incomplete));
            };

            let next_ev = if self.pending_bridge_calls.is_empty() {
                tokio::select! {
                    _ = self.cancel.cancelled() => {
                        self.handle_cancel();
                        continue;
                    }
                    ev = proc.next_event() => ev,
                }
            } else {
                tokio::select! {
                    _ = self.cancel.cancelled() => {
                        self.handle_cancel();
                        continue;
                    }
                    timed = tokio::time::timeout(TOOL_BATCH_DRAIN, proc.next_event()) => {
                        match timed {
                            Ok(ev) => ev,
                            Err(_) => {
                                self.flush_tool_turn().await;
                                continue;
                            }
                        }
                    }
                }
            };

            match next_ev {
                Some(ProcessEvent::Json(val)) => {
                    self.handle_json(val).await;
                }
                Some(ProcessEvent::BridgeToolCall {
                    call_id,
                    name,
                    arguments,
                }) => {
                    let resolved = original_tool_name(&name, &self.tools)
                        .unwrap_or(name.as_str())
                        .to_string();
                    self.pending_bridge_calls
                        .push((call_id, resolved, arguments));
                }
                Some(ProcessEvent::StdoutError(message)) => {
                    self.queue.push_back(Err(LlmError::Stream { message }));
                }
                Some(ProcessEvent::StdoutEof) | None => {
                    if !self.pending_bridge_calls.is_empty() {
                        self.deferred_eof = true;
                        self.flush_tool_turn().await;
                    } else {
                        self.finish_on_eof();
                    }
                }
            }
        }
    }

    fn handle_cancel(&mut self) {
        if let Some(proc) = self.process.take() {
            proc.abort_mcp();
        }
        self.queue.push_back(Err(LlmError::Cancelled));
    }

    fn ensure_started(&mut self) {
        if !self.started {
            self.started = true;
            let model = self
                .current_model
                .clone()
                .unwrap_or_else(|| self.requested_model.clone());
            self.queue.push_back(Ok(StreamEvent::Start { model }));
        }
    }

    fn next_block_index(&mut self) -> u32 {
        self.reply_began = true;
        let idx = self.block_counter;
        self.block_counter = self.block_counter.saturating_add(1);
        idx
    }

    async fn handle_json(&mut self, msg: Value) {
        let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
        match msg_type {
            "init" => {
                if let Some(sid) = msg.get("session_id").and_then(Value::as_str) {
                    self.session_id = Some(sid.to_string());
                }
                if let Some(model) = msg.get("model").and_then(Value::as_str) {
                    self.current_model = Some(model.to_string());
                }
                self.ensure_started();
            }
            "message" => {
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
                if role != "assistant" {
                    return;
                }
                self.ensure_started();
                let content = extract_message_text(&msg);
                if content.is_empty() {
                    return;
                }
                let is_delta = msg.get("delta").and_then(Value::as_bool).unwrap_or(false);
                let chunk = if is_delta {
                    content
                } else if content.starts_with(&self.text_accum) {
                    content[self.text_accum.len()..].to_string()
                } else {
                    content
                };
                if chunk.is_empty() {
                    return;
                }
                let idx = self.next_block_index();
                self.text_accum.push_str(&chunk);
                self.raw_wire.push(msg);
                self.queue.push_back(Ok(StreamEvent::Text {
                    index: idx,
                    delta: chunk,
                }));
                self.queue
                    .push_back(Ok(StreamEvent::BlockEnd { index: idx }));
            }
            "tool_use" | "tool_result" => {
                // MCP tool invocations are gated directly through McpBridge -> BridgeToolCall;
                // stdout `tool_use`/`tool_result` are recorded on `raw_wire` for fidelity.
                self.ensure_started();
                self.reply_began = true;
                self.raw_wire.push(msg);
            }
            "error" => {
                let err = self.failure(map_error_event(&msg));
                self.queue.push_back(Err(err));
            }
            "result" => {
                self.handle_result(&msg).await;
            }
            _ => {}
        }
    }

    async fn flush_tool_turn(&mut self) {
        if self.pending_bridge_calls.is_empty() {
            return;
        }
        self.ensure_started();
        let calls = self.pending_bridge_calls.clone();
        let mut waiting = Vec::with_capacity(calls.len());
        for (call_id, name, arguments) in &calls {
            waiting.push(call_id.clone());
            let idx = self.next_block_index();
            self.queue.push_back(Ok(StreamEvent::ToolCallStart {
                index: idx,
                id: call_id.clone(),
                name: name.clone(),
            }));
            self.queue.push_back(Ok(StreamEvent::ToolCallInput {
                index: idx,
                delta: arguments.to_string(),
            }));
            self.queue
                .push_back(Ok(StreamEvent::BlockEnd { index: idx }));
        }

        let completion = self.build_completion(StopReason::ToolUse, &calls);
        let usage = completion.usage;
        self.park_live_session(true, waiting).await;
        self.queue.push_back(Ok(StreamEvent::Usage { usage }));
        self.queue.push_back(Ok(StreamEvent::Done {
            completion: Box::new(completion),
        }));
        self.done = true;
    }

    async fn handle_result(&mut self, msg: &Value) {
        if let Some(stats) = msg.get("stats") {
            let take = |k: &str| stats.get(k).and_then(Value::as_u64);
            let add_max = |slot: &mut Option<u64>, val: Option<u64>| {
                if let Some(n) = val {
                    *slot = Some(slot.map_or(n, |cur| cur.max(n)));
                }
            };
            add_max(
                &mut self.usage.input,
                take("input_tokens").or_else(|| take("input")),
            );
            add_max(
                &mut self.usage.output,
                take("output_tokens").or_else(|| take("output")),
            );
            add_max(
                &mut self.usage.cache_read,
                take("cached").or_else(|| take("cache_read_tokens")),
            );
        }

        let status = msg
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if status != "success" {
            let err = self.failure(map_error_event(msg));
            self.queue.push_back(Err(err));
            return;
        }

        if let Some(sid) = msg.get("session_id").and_then(Value::as_str) {
            self.session_id = Some(sid.to_string());
        }

        if !self.pending_bridge_calls.is_empty() {
            self.flush_tool_turn().await;
            return;
        }

        self.ensure_started();
        let completion = self.build_completion(StopReason::EndTurn, &[]);
        let usage = completion.usage;
        self.park_live_session(false, Vec::new()).await;
        self.queue.push_back(Ok(StreamEvent::Usage { usage }));
        self.queue.push_back(Ok(StreamEvent::Done {
            completion: Box::new(completion),
        }));
        self.done = true;
    }

    fn finish_on_eof(&mut self) {
        let detail = self
            .process
            .as_ref()
            .map(GeminiProcess::stderr_tail)
            .unwrap_or_default();
        let lower = detail.to_ascii_lowercase();
        let err = if detail.is_empty() {
            LlmError::Incomplete
        } else if lower.contains("not logged in")
            || lower.contains("authentication")
            || lower.contains("login with google")
            || lower.contains("unauthorized")
        {
            LlmError::NoCredentials {
                connection: CONNECTION.to_string(),
                hint: detail,
            }
        } else if lower.contains("429") || lower.contains("rate limit") || lower.contains("quota") {
            LlmError::RateLimited {
                connection: CONNECTION.to_string(),
                retry_after_ms: None,
            }
        } else {
            LlmError::Stream { message: detail }
        };
        let err = self.failure(err);
        self.queue.push_back(Err(err));
    }

    /// `err`, or, once this turn's reply has begun, a broken stream: the provider may have done
    /// work it bills for, so the failure is not one that cost nothing, whatever the CLI reported.
    /// A turn that ended with nothing reported stays [`LlmError::Incomplete`].
    fn failure(&self, err: LlmError) -> LlmError {
        if !self.reply_began || matches!(err, LlmError::Incomplete) {
            return err;
        }
        LlmError::Stream {
            message: format!("the Gemini CLI reported an error part-way through the reply: {err}"),
        }
    }

    fn build_completion(
        &self,
        stop: StopReason,
        tool_calls: &[(String, String, Value)],
    ) -> Completion {
        let mut blocks = Vec::new();
        if !self.text_accum.is_empty() {
            blocks.push(Block::Text {
                text: self.text_accum.clone(),
            });
        }
        for (id, name, input) in tool_calls {
            blocks.push(Block::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
        }

        let actual_model = self
            .current_model
            .clone()
            .unwrap_or_else(|| self.requested_model.clone());
        let served_by = (!model_matches_requested(&self.requested_model, &actual_model))
            .then(|| actual_model.clone());

        Completion {
            message: Message {
                id: MessageId::new(),
                role: Role::Assistant,
                blocks,
                origin: Some(Origin {
                    family: FAMILY.to_string(),
                    model: actual_model,
                    wire: Value::Array(self.raw_wire.clone()),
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
        }
    }

    async fn park_live_session(&mut self, keep_process: bool, waiting_tool_ids: Vec<String>) {
        let Some(slot) = self.return_slot.take() else {
            if !keep_process {
                self.process = None;
            }
            return;
        };
        let process = if keep_process {
            self.process.take()
        } else {
            self.process = None;
            None
        };
        let mut guard = slot.lock().await;
        *guard = Some(LiveSession {
            process,
            session_id: self.session_id.clone(),
            launch_key: self.launch_key.clone(),
            sent: self.sent,
            synced_len: self.next_synced_len,
            waiting_tool_ids,
        });
    }
}

fn extract_message_text(msg: &Value) -> String {
    if let Some(s) = msg.get("content").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        let mut out = String::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(Value::as_str) {
                out.push_str(t);
            }
        }
        return out;
    }
    String::new()
}

fn map_error_event(msg: &Value) -> LlmError {
    let raw = msg
        .get("message")
        .or_else(|| msg.get("error").and_then(|e| e.get("message")))
        .or_else(|| msg.get("error"))
        .and_then(Value::as_str)
        .unwrap_or("Gemini CLI request failed")
        .to_string();
    let code = msg
        .get("code")
        .and_then(Value::as_u64)
        .and_then(|c| u16::try_from(c).ok());
    let lower = raw.to_ascii_lowercase();

    if code == Some(429)
        || lower.contains("429")
        || lower.contains("quota")
        || lower.contains("rate limit")
        || lower.contains("resource exhausted")
    {
        return LlmError::RateLimited {
            connection: CONNECTION.to_string(),
            retry_after_ms: None,
        };
    }

    if code == Some(401)
        || lower.contains("not logged in")
        || lower.contains("authentication")
        || lower.contains("unauthenticated")
        || lower.contains("login with google")
    {
        return LlmError::NoCredentials {
            connection: CONNECTION.to_string(),
            hint: raw,
        };
    }

    if let Some(status) = code
        && status >= 500
    {
        return LlmError::Server {
            status,
            message: raw,
        };
    }

    if lower.contains("500") || lower.contains("503") || lower.contains("internal error") {
        return LlmError::Server {
            status: 500,
            message: raw,
        };
    }

    LlmError::Stream { message: raw }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn error_mapping_classifies_rate_limit_auth_and_server() {
        let rate = map_error_event(&json!({
            "type": "error",
            "code": 429,
            "message": "API error: 429 - Resource exhausted"
        }));
        assert!(matches!(rate, LlmError::RateLimited { .. }));

        let auth = map_error_event(&json!({
            "type": "error",
            "code": 401,
            "message": "Authentication required"
        }));
        assert!(matches!(auth, LlmError::NoCredentials { .. }));

        let srv = map_error_event(&json!({
            "type": "error",
            "code": 503,
            "message": "Service unavailable"
        }));
        assert!(matches!(srv, LlmError::Server { status: 503, .. }));
    }
}
