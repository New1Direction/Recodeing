//! [`ClaudeAgentProvider`]: implements [`recode_core::Provider`] over a local `claude` CLI
//! session (`--output-format stream-json --input-format stream-json`).

use super::probe::resolve_executable;
use super::process::ClaudeProcess;
use super::protocol::{
    SystemPromptMode, encode_user_message, join_system_parts, messages_to_claude_content,
    model_matches_requested, original_tool_name, tool_input_from_cli, tool_result_to_mcp,
};
use super::{CONNECTION, ClaudeAgentConfig, FAMILY};
use crate::caps::{self, Vendor};
use crate::sent_history::SentHistory;
use async_trait::async_trait;
use futures_util::stream;
use recode_core::{
    Block, CancellationToken, Channel, Completion, Effort, EventStream, LlmError, Message,
    MessageId, MessageMeta, ModelCaps, ModelRequest, Origin, Provider, Role, StopReason,
    StreamEvent, ToolSpec, Usage,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq)]
struct LaunchKey {
    model: String,
    effort: Option<Effort>,
    system: String,
    system_is_whole: bool,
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
            effort: request.effort,
            system: system.to_string(),
            system_is_whole: request.system_is_whole,
            tools_hash: hasher.finish(),
        }
    }
}

#[derive(Debug)]
struct LiveSession {
    process: ClaudeProcess,
    launch_key: LaunchKey,
    /// What the process holds: it is reused only for a request that adds to this history.
    sent: SentHistory,
    synced_len: usize,
    waiting_tool_ids: Vec<String>,
}

/// The `claude-agent` connection: runs Claude Code locally via `stream-json`.
#[derive(Debug)]
pub struct ClaudeAgentProvider {
    config: ClaudeAgentConfig,
    live: Arc<Mutex<Option<LiveSession>>>,
    /// Where `claude` keeps its temporary files, among them the scratchpad its prompt offers the
    /// model (`CLAUDE_CODE_TMPDIR`). Made with the provider in the system temporary folder and
    /// removed with it. None when that folder could not take a new one; `claude` then keeps its
    /// own default and the agent's file tools cannot reach the scratchpad, as before.
    scratch: Option<tempfile::TempDir>,
}

impl ClaudeAgentProvider {
    /// Create a provider with the given configuration. Makes no subprocess calls until
    /// [`Provider::stream`] is invoked.
    pub fn new(config: ClaudeAgentConfig) -> Self {
        let temp = std::env::temp_dir();
        let temp = temp.canonicalize().unwrap_or(temp);
        Self {
            config,
            live: Arc::new(Mutex::new(None)),
            scratch: tempfile::Builder::new()
                .prefix("recode-scratch-")
                .tempdir_in(temp)
                .ok(),
        }
    }

    pub fn config(&self) -> &ClaudeAgentConfig {
        &self.config
    }
}

fn map_alias_for_caps(model: &str) -> &str {
    let base = model.trim().split('[').next().unwrap_or(model.trim());
    match base.to_ascii_lowercase().as_str() {
        "opus" | "default" => "claude-opus-5-5",
        "sonnet" => "claude-sonnet-5-5",
        "haiku" => "claude-haiku-5-5",
        "fable" => "claude-fable-5-2",
        _ => base,
    }
}

#[async_trait]
impl Provider for ClaudeAgentProvider {
    fn family(&self) -> &'static str {
        FAMILY
    }

    fn connection(&self) -> &str {
        CONNECTION
    }

    fn scratch_dir(&self) -> Option<&std::path::Path> {
        self.scratch.as_ref().map(tempfile::TempDir::path)
    }

    fn caps(&self, model: &str) -> ModelCaps {
        let mapped = map_alias_for_caps(model);
        let mut caps = caps::caps_for_vendor(Vendor::Anthropic, mapped);
        // Subscription usage has no per-token dollar price here; unknown, not zero.
        caps.price = None;
        // Claude Code takes no output limit, so a reply is bounded only by the model.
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
        let is_replace = request.system_is_whole
            || (matches!(request.channel, Channel::Bounce) && request.tools.is_empty());
        let system_mode = if is_replace {
            SystemPromptMode::Replace(system_text.clone())
        } else {
            SystemPromptMode::Append(system_text.clone())
        };
        let launch_key = LaunchKey::from_request(&request, &system_text);
        let sent = SentHistory::of(&request.messages);

        let existing = if is_main {
            self.live.lock().await.take()
        } else {
            None
        };

        let mut reused_process: Option<ClaudeProcess> = None;
        if let Some(session) = existing
            && session.launch_key == launch_key
            && session.sent.is_prefix_of(&request.messages)
        {
            if !session.waiting_tool_ids.is_empty() {
                if let Some(delivery) = try_build_tool_delivery(
                    &request.messages,
                    session.synced_len,
                    &session.waiting_tool_ids,
                ) && session
                    .process
                    .deliver_tool_results(delivery.results)
                    .is_ok()
                {
                    let mut sent_extra = true;
                    for extra in delivery.trailing_user {
                        let blocks = messages_to_claude_content(&[extra], false);
                        if session
                            .process
                            .send_json(&encode_user_message(blocks, true))
                            .is_err()
                        {
                            sent_extra = false;
                            break;
                        }
                    }
                    if sent_extra {
                        reused_process = Some(session.process);
                    }
                }
            } else if request.messages.len() > session.synced_len
                && request.messages[session.synced_len..]
                    .iter()
                    .all(|m| m.role == Role::User && !has_tool_results(m))
            {
                let blocks =
                    messages_to_claude_content(&request.messages[session.synced_len..], false);
                if session
                    .process
                    .send_json(&encode_user_message(blocks, false))
                    .is_ok()
                {
                    reused_process = Some(session.process);
                }
            }
            // If `session` was not reused, dropping it here kills the stale process cleanly.
        }

        let process = match reused_process {
            Some(proc) => proc,
            None => {
                let proc = ClaudeProcess::spawn(
                    &executable,
                    self.config.cwd.as_deref(),
                    self.scratch_dir(),
                    &request.model,
                    request.effort,
                    system_mode,
                    &request.tools,
                )
                .await?;

                let checkpoint = request.messages.len() != 1
                    || request.messages[0].role != Role::User
                    || has_tool_results(&request.messages[0]);
                let blocks = messages_to_claude_content(&request.messages, checkpoint);
                proc.send_json(&encode_user_message(blocks, false))?;
                proc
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
            requested_model: request.model,
            tools: request.tools,
            cancel,
            queue: VecDeque::new(),
            done: false,
            started: false,
            current_msg_id: String::new(),
            current_model: None,
            streamed_ids: HashSet::new(),
            block_kinds: HashMap::new(),
            offered_tool_calls: Vec::new(),
            raw_wire: Vec::new(),
            text_accum: BTreeMap::new(),
            thinking_accum: BTreeMap::new(),
            tool_accum: BTreeMap::new(),
            tool_order: Vec::new(),
            usage_by_msg: HashMap::new(),
            stop_reason: None,
            assistant_error: None,
            rejected_rate_limit: None,
        };

        Ok(Box::pin(stream::unfold(pump, |mut pump| async move {
            pump.next().await.map(|item| (item, pump))
        })))
    }
}

struct ToolDelivery {
    results: Vec<(String, Value)>,
    trailing_user: Vec<Message>,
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
) -> Option<ToolDelivery> {
    if messages.len() <= synced_len {
        return None;
    }
    let tool_msg = &messages[synced_len];
    if tool_msg.role != Role::User {
        return None;
    }
    let mut by_id: HashMap<&str, (&[recode_core::Part], bool)> = HashMap::new();
    let mut extra_blocks: Vec<Block> = Vec::new();
    for block in &tool_msg.blocks {
        match block {
            Block::ToolResult {
                call_id,
                is_error,
                parts,
            } => {
                by_id.insert(call_id.as_str(), (parts.as_slice(), *is_error));
            }
            other => extra_blocks.push(other.clone()),
        }
    }
    let mut results = Vec::with_capacity(waiting_ids.len());
    for id in waiting_ids {
        let (parts, is_error) = by_id.get(id.as_str())?;
        results.push((id.clone(), tool_result_to_mcp(parts, *is_error)));
    }
    let mut trailing_user = Vec::new();
    if !extra_blocks.is_empty() {
        trailing_user.push(Message::user_blocks(extra_blocks));
    }
    for msg in &messages[synced_len + 1..] {
        if msg.role != Role::User || has_tool_results(msg) {
            return None;
        }
        trailing_user.push(msg.clone());
    }
    Some(ToolDelivery {
        results,
        trailing_user,
    })
}

#[derive(Clone, Debug)]
enum BlockKind {
    Text,
    Thinking,
    ToolUse,
    IgnoredTool,
}

#[derive(Default, Clone, Debug)]
struct MsgUsage {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    thinking: Option<u64>,
}

impl MsgUsage {
    fn update_from(&mut self, value: &Value) {
        let take_max = |slot: &mut Option<u64>, key: &str| {
            if let Some(n) = value.get(key).and_then(Value::as_u64) {
                *slot = Some(slot.map_or(n, |cur| cur.max(n)));
            }
        };
        take_max(&mut self.input, "input_tokens");
        take_max(&mut self.output, "output_tokens");
        take_max(&mut self.cache_read, "cache_read_input_tokens");
        take_max(&mut self.cache_write, "cache_creation_input_tokens");
        if let Some(n) = value
            .get("output_tokens_details")
            .and_then(|d| d.get("thinking_tokens"))
            .and_then(Value::as_u64)
        {
            self.thinking = Some(self.thinking.map_or(n, |cur| cur.max(n)));
        }
    }
}

struct TurnPump {
    process: Option<ClaudeProcess>,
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
    current_msg_id: String,
    current_model: Option<String>,
    streamed_ids: HashSet<String>,
    block_kinds: HashMap<u32, BlockKind>,
    offered_tool_calls: Vec<String>,
    raw_wire: Vec<Value>,
    text_accum: BTreeMap<u32, String>,
    thinking_accum: BTreeMap<u32, String>,
    tool_accum: BTreeMap<u32, (String, String, String)>,
    tool_order: Vec<(String, String, Value)>,
    usage_by_msg: HashMap<String, MsgUsage>,
    stop_reason: Option<String>,
    assistant_error: Option<String>,
    rejected_rate_limit: Option<Value>,
}

impl TurnPump {
    async fn next(&mut self) -> Option<Result<StreamEvent, LlmError>> {
        loop {
            if let Some(item) = self.queue.pop_front() {
                if item.is_err() {
                    self.queue.clear();
                    self.done = true;
                    self.process = None;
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
            let Some(proc) = self.process.as_mut() else {
                self.done = true;
                return Some(Err(LlmError::Incomplete));
            };
            let event = tokio::select! {
                _ = self.cancel.cancelled() => {
                    self.handle_cancel();
                    continue;
                }
                msg = proc.next_event() => msg,
            };
            match event {
                Some(Ok(val)) => {
                    self.handle_ndjson(val).await;
                }
                Some(Err(message)) => {
                    self.queue.push_back(Err(LlmError::Stream { message }));
                }
                None => {
                    let detail = self
                        .process
                        .as_ref()
                        .map(ClaudeProcess::stderr_tail)
                        .unwrap_or_default();
                    let err = if detail.is_empty() {
                        LlmError::Incomplete
                    } else {
                        LlmError::Stream { message: detail }
                    };
                    self.queue.push_back(Err(err));
                }
            }
        }
    }

    fn handle_cancel(&mut self) {
        if let Some(proc) = self.process.take() {
            proc.interrupt();
        }
        self.queue.push_back(Err(LlmError::Cancelled));
    }

    async fn handle_ndjson(&mut self, msg: Value) {
        let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
        let is_root = msg.get("parent_tool_use_id").is_none_or(Value::is_null);

        if msg_type == "rate_limit_event" {
            if let Some(info) = msg.get("rate_limit_info")
                && info.get("status").and_then(Value::as_str) == Some("rejected")
            {
                self.rejected_rate_limit = Some(info.clone());
            }
            return;
        }

        if msg_type == "stream_event" && is_root {
            if let Some(event) = msg.get("event") {
                self.handle_stream_event(event).await;
            }
            return;
        }

        if msg_type == "assistant" && is_root {
            self.handle_assistant_message(&msg);
            return;
        }

        if msg_type == "result" {
            self.handle_result(&msg).await;
        }
    }

    async fn handle_stream_event(&mut self, event: &Value) {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "message_start" => {
                let message = event.get("message");
                self.current_msg_id = message
                    .and_then(|m| m.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let model = message
                    .and_then(|m| m.get("model"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(m) = &model {
                    self.current_model = Some(m.clone());
                }
                if !self.current_msg_id.is_empty() {
                    self.streamed_ids.insert(self.current_msg_id.clone());
                    if let Some(usage) = message.and_then(|m| m.get("usage")) {
                        self.usage_by_msg
                            .entry(self.current_msg_id.clone())
                            .or_default()
                            .update_from(usage);
                    }
                }
                self.block_kinds.clear();
                self.offered_tool_calls.clear();
                self.text_accum.clear();
                self.thinking_accum.clear();
                self.tool_accum.clear();
                self.tool_order.clear();
                self.raw_wire.clear();
                self.stop_reason = None;
                if !self.started {
                    self.started = true;
                    let start_model = model.unwrap_or_else(|| self.requested_model.clone());
                    self.queue
                        .push_back(Ok(StreamEvent::Start { model: start_model }));
                }
            }
            "content_block_start" => {
                let index = event
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                let Some(block) = event.get("content_block") else {
                    return;
                };
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        self.block_kinds.insert(index, BlockKind::Text);
                        let text = block
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        self.text_accum.insert(index, text.clone());
                        if !text.is_empty() {
                            self.queue
                                .push_back(Ok(StreamEvent::Text { index, delta: text }));
                        }
                    }
                    "thinking" => {
                        self.block_kinds.insert(index, BlockKind::Thinking);
                        let thinking = block
                            .get("thinking")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        self.thinking_accum.insert(index, thinking.clone());
                        if !thinking.is_empty() {
                            self.queue.push_back(Ok(StreamEvent::Thinking {
                                index,
                                delta: thinking,
                            }));
                        }
                    }
                    "tool_use" => {
                        let wire_name = block.get("name").and_then(Value::as_str).unwrap_or("");
                        let id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if let Some(orig) = original_tool_name(wire_name, &self.tools) {
                            let orig_name = orig.to_string();
                            self.block_kinds.insert(index, BlockKind::ToolUse);
                            self.offered_tool_calls.push(id.clone());
                            self.tool_accum
                                .insert(index, (id.clone(), orig_name.clone(), String::new()));
                            self.queue.push_back(Ok(StreamEvent::ToolCallStart {
                                index,
                                id,
                                name: orig_name,
                            }));
                        } else {
                            self.block_kinds.insert(index, BlockKind::IgnoredTool);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let index = event
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                let Some(delta) = event.get("delta") else {
                    return;
                };
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            self.text_accum.entry(index).or_default().push_str(text);
                            self.queue.push_back(Ok(StreamEvent::Text {
                                index,
                                delta: text.to_string(),
                            }));
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(Value::as_str)
                            && !thinking.is_empty()
                        {
                            self.thinking_accum
                                .entry(index)
                                .or_default()
                                .push_str(thinking);
                            self.queue.push_back(Ok(StreamEvent::Thinking {
                                index,
                                delta: thinking.to_string(),
                            }));
                        }
                    }
                    "input_json_delta" => {
                        if matches!(self.block_kinds.get(&index), Some(BlockKind::ToolUse))
                            && let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                        {
                            if let Some((_, _, acc)) = self.tool_accum.get_mut(&index) {
                                acc.push_str(partial);
                            }
                            if !partial.is_empty() {
                                self.queue.push_back(Ok(StreamEvent::ToolCallInput {
                                    index,
                                    delta: partial.to_string(),
                                }));
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = event
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                if matches!(
                    self.block_kinds.get(&index),
                    Some(BlockKind::Text | BlockKind::Thinking | BlockKind::ToolUse)
                ) {
                    self.queue.push_back(Ok(StreamEvent::BlockEnd { index }));
                }
            }
            "message_delta" => {
                if !self.current_msg_id.is_empty()
                    && let Some(usage) = event.get("usage")
                {
                    self.usage_by_msg
                        .entry(self.current_msg_id.clone())
                        .or_default()
                        .update_from(usage);
                }
                if let Some(sr) = event
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.stop_reason = Some(sr.to_string());
                }
            }
            "message_stop" if !self.offered_tool_calls.is_empty() => {
                let completion = self.build_completion(StopReason::ToolUse);
                let usage = completion.usage;
                let waiting = self.offered_tool_calls.clone();
                self.park_live_session(waiting).await;
                self.queue.push_back(Ok(StreamEvent::Usage { usage }));
                self.queue.push_back(Ok(StreamEvent::Done {
                    completion: Box::new(completion),
                }));
                self.done = true;
            }
            _ => {}
        }
    }

    fn handle_assistant_message(&mut self, msg: &Value) {
        if let Some(err) = msg.get("error").and_then(Value::as_str) {
            self.assistant_error = Some(err.to_string());
            return;
        }
        let Some(inner) = msg.get("message") else {
            return;
        };
        let msg_id = inner
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(m) = inner.get("model").and_then(Value::as_str) {
            self.current_model = Some(m.to_string());
        }
        if !msg_id.is_empty()
            && let Some(usage) = inner.get("usage")
        {
            self.usage_by_msg
                .entry(msg_id.clone())
                .or_default()
                .update_from(usage);
        }
        let already_streamed = !msg_id.is_empty() && self.streamed_ids.contains(&msg_id);
        let Some(content) = inner.get("content").and_then(Value::as_array) else {
            return;
        };

        if !self.started {
            self.started = true;
            let model = self
                .current_model
                .clone()
                .unwrap_or_else(|| self.requested_model.clone());
            self.queue.push_back(Ok(StreamEvent::Start { model }));
        }

        self.raw_wire.extend(content.iter().cloned());
        if !already_streamed {
            self.text_accum.clear();
            self.thinking_accum.clear();
        }

        for (idx, block) in content.iter().enumerate() {
            let block_index = u32::try_from(idx).unwrap_or(u32::MAX);
            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    let text = block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !already_streamed {
                        self.text_accum.insert(block_index, text.clone());
                        if !text.is_empty() {
                            self.queue.push_back(Ok(StreamEvent::Text {
                                index: block_index,
                                delta: text,
                            }));
                        }
                        self.queue
                            .push_back(Ok(StreamEvent::BlockEnd { index: block_index }));
                    }
                }
                "thinking" => {
                    let thinking = block
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !already_streamed {
                        self.thinking_accum.insert(block_index, thinking.clone());
                        if !thinking.is_empty() {
                            self.queue.push_back(Ok(StreamEvent::Thinking {
                                index: block_index,
                                delta: thinking,
                            }));
                        }
                        self.queue
                            .push_back(Ok(StreamEvent::BlockEnd { index: block_index }));
                    }
                }
                "tool_use" => {
                    let wire_name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    let id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(orig) = original_tool_name(wire_name, &self.tools) {
                        let input = tool_input_from_cli(
                            block.get("input").cloned().unwrap_or_else(|| json!({})),
                        );
                        if !self.offered_tool_calls.contains(&id) {
                            self.offered_tool_calls.push(id.clone());
                        }
                        if let Some(existing) =
                            self.tool_order.iter_mut().find(|(eid, _, _)| eid == &id)
                        {
                            existing.2 = input.clone();
                        } else {
                            self.tool_order
                                .push((id.clone(), orig.to_string(), input.clone()));
                        }
                        if !already_streamed {
                            self.queue.push_back(Ok(StreamEvent::ToolCallStart {
                                index: block_index,
                                id,
                                name: orig.to_string(),
                            }));
                            self.queue.push_back(Ok(StreamEvent::ToolCallInput {
                                index: block_index,
                                delta: input.to_string(),
                            }));
                            self.queue
                                .push_back(Ok(StreamEvent::BlockEnd { index: block_index }));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    async fn handle_result(&mut self, msg: &Value) {
        let subtype = msg
            .get("subtype")
            .and_then(Value::as_str)
            .unwrap_or("success");
        let is_error = msg
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let api_status = msg
            .get("api_error_status")
            .and_then(Value::as_u64)
            .and_then(|s| u16::try_from(s).ok());
        let http_error = api_status.is_some_and(|s| s >= 400);

        if subtype != "success" || is_error || http_error {
            let err = self.map_result_error(msg, api_status);
            // Claude Code reports a failed request after whatever it streamed. Once the reply had
            // begun the provider may have done work it bills for, so the failure is a broken
            // stream of unknown cost, whatever caused it.
            let err = if self.started {
                LlmError::Stream {
                    message: format!(
                        "Claude Code reported an error part-way through the reply: {err}"
                    ),
                }
            } else {
                err
            };
            self.queue.push_back(Err(err));
            return;
        }

        if msg.get("num_turns").and_then(Value::as_u64) == Some(1)
            && let Some(usage) = msg.get("usage")
        {
            self.usage_by_msg
                .entry(if self.current_msg_id.is_empty() {
                    "result".to_string()
                } else {
                    self.current_msg_id.clone()
                })
                .or_default()
                .update_from(usage);
        }

        let stop_raw = msg
            .get("stop_reason")
            .and_then(Value::as_str)
            .or(self.stop_reason.as_deref());
        let stop = match stop_raw {
            Some("max_tokens") => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };
        let completion = self.build_completion(stop);
        let usage = completion.usage;
        self.park_live_session(Vec::new()).await;
        self.queue.push_back(Ok(StreamEvent::Usage { usage }));
        self.queue.push_back(Ok(StreamEvent::Done {
            completion: Box::new(completion),
        }));
        self.done = true;
    }

    fn map_result_error(&self, msg: &Value, api_status: Option<u16>) -> LlmError {
        let raw_text = msg
            .get("result")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                msg.get("errors").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            })
            .unwrap_or_default()
            .replace("Please run /login", "Run `claude auth login` in a terminal");

        let is_rate_limit = self.assistant_error.as_deref() == Some("rate_limit")
            || (self.rejected_rate_limit.is_some() && api_status == Some(429));
        if is_rate_limit {
            let window = self
                .rejected_rate_limit
                .as_ref()
                .and_then(|r| r.get("rateLimitType"))
                .and_then(Value::as_str)
                .map(|s| s.replace('_', " "));
            let base = if raw_text.trim().is_empty() {
                match window {
                    Some(w) => format!("Claude plan usage limit reached ({w})."),
                    None => "Claude plan usage limit reached.".to_string(),
                }
            } else {
                raw_text
            };
            return LlmError::Plan {
                connection: CONNECTION.to_string(),
                code: "plan_refused".to_string(),
                message: base,
            };
        }

        let is_auth = self.assistant_error.as_deref() == Some("authentication_failed")
            || api_status == Some(401)
            || raw_text.contains("claude auth login")
            || raw_text.to_ascii_lowercase().contains("not logged in");
        if is_auth {
            return LlmError::Auth {
                connection: CONNECTION.to_string(),
                status: api_status.unwrap_or(401),
            };
        }

        if let Some(status) = api_status {
            if status == 529 {
                return LlmError::Overloaded {
                    connection: CONNECTION.to_string(),
                    status,
                };
            }
            if status >= 500 {
                return LlmError::Server {
                    status,
                    message: if raw_text.trim().is_empty() {
                        format!("Anthropic returned HTTP {status} via Claude Code")
                    } else {
                        raw_text
                    },
                };
            }
            if status >= 400 {
                return LlmError::InvalidRequest {
                    status,
                    message: if raw_text.trim().is_empty() {
                        format!("Claude Code request failed (HTTP {status})")
                    } else {
                        raw_text
                    },
                };
            }
        }

        LlmError::Stream {
            message: if raw_text.trim().is_empty() {
                "Claude Code could not finish its reply".to_string()
            } else {
                raw_text
            },
        }
    }

    fn build_completion(&self, stop: StopReason) -> Completion {
        let mut blocks = Vec::new();
        for text in self.thinking_accum.values() {
            if !text.is_empty() {
                blocks.push(Block::Thinking { text: text.clone() });
            }
        }
        for text in self.text_accum.values() {
            if !text.is_empty() {
                blocks.push(Block::Text { text: text.clone() });
            }
        }
        if !self.tool_order.is_empty() {
            for (id, name, input) in &self.tool_order {
                blocks.push(Block::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                });
            }
        } else {
            for (id, name, raw_input) in self.tool_accum.values() {
                let input = serde_json::from_str::<Value>(raw_input)
                    .unwrap_or_else(|_| Value::String(raw_input.clone()));
                blocks.push(Block::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    input,
                });
            }
        }

        let usage = self.aggregate_usage();
        let advertised = self
            .process
            .as_ref()
            .map(ClaudeProcess::advertised_models)
            .unwrap_or(&[]);
        let actual_model = self
            .current_model
            .clone()
            .unwrap_or_else(|| self.requested_model.clone());
        let served_by =
            (!model_matches_requested(&self.requested_model, &actual_model, advertised))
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
                    usage: Some(usage),
                    stop: Some(stop.clone()),
                    ..MessageMeta::default()
                },
            },
            stop,
            usage,
            served_by,
        }
    }

    fn aggregate_usage(&self) -> Usage {
        let mut total = Usage::default();
        for item in self.usage_by_msg.values() {
            total.add(&Usage {
                input: item.input,
                output: item.output,
                cache_read: item.cache_read,
                cache_write: item.cache_write,
                reasoning: item.thinking,
                // Claude Code runs on a plan and does not report searches.
                web_searches: None,
            });
        }
        total
    }

    async fn park_live_session(&mut self, waiting_tool_ids: Vec<String>) {
        let Some(slot) = self.return_slot.take() else {
            self.process = None;
            return;
        };
        let Some(process) = self.process.take() else {
            return;
        };
        let mut guard = slot.lock().await;
        *guard = Some(LiveSession {
            process,
            launch_key: self.launch_key.clone(),
            sent: self.sent,
            synced_len: self.next_synced_len,
            waiting_tool_ids,
        });
    }
}
