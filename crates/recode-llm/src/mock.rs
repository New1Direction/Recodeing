//! A scripted provider for tests, family `mock`. It never touches the network.
//!
//! A [`MockScript`] holds **rules** and **steps**. For each request the mock:
//!
//! 1. records the request (read it back with [`MockProvider::requests`]);
//! 2. takes the first rule that matches and still has uses left; if none matches, takes the next
//!    unused step;
//! 3. plays that [`MockStep`]: waits `delay_ms`, then either fails with the scripted error or
//!    streams the reply as several deltas and ends with `Done`.
//!
//! When no rule matches and every step is used, the request fails at once with
//! `LlmError::Stream` saying the script ran out. It never hangs.
//!
//! Build a script in code ([`MockScript::new`], [`MockStep`]'s builder methods) or load one from
//! a JSON file ([`MockProvider::from_file`]); a `mock` connection in settings names its file in
//! `script`. The file format, `recode-mock@v1`, is documented in `INTERFACE.md` next to this
//! file, with a full example in `tests/fixtures/mock-script.json`.
//!
//! # Limits
//!
//! - The mock proves plumbing, not model quality.
//! - `usage` is whatever the script says. Without it every count is unknown (`None`), never zero.
//! - `from_file` reads the file with blocking I/O. Call it at start-up or from `spawn_blocking`.
//! - Rules look only at the last user message of the request.
//! - A tool call input can name only one earlier value, the patch review ID, through
//!   [`REVIEW_ID_PLACEHOLDER`]. It is read from the text of the last user message's tool results.

use crate::json::{ToolInput, split_text};
use async_trait::async_trait;
use futures_util::stream;
use recode_core::content::MessageMeta;
use recode_core::{
    Block, CancellationToken, Completion, EventStream, LlmError, Message, MessageId, ModelCaps,
    ModelRequest, Origin, Part, Provider, Role, StopReason, StreamEvent, Usage,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// The wire family name.
pub const FAMILY: &str = "mock";
/// The version tag a script file must carry in `format`.
pub const SCRIPT_FORMAT: &str = "recode-mock@v1";

const DEFAULT_CHUNKS: u32 = 3;

/// A string in a scripted tool call's input that is exactly this is replaced, before the call is
/// sent, with the review ID in the tool results of the request's last user message.
pub const REVIEW_ID_PLACEHOLDER: &str = "$review_id";
/// What the `patch` tool prints before the review ID of a preview.
const REVIEW_ID_LABEL: &str = "Review ID: ";
/// A review ID is this many lowercase hexadecimal characters.
const REVIEW_ID_LEN: usize = 64;

/// Every error code a script may name. They are the stable codes of `LlmError`.
pub const ERROR_CODES: [&str; 15] = [
    "no_credentials",
    "auth_failed",
    "rate_limited",
    "overloaded",
    "invalid_request",
    "context_overflow",
    "provider_error",
    "network_error",
    "timeout",
    "stream_error",
    "outcome_unknown",
    "cancelled",
    "unknown_model",
    "routing_error",
    "plan_refused",
];

/// Rules and steps for one mock connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockScript {
    /// Must be `recode-mock@v1`.
    pub format: String,
    /// Checked first, in order, on every request.
    #[serde(default)]
    pub rules: Vec<MockRule>,
    /// Used once each, in order, by requests no rule matched.
    #[serde(default)]
    pub steps: Vec<MockStep>,
    /// What `Provider::caps` answers for every model. Absent means empty caps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<ModelCaps>,
}

impl Default for MockScript {
    fn default() -> Self {
        Self::new()
    }
}

impl MockScript {
    /// An empty script.
    pub fn new() -> Self {
        Self {
            format: SCRIPT_FORMAT.to_string(),
            rules: Vec::new(),
            steps: Vec::new(),
            caps: None,
        }
    }

    /// Add a step.
    pub fn step(mut self, step: MockStep) -> Self {
        self.steps.push(step);
        self
    }

    /// Add a rule.
    pub fn rule(mut self, rule: MockRule) -> Self {
        self.rules.push(rule);
        self
    }

    /// Set the caps every model reports.
    pub fn with_caps(mut self, caps: ModelCaps) -> Self {
        self.caps = Some(caps);
        self
    }

    /// Parse a script from JSON text and check it.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let script: MockScript = serde_json::from_str(text).map_err(|error| error.to_string())?;
        script.validate()?;
        Ok(script)
    }

    /// Check the version tag and every error code.
    pub fn validate(&self) -> Result<(), String> {
        if self.format != SCRIPT_FORMAT {
            return Err(format!(
                "`format` is `{}`; this build reads `{SCRIPT_FORMAT}`",
                self.format
            ));
        }
        let replies = self
            .steps
            .iter()
            .chain(self.rules.iter().map(|rule| &rule.reply));
        for step in replies {
            if let Some(error) = &step.error
                && !ERROR_CODES.contains(&error.code.as_str())
            {
                return Err(format!(
                    "`{}` is not an error code; use one of: {}",
                    error.code,
                    ERROR_CODES.join(", ")
                ));
            }
        }
        Ok(())
    }
}

/// "When the last user message looks like this, reply with that."
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MockRule {
    /// Matches when the text of the last user message contains this. Tool results are not text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_contains: Option<String>,
    /// Matches when a tool result in the last user message contains this in its text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_result_contains: Option<String>,
    /// How many requests this rule may answer. Absent means any number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<u32>,
    /// What to reply.
    pub reply: MockStep,
}

impl MockRule {
    /// A rule that fires when the last user message's text contains `needle`.
    pub fn when_user_says(needle: impl Into<String>, reply: MockStep) -> Self {
        Self {
            user_contains: Some(needle.into()),
            reply,
            ..Self::default()
        }
    }

    /// A rule that fires when a tool result in the last user message contains `needle`.
    pub fn when_tool_result_has(needle: impl Into<String>, reply: MockStep) -> Self {
        Self {
            tool_result_contains: Some(needle.into()),
            reply,
            ..Self::default()
        }
    }

    /// Let the rule fire at most `times` times.
    pub fn times(mut self, times: u32) -> Self {
        self.times = Some(times);
        self
    }

    /// A rule with no condition matches every request.
    fn matches(&self, request: &ModelRequest) -> bool {
        let last = last_user_message(request);
        let user_ok = self.user_contains.as_ref().is_none_or(|needle| {
            last.is_some_and(|message| message.text().contains(needle.as_str()))
        });
        let result_ok = self.tool_result_contains.as_ref().is_none_or(|needle| {
            last.is_some_and(|message| tool_result_text(message).contains(needle.as_str()))
        });
        user_ok && result_ok
    }
}

/// One scripted tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockToolCall {
    /// The call id. Absent means `mock_call_<request number>_<position>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The tool to call.
    pub name: String,
    /// The input. An object is a normal call. A JSON string is streamed as that raw text and
    /// reported as a call whose input did not parse, which is how to test that path.
    #[serde(default = "empty_object")]
    pub input: Value,
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// A scripted failure.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MockError {
    /// One of [`ERROR_CODES`].
    pub code: String,
    /// The error text, for the codes that carry one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// HTTP status for the codes that carry one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// For `rate_limited`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// `false`: `stream()` itself fails. `true`: the stream starts, sends about half the reply,
    /// then ends with the error.
    pub mid_stream: bool,
}

impl MockError {
    /// A failure with this code, returned by `stream()` itself.
    pub fn code(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            ..Self::default()
        }
    }

    fn to_llm_error(&self, connection: &str, model: &str) -> LlmError {
        let connection = connection.to_string();
        let message = self
            .message
            .clone()
            .unwrap_or_else(|| "scripted by the mock provider".to_string());
        match self.code.as_str() {
            "no_credentials" => LlmError::NoCredentials {
                connection,
                hint: message,
            },
            "auth_failed" => LlmError::Auth {
                connection,
                status: self.status.unwrap_or(401),
            },
            "rate_limited" => LlmError::RateLimited {
                connection,
                retry_after_ms: self.retry_after_ms,
            },
            "overloaded" => LlmError::Overloaded {
                connection,
                status: self.status.unwrap_or(529),
            },
            "invalid_request" => LlmError::InvalidRequest {
                status: self.status.unwrap_or(400),
                message,
            },
            "context_overflow" => LlmError::ContextOverflow { message },
            "provider_error" => LlmError::Server {
                status: self.status.unwrap_or(500),
                message,
            },
            "network_error" => LlmError::Network {
                connection,
                message,
            },
            "timeout" => LlmError::Timeout {
                connection,
                idle_ms: 0,
            },
            "outcome_unknown" => LlmError::Incomplete,
            "cancelled" => LlmError::Cancelled,
            "unknown_model" => LlmError::UnknownModel {
                connection,
                model: model.to_string(),
            },
            "routing_error" => LlmError::Routing(message),
            "plan_refused" => LlmError::Plan {
                connection,
                code: "scripted".to_string(),
                message,
            },
            "stream_error" => LlmError::Stream { message },
            other => LlmError::Stream {
                message: format!("the mock script names an unknown error code `{other}`"),
            },
        }
    }
}

/// One scripted reply. Every field is optional; an empty step is an empty reply that ends the
/// turn.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MockStep {
    /// The reply text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Reasoning, streamed before the text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Tool calls, streamed after the text.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<MockToolCall>,
    /// Token counts to report. Absent means unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Why the reply ends. Absent means `tool_use` when there are tool calls, else `end_turn`.
    /// In a file this is a name (`"max_tokens"`) or the full object (`{"reason": "refusal",
    /// "category": "cyber"}`).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "stop_from_name_or_object"
    )]
    pub stop: Option<StopReason>,
    /// Fail instead of replying.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<MockError>,
    /// Wait this long before anything is sent.
    pub delay_ms: u64,
    /// Wait this long before each delta.
    pub chunk_delay_ms: u64,
    /// Append the text of the last user message to `text`.
    pub echo: bool,
    /// How many deltas each piece of text is cut into. Absent means 3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunks: Option<u32>,
}

fn stop_from_name_or_object<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<StopReason>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Spec {
        Name(String),
        Full(StopReason),
    }
    Ok(match Option::<Spec>::deserialize(deserializer)? {
        None => None,
        Some(Spec::Full(stop)) => Some(stop),
        Some(Spec::Name(name)) => Some(match name.as_str() {
            "end_turn" => StopReason::EndTurn,
            "tool_use" => StopReason::ToolUse,
            "max_tokens" => StopReason::MaxTokens,
            "pause_turn" => StopReason::PauseTurn,
            "cancelled" => StopReason::Cancelled,
            "refusal" => StopReason::Refusal {
                category: None,
                explanation: None,
            },
            _ => StopReason::Other { name },
        }),
    })
}

impl MockStep {
    /// Reply with `text`.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::default()
        }
    }

    /// Reply with the text of the last user message.
    pub fn echo() -> Self {
        Self {
            echo: true,
            ..Self::default()
        }
    }

    /// Reply with one tool call and nothing else.
    pub fn tool(name: impl Into<String>, input: Value) -> Self {
        Self::default().tool_call(name, input)
    }

    /// Fail with `error`.
    pub fn fail(error: MockError) -> Self {
        Self {
            error: Some(error),
            ..Self::default()
        }
    }

    /// Fail with the scripted equivalent of `error`: same code, message, status and wait.
    pub fn fail_with(error: &LlmError) -> Self {
        use recode_core::Coded;
        let (status, retry_after_ms, message) = match error {
            LlmError::Auth { status, .. } | LlmError::Overloaded { status, .. } => {
                (Some(*status), None, None)
            }
            LlmError::RateLimited { retry_after_ms, .. } => (None, *retry_after_ms, None),
            LlmError::InvalidRequest { status, message } | LlmError::Server { status, message } => {
                (Some(*status), None, Some(message.clone()))
            }
            LlmError::NoCredentials { hint, .. } => (None, None, Some(hint.clone())),
            LlmError::ContextOverflow { message }
            | LlmError::Network { message, .. }
            | LlmError::Stream { message } => (None, None, Some(message.clone())),
            LlmError::Routing(message) | LlmError::Plan { message, .. } => {
                (None, None, Some(message.clone()))
            }
            LlmError::Timeout { .. }
            | LlmError::Incomplete
            | LlmError::Cancelled
            | LlmError::UnknownModel { .. } => (None, None, None),
        };
        Self::fail(MockError {
            code: error.code().to_string(),
            message,
            status,
            retry_after_ms,
            mid_stream: false,
        })
    }

    /// Add reasoning.
    pub fn with_reasoning(mut self, reasoning: impl Into<String>) -> Self {
        self.reasoning = Some(reasoning.into());
        self
    }

    /// Add a tool call with a generated id.
    pub fn tool_call(mut self, name: impl Into<String>, input: Value) -> Self {
        self.tool_calls.push(MockToolCall {
            id: None,
            name: name.into(),
            input,
        });
        self
    }

    /// Add a tool call with a chosen id.
    pub fn tool_call_with_id(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        input: Value,
    ) -> Self {
        self.tool_calls.push(MockToolCall {
            id: Some(id.into()),
            name: name.into(),
            input,
        });
        self
    }

    /// Report these token counts.
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = Some(usage);
        self
    }

    /// End the reply for this reason.
    pub fn with_stop(mut self, stop: StopReason) -> Self {
        self.stop = Some(stop);
        self
    }

    /// Wait before anything is sent.
    pub fn after_ms(mut self, delay_ms: u64) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    /// Wait before each delta.
    pub fn chunk_every_ms(mut self, chunk_delay_ms: u64) -> Self {
        self.chunk_delay_ms = chunk_delay_ms;
        self
    }

    /// Cut each piece of text into this many deltas.
    pub fn in_chunks(mut self, chunks: u32) -> Self {
        self.chunks = Some(chunks);
        self
    }
}

fn last_user_message(request: &ModelRequest) -> Option<&Message> {
    request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
}

fn tool_result_text(message: &Message) -> String {
    let mut out = String::new();
    for block in &message.blocks {
        if let Block::ToolResult { parts, .. } = block {
            for part in parts {
                if let Part::Text { text } = part {
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// Every different review ID printed in `text`, in order of first appearance.
fn review_ids(text: &str) -> Vec<&str> {
    let mut ids: Vec<&str> = Vec::new();
    for (at, label) in text.match_indices(REVIEW_ID_LABEL) {
        let start = at + label.len();
        let Some(id) = text.get(start..start + REVIEW_ID_LEN) else {
            continue;
        };
        let is_id = id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if is_id && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

fn has_review_id_placeholder(value: &Value) -> bool {
    match value {
        Value::String(text) => text == REVIEW_ID_PLACEHOLDER,
        Value::Array(items) => items.iter().any(has_review_id_placeholder),
        Value::Object(fields) => fields.values().any(has_review_id_placeholder),
        _ => false,
    }
}

fn fill_review_id_placeholder(value: &Value, id: &str) -> Value {
    match value {
        Value::String(text) if text == REVIEW_ID_PLACEHOLDER => Value::String(id.to_string()),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| fill_review_id_placeholder(item, id))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, field)| (key.clone(), fill_review_id_placeholder(field, id)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `step` with [`REVIEW_ID_PLACEHOLDER`] in its tool call inputs replaced by the one review ID
/// in the last user message's tool results. A string input is raw text and is left as it is.
/// Fails, instead of sending the placeholder, when that message holds no review ID or several.
fn fill_review_id(
    step: MockStep,
    request: &ModelRequest,
    connection: &str,
    number: usize,
) -> Result<MockStep, LlmError> {
    let wanted =
        |call: &MockToolCall| !call.input.is_string() && has_review_id_placeholder(&call.input);
    if !step.tool_calls.iter().any(wanted) {
        return Ok(step);
    }
    let results = last_user_message(request)
        .map(tool_result_text)
        .unwrap_or_default();
    let id = match review_ids(&results).as_slice() {
        [id] => id.to_string(),
        [] => {
            return Err(LlmError::Stream {
                message: format!(
                    "the mock script for `{connection}`: request {number} uses `{REVIEW_ID_PLACEHOLDER}`, but the tool results in its last user message hold no review ID; script a patch with dry_run true in the step before"
                ),
            });
        }
        several => {
            return Err(LlmError::Stream {
                message: format!(
                    "the mock script for `{connection}`: request {number} uses `{REVIEW_ID_PLACEHOLDER}`, but the tool results in its last user message hold {} different review IDs; it needs exactly one",
                    several.len()
                ),
            });
        }
    };
    let tool_calls = step
        .tool_calls
        .iter()
        .map(|call| MockToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            input: if wanted(call) {
                fill_review_id_placeholder(&call.input, &id)
            } else {
                call.input.clone()
            },
        })
        .collect();
    Ok(MockStep { tool_calls, ..step })
}

#[derive(Debug, Default)]
struct State {
    next_step: usize,
    rule_uses: Vec<u32>,
    requests: Vec<ModelRequest>,
}

#[derive(Debug)]
struct Inner {
    connection: String,
    script: MockScript,
    state: Mutex<State>,
}

/// The scripted provider. Cloning gives another handle to the same script and the same record of
/// requests, so a test can hand one clone to the agent and keep one to inspect.
#[derive(Clone, Debug)]
pub struct MockProvider {
    inner: Arc<Inner>,
    scratch_dir: Option<std::path::PathBuf>,
}

impl MockProvider {
    /// A mock for the connection named `connection`, playing `script`.
    pub fn new(connection: impl Into<String>, script: MockScript) -> Self {
        let rule_uses = vec![0; script.rules.len()];
        Self {
            scratch_dir: None,
            inner: Arc::new(Inner {
                connection: connection.into(),
                script,
                state: Mutex::new(State {
                    rule_uses,
                    ..State::default()
                }),
            }),
        }
    }

    /// A mock that plays `steps` in order.
    pub fn with_steps(connection: impl Into<String>, steps: Vec<MockStep>) -> Self {
        Self::new(
            connection,
            MockScript {
                steps,
                ..MockScript::new()
            },
        )
    }

    /// The same mock, reporting `dir` as its scratch folder, as a connection whose model was
    /// told of one does. The mock neither makes nor removes the folder.
    pub fn with_scratch_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.scratch_dir = Some(dir);
        self
    }

    /// A mock from JSON text in the `recode-mock@v1` format.
    pub fn from_json(connection: impl Into<String>, text: &str) -> Result<Self, LlmError> {
        let connection = connection.into();
        let script = MockScript::from_json(text).map_err(|problem| {
            LlmError::Routing(format!("mock script for `{connection}`: {problem}"))
        })?;
        Ok(Self::new(connection, script))
    }

    /// A mock from a script file. Blocking file I/O: call it at start-up or from
    /// `spawn_blocking`.
    pub fn from_file(connection: impl Into<String>, path: &Path) -> Result<Self, LlmError> {
        let connection = connection.into();
        let text = std::fs::read_to_string(path).map_err(|error| {
            LlmError::Routing(format!(
                "mock script for `{connection}`: cannot read {}: {error}",
                path.display()
            ))
        })?;
        let script = MockScript::from_json(&text).map_err(|problem| {
            LlmError::Routing(format!(
                "mock script for `{connection}` ({}): {problem}",
                path.display()
            ))
        })?;
        Ok(Self::new(connection, script))
    }

    /// Every request received so far, oldest first.
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.state().requests.clone()
    }

    /// How many requests have been received.
    pub fn request_count(&self) -> usize {
        self.state().requests.len()
    }

    /// The most recent request.
    pub fn last_request(&self) -> Option<ModelRequest> {
        self.state().requests.last().cloned()
    }

    /// Steps not used yet.
    pub fn remaining_steps(&self) -> usize {
        let used = self.state().next_step;
        self.inner.script.steps.len().saturating_sub(used)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // A panic in another test thread while it held the lock must not hide this thread's
        // result; the data is plain counters and a list, valid at every point.
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Record the request and pick its reply. Returns the request's number, counting from 1.
    fn choose(&self, request: &ModelRequest) -> Result<(usize, MockStep), LlmError> {
        let script = &self.inner.script;
        let mut state = self.state();
        state.requests.push(request.clone());
        let number = state.requests.len();
        // `rule_uses` was created with one counter per rule, so `index` is always in range.
        for (index, rule) in script.rules.iter().enumerate() {
            let uses_left = rule
                .times
                .is_none_or(|times| state.rule_uses[index] < times);
            if uses_left && rule.matches(request) {
                state.rule_uses[index] += 1;
                return Ok((number, rule.reply.clone()));
            }
        }
        match script.steps.get(state.next_step) {
            Some(step) => {
                state.next_step += 1;
                Ok((number, step.clone()))
            }
            None => Err(LlmError::Stream {
                message: format!(
                    "the mock script for `{}` ran out: request {number} matched none of its {} rule(s) and all {} step(s) are used",
                    self.inner.connection,
                    script.rules.len(),
                    script.steps.len()
                ),
            }),
        }
    }
}

/// One thing the mock stream will yield, and whether to pause before it.
struct Planned {
    item: Result<StreamEvent, LlmError>,
    is_delta: bool,
}

fn plan(connection: &str, request: &ModelRequest, number: usize, step: &MockStep) -> Vec<Planned> {
    let chunks = step.chunks.unwrap_or(DEFAULT_CHUNKS).max(1) as usize;
    let mut planned: Vec<Planned> = Vec::new();
    let event = |event: StreamEvent, is_delta: bool| Planned {
        item: Ok(event),
        is_delta,
    };
    planned.push(event(
        StreamEvent::Start {
            model: request.model.clone(),
        },
        false,
    ));

    let mut blocks: Vec<Block> = Vec::new();
    let mut index: u32 = 0;

    if let Some(reasoning) = step.reasoning.as_ref().filter(|text| !text.is_empty()) {
        for delta in split_text(reasoning, chunks) {
            planned.push(event(StreamEvent::Thinking { index, delta }, true));
        }
        planned.push(event(StreamEvent::BlockEnd { index }, false));
        blocks.push(Block::Thinking {
            text: reasoning.clone(),
        });
        index += 1;
    }

    let mut text = step.text.clone().unwrap_or_default();
    if step.echo
        && let Some(message) = last_user_message(request)
    {
        text.push_str(&message.text());
    }
    if !text.is_empty() {
        for delta in split_text(&text, chunks) {
            planned.push(event(StreamEvent::Text { index, delta }, true));
        }
        planned.push(event(StreamEvent::BlockEnd { index }, false));
        blocks.push(Block::Text { text });
        index += 1;
    }

    for (position, call) in step.tool_calls.iter().enumerate() {
        let id = call
            .id
            .clone()
            .unwrap_or_else(|| format!("mock_call_{number}_{}", position + 1));
        planned.push(event(
            StreamEvent::ToolCallStart {
                index,
                id: id.clone(),
                name: call.name.clone(),
            },
            false,
        ));
        // A string input is raw text to stream as it is; anything else is serialized.
        let raw = match &call.input {
            Value::String(raw) => raw.clone(),
            other => other.to_string(),
        };
        for delta in split_text(&raw, chunks) {
            planned.push(event(StreamEvent::ToolCallInput { index, delta }, true));
        }
        planned.push(event(StreamEvent::BlockEnd { index }, false));
        blocks.push(Block::ToolCall {
            id,
            name: call.name.clone(),
            input: ToolInput::parse(&raw).block_input(),
        });
        index += 1;
    }

    if let Some(error) = step.error.as_ref().filter(|error| error.mid_stream) {
        // Keep the start and about half of what would have been streamed, then fail.
        let keep = 1 + (planned.len() - 1) / 2;
        planned.truncate(keep);
        planned.push(Planned {
            item: Err(error.to_llm_error(connection, &request.model)),
            is_delta: false,
        });
        return planned;
    }

    let usage = step.usage.unwrap_or_default();
    if step.usage.is_some() {
        planned.push(event(StreamEvent::Usage { usage }, false));
    }
    let has_calls = blocks
        .iter()
        .any(|block| matches!(block, Block::ToolCall { .. }));
    let stop = step.stop.clone().unwrap_or(if has_calls {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    });
    // Blocks always serialize; `Null` only if that ever stops being true.
    let wire = serde_json::to_value(&blocks).unwrap_or(Value::Null);
    let completion = Completion {
        message: Message {
            id: MessageId::new(),
            role: Role::Assistant,
            blocks,
            origin: Some(Origin {
                family: FAMILY.to_string(),
                model: request.model.clone(),
                wire,
            }),
            meta: MessageMeta {
                usage: Some(usage),
                stop: Some(stop.clone()),
                ..MessageMeta::default()
            },
        },
        stop,
        usage,
        served_by: None,
    };
    planned.push(event(
        StreamEvent::Done {
            completion: Box::new(completion),
        },
        false,
    ));
    planned
}

async fn pause(duration_ms: u64, cancel: &CancellationToken) -> Result<(), LlmError> {
    if cancel.is_cancelled() {
        return Err(LlmError::Cancelled);
    }
    if duration_ms == 0 {
        return Ok(());
    }
    tokio::select! {
        _ = cancel.cancelled() => Err(LlmError::Cancelled),
        _ = tokio::time::sleep(Duration::from_millis(duration_ms)) => Ok(()),
    }
}

#[async_trait]
impl Provider for MockProvider {
    fn family(&self) -> &'static str {
        FAMILY
    }

    fn connection(&self) -> &str {
        &self.inner.connection
    }

    fn caps(&self, _model: &str) -> ModelCaps {
        self.inner.script.caps.clone().unwrap_or_default()
    }

    fn scratch_dir(&self) -> Option<&Path> {
        self.scratch_dir.as_deref()
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let (number, step) = self.choose(&request)?;
        pause(step.delay_ms, &cancel).await?;
        if let Some(error) = step.error.as_ref().filter(|error| !error.mid_stream) {
            return Err(error.to_llm_error(&self.inner.connection, &request.model));
        }
        let step = fill_review_id(step, &request, &self.inner.connection, number)?;
        let planned: VecDeque<Planned> =
            plan(&self.inner.connection, &request, number, &step).into();
        let chunk_delay_ms = step.chunk_delay_ms;
        let state = (planned, cancel, false);
        Ok(Box::pin(stream::unfold(
            state,
            move |(mut planned, cancel, ended)| async move {
                if ended {
                    return None;
                }
                let next = planned.pop_front()?;
                let wait = if next.is_delta { chunk_delay_ms } else { 0 };
                if let Err(error) = pause(wait, &cancel).await {
                    return Some((Err(error), (planned, cancel, true)));
                }
                let ended = next.item.is_err();
                Some((next.item, (planned, cancel, ended)))
            },
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drain;
    use futures_util::StreamExt;
    use recode_core::{Channel, Coded};
    use serde_json::json;

    fn request(messages: Vec<Message>) -> ModelRequest {
        ModelRequest::simple("mock-model", Channel::Main, "system", messages)
    }

    fn ask(text: &str) -> ModelRequest {
        request(vec![Message::user(text)])
    }

    async fn events(mock: &MockProvider, request: ModelRequest) -> Vec<StreamEvent> {
        let mut stream = mock
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event.unwrap());
        }
        events
    }

    async fn reply(mock: &MockProvider, request: ModelRequest) -> Completion {
        let stream = mock
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        drain(stream).await.unwrap()
    }

    #[tokio::test]
    async fn text_streams_in_several_chunks_and_ends_with_done() {
        let mock = MockProvider::with_steps("mock", vec![MockStep::text("Hello from the mock.")]);
        let events = events(&mock, ask("hi")).await;
        assert_eq!(
            events[0],
            StreamEvent::Start {
                model: "mock-model".into()
            }
        );
        let deltas: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::Text { delta, index: 0 } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(deltas.len(), 3);
        assert_eq!(deltas.concat(), "Hello from the mock.");
        assert!(events.contains(&StreamEvent::BlockEnd { index: 0 }));
        let Some(StreamEvent::Done { completion }) = events.last() else {
            panic!("no Done: {events:?}");
        };
        assert_eq!(completion.message.text(), "Hello from the mock.");
        assert_eq!(completion.stop, StopReason::EndTurn);
        assert_eq!(completion.usage, Usage::default());
        let origin = completion.message.origin.as_ref().unwrap();
        assert_eq!(origin.family, "mock");
        assert_eq!(origin.model, "mock-model");
        assert_eq!(
            origin.wire,
            json!([{"type": "text", "text": "Hello from the mock."}])
        );
        // Usage was not scripted, so no usage event claims a number.
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, StreamEvent::Usage { .. }))
        );
    }

    #[tokio::test]
    async fn reasoning_tool_calls_usage_and_stop() {
        let usage = Usage {
            input: Some(120),
            output: Some(30),
            cache_read: Some(1000),
            ..Usage::default()
        };
        let mock = MockProvider::with_steps(
            "mock",
            vec![
                MockStep::text("Reading both.")
                    .with_reasoning("Two files, read in parallel.")
                    .tool_call("read_file", json!({"path": "a.rs"}))
                    .tool_call_with_id("call_b", "read_file", json!({"path": "b.rs"}))
                    .with_usage(usage),
            ],
        );
        let events = events(&mock, ask("read a and b")).await;
        let kinds: Vec<String> = events
            .iter()
            .map(|event| match event {
                StreamEvent::Start { .. } => "start".to_string(),
                StreamEvent::Thinking { index, .. } => format!("thinking{index}"),
                StreamEvent::Text { index, .. } => format!("text{index}"),
                StreamEvent::ToolCallStart { index, id, .. } => format!("call{index}:{id}"),
                StreamEvent::ToolCallInput { index, .. } => format!("input{index}"),
                StreamEvent::BlockEnd { index } => format!("end{index}"),
                StreamEvent::Usage { .. } => "usage".to_string(),
                StreamEvent::Repair { .. } => "repair".to_string(),
                StreamEvent::Done { .. } => "done".to_string(),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "start",
                "thinking0",
                "thinking0",
                "thinking0",
                "end0",
                "text1",
                "text1",
                "text1",
                "end1",
                "call2:mock_call_1_1",
                "input2",
                "input2",
                "input2",
                "end2",
                "call3:call_b",
                "input3",
                "input3",
                "input3",
                "end3",
                "usage",
                "done"
            ]
        );
        let fragments: String = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolCallInput { index: 2, delta } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(fragments, r#"{"path":"a.rs"}"#);
        let Some(StreamEvent::Done { completion }) = events.last() else {
            panic!("no Done");
        };
        assert_eq!(completion.stop, StopReason::ToolUse);
        assert_eq!(completion.usage, usage);
        let calls = completion.message.tool_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "mock_call_1_1");
        assert_eq!(calls[1].input, json!({"path": "b.rs"}));
        assert_eq!(
            completion.message.blocks[0],
            Block::Thinking {
                text: "Two files, read in parallel.".into()
            }
        );
    }

    #[tokio::test]
    async fn echo_repeats_the_last_user_text() {
        let mock = MockProvider::with_steps(
            "mock",
            vec![
                MockStep::echo(),
                MockStep {
                    text: Some("You said: ".into()),
                    echo: true,
                    ..MockStep::default()
                },
            ],
        );
        let first = reply(
            &mock,
            request(vec![
                Message::user("first"),
                Message::assistant(vec![Block::text("ok")]),
                Message::user("the second thing"),
            ]),
        )
        .await;
        assert_eq!(first.message.text(), "the second thing");
        let second = reply(&mock, ask("ping")).await;
        assert_eq!(second.message.text(), "You said: ping");
    }

    #[tokio::test]
    async fn steps_run_out_with_a_clear_error() {
        let mock = MockProvider::with_steps("scripted", vec![MockStep::text("only one")]);
        assert_eq!(mock.remaining_steps(), 1);
        reply(&mock, ask("one")).await;
        assert_eq!(mock.remaining_steps(), 0);
        let error = match mock.stream(ask("two"), CancellationToken::new()).await {
            Err(error) => error,
            Ok(_) => panic!("expected an error"),
        };
        let text = error.to_string();
        assert!(matches!(error, LlmError::Stream { .. }), "{error:?}");
        assert!(text.contains("ran out"), "{text}");
        assert!(text.contains("scripted"), "{text}");
        assert!(text.contains("request 2"), "{text}");
        // The failed request is still on record.
        assert_eq!(mock.request_count(), 2);
    }

    #[tokio::test]
    async fn rules_script_a_multi_turn_tool_loop() {
        let script = MockScript::new()
            .rule(MockRule::when_user_says(
                "list the files",
                MockStep::tool("list_files", json!({"path": "."})),
            ))
            .rule(MockRule::when_tool_result_has(
                "main.rs",
                MockStep::text("There is one file: main.rs."),
            ))
            .rule(MockRule::when_user_says("ping", MockStep::text("pong")).times(1))
            .step(MockStep::text("fallback step"));
        let mock = MockProvider::new("mock", script);

        // Turn 1: the user asks, the rule answers with a tool call.
        let user = Message::user("please list the files");
        let first = reply(&mock, request(vec![user.clone()])).await;
        assert_eq!(first.stop, StopReason::ToolUse);
        let call = first.message.tool_calls().remove(0);
        assert_eq!(call.name, "list_files");

        // Turn 2: the tool result comes back; the last user message is now the results message,
        // so the first rule no longer matches and the second one does.
        let results =
            Message::tool_results(vec![Block::tool_result_text(&call.id, "main.rs\n", false)]);
        let second = reply(&mock, request(vec![user, first.message.clone(), results])).await;
        assert_eq!(second.message.text(), "There is one file: main.rs.");
        assert_eq!(second.stop, StopReason::EndTurn);

        // A rule with `times` stops matching; then the steps are used.
        assert_eq!(reply(&mock, ask("ping")).await.message.text(), "pong");
        assert_eq!(
            reply(&mock, ask("ping")).await.message.text(),
            "fallback step"
        );
        assert_eq!(mock.request_count(), 4);
    }

    fn preview_result(call_id: &str, review_id: &str) -> Block {
        Block::tool_result_text(
            call_id,
            format!(
                "No file contents were written.\nReview ID: {review_id}\nDiff bytes 0..9 of 9."
            ),
            false,
        )
    }

    #[tokio::test]
    async fn review_id_placeholder_takes_the_id_from_the_last_tool_results() {
        let id = "0123456789abcdef".repeat(4);
        let mock = MockProvider::with_steps(
            "mock",
            vec![MockStep::tool(
                "patch",
                json!({
                    "dry_run": false,
                    "review_id": "$review_id",
                    "notes": ["$review_id", "only an exact match: $review_id"]
                }),
            )],
        );
        let results = Message::tool_results(vec![
            Block::tool_result_text("call_read", "first and third\n", false),
            preview_result("call_preview", &id),
        ]);
        let completion = reply(&mock, request(vec![Message::user("edit"), results])).await;
        let call = completion.message.tool_calls().remove(0);
        assert_eq!(
            call.input,
            json!({
                "dry_run": false,
                "review_id": id,
                "notes": [id, "only an exact match: $review_id"]
            })
        );
    }

    #[tokio::test]
    async fn review_id_placeholder_fails_the_request_when_the_last_results_hold_no_one_id() {
        let first = "a".repeat(64);
        let second = "b".repeat(64);
        let step = || {
            MockStep::tool(
                "patch",
                json!({"dry_run": false, "review_id": "$review_id"}),
            )
        };
        let mock = MockProvider::with_steps("scripted", vec![step(), step()]);

        // The ID is in an older message, not in the last one.
        let older = Message::tool_results(vec![preview_result("call_1", &first)]);
        let last = Message::tool_results(vec![Block::tool_result_text("call_2", "ok", false)]);
        let no_id = request(vec![
            older,
            Message::assistant(vec![Block::text("next")]),
            last,
        ]);
        let error = match mock.stream(no_id, CancellationToken::new()).await {
            Err(error) => error,
            Ok(_) => panic!("expected an error"),
        };
        assert_eq!(error.code(), "stream_error");
        let text = error.to_string();
        assert!(text.contains("$review_id"), "{text}");
        assert!(text.contains("no review ID"), "{text}");
        assert!(text.contains("scripted"), "{text}");

        // Two different IDs in the last message: which one is meant is not clear.
        let two = Message::tool_results(vec![
            preview_result("call_3", &first),
            preview_result("call_4", &second),
        ]);
        let error = match mock
            .stream(request(vec![two]), CancellationToken::new())
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("expected an error"),
        };
        assert_eq!(error.code(), "stream_error");
        assert!(
            error.to_string().contains("2 different review IDs"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn requests_are_recorded_for_assertions() {
        let mock = MockProvider::with_steps("mock", vec![MockStep::text("a"), MockStep::text("b")]);
        let other_handle = mock.clone();
        assert!(mock.last_request().is_none());
        let mut second = ask("second");
        second.max_output_tokens = 99;
        reply(&mock, ask("first")).await;
        reply(&mock, second.clone()).await;
        let seen = other_handle.requests();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].messages[0].text(), "first");
        assert_eq!(seen[1], second);
        assert_eq!(other_handle.last_request(), Some(second));
    }

    #[tokio::test]
    async fn scripted_errors_before_and_during_the_stream() {
        let mock = MockProvider::with_steps(
            "mock",
            vec![
                MockStep::fail(MockError {
                    code: "rate_limited".into(),
                    retry_after_ms: Some(1500),
                    ..MockError::default()
                }),
                MockStep {
                    text: Some("this reply is cut off part-way".into()),
                    error: Some(MockError {
                        code: "outcome_unknown".into(),
                        mid_stream: true,
                        ..MockError::default()
                    }),
                    ..MockStep::default()
                },
                MockStep::fail_with(&LlmError::Server {
                    status: 502,
                    message: "bad gateway".into(),
                }),
            ],
        );
        let error = mock
            .stream(ask("one"), CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(
            error,
            LlmError::RateLimited {
                connection: "mock".into(),
                retry_after_ms: Some(1500)
            }
        );
        assert!(error.retryable());

        let mut stream = mock
            .stream(ask("two"), CancellationToken::new())
            .await
            .unwrap();
        let mut seen = Vec::new();
        while let Some(item) = stream.next().await {
            seen.push(item);
        }
        assert!(matches!(seen[0], Ok(StreamEvent::Start { .. })));
        assert!(matches!(seen[1], Ok(StreamEvent::Text { .. })));
        assert_eq!(seen.last(), Some(&Err(LlmError::Incomplete)));
        assert!(
            !seen
                .iter()
                .any(|item| matches!(item, Ok(StreamEvent::Done { .. })))
        );

        let error = mock
            .stream(ask("three"), CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(
            error,
            LlmError::Server {
                status: 502,
                message: "bad gateway".into()
            }
        );
    }

    #[tokio::test]
    async fn invalid_tool_input_is_reported_as_a_string_not_an_object() {
        let mock = MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool(
                    "write_file",
                    json!("{\"path\": \"a.txt\", \"content\": \"cut"),
                )
                .with_stop(StopReason::MaxTokens),
            ],
        );
        let completion = reply(&mock, ask("write")).await;
        assert_eq!(completion.stop, StopReason::MaxTokens);
        let call = completion.message.tool_calls().remove(0);
        assert!(!call.input.is_object());
        assert_eq!(
            call.input,
            json!("{\"path\": \"a.txt\", \"content\": \"cut")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn delay_is_honoured_and_can_be_cancelled() {
        let mock = MockProvider::with_steps(
            "mock",
            vec![
                MockStep::text("late").after_ms(5_000),
                MockStep::text("never").after_ms(60_000),
                MockStep::text("slow chunks").chunk_every_ms(1_000),
            ],
        );
        let started = tokio::time::Instant::now();
        let completion = reply(&mock, ask("wait")).await;
        assert_eq!(completion.message.text(), "late");
        assert!(started.elapsed() >= Duration::from_millis(5_000));

        let cancel = CancellationToken::new();
        let canceller = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            canceller.cancel();
        });
        let error = mock.stream(ask("wait"), cancel).await.err().unwrap();
        assert_eq!(error, LlmError::Cancelled);

        // Cancelling between chunks ends the stream with `Cancelled`.
        let cancel = CancellationToken::new();
        let mut stream = mock.stream(ask("wait"), cancel.clone()).await.unwrap();
        assert!(matches!(
            stream.next().await,
            Some(Ok(StreamEvent::Start { .. }))
        ));
        assert!(matches!(
            stream.next().await,
            Some(Ok(StreamEvent::Text { .. }))
        ));
        cancel.cancel();
        assert_eq!(stream.next().await, Some(Err(LlmError::Cancelled)));
        assert_eq!(stream.next().await, None);
    }

    #[tokio::test]
    async fn caps_come_from_the_script() {
        let caps = ModelCaps {
            context_window: Some(1000),
            tools: true,
            ..ModelCaps::default()
        };
        let mock = MockProvider::new("mock", MockScript::new().with_caps(caps.clone()));
        assert_eq!(mock.caps("anything"), caps);
        assert_eq!(mock.family(), "mock");
        assert_eq!(mock.connection(), "mock");
        assert_eq!(
            MockProvider::with_steps("m", vec![]).caps("x"),
            ModelCaps::default()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_requests_each_take_their_own_step() {
        let steps = (0..32)
            .map(|n| MockStep::text(format!("reply {n}")))
            .collect();
        let mock = MockProvider::with_steps("mock", steps);
        let tasks: Vec<_> = (0..32)
            .map(|n| {
                let mock = mock.clone();
                tokio::spawn(async move {
                    reply(&mock, ask(&format!("question {n}")))
                        .await
                        .message
                        .text()
                })
            })
            .collect();
        let mut texts = Vec::new();
        for task in tasks {
            texts.push(task.await.unwrap());
        }
        texts.sort();
        texts.dedup();
        assert_eq!(texts.len(), 32, "a step was played twice: {texts:?}");
        assert_eq!(mock.remaining_steps(), 0);
        assert_eq!(mock.request_count(), 32);
        // One more request finds the script empty and says so.
        let error = mock
            .stream(ask("one too many"), CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("ran out"), "{error}");
        assert_eq!(mock.request_count(), 33, "the request is still recorded");
    }

    #[test]
    fn caps_in_a_script_file_may_leave_out_the_limits_but_not_the_flags() {
        let script = |caps: &str| format!(r#"{{"format": "recode-mock@v1", "caps": {caps}}}"#);
        let flags_only = r#"{"vision": true, "tools": true, "efforts": ["low"], "brisk": false}"#;
        let mock = MockProvider::from_json("mock", &script(flags_only)).unwrap();
        let caps = mock.caps("any");
        // Limits the script does not give are unknown, not zero.
        assert_eq!(caps.context_window, None);
        assert_eq!(caps.max_output_tokens, None);
        assert_eq!(caps.price, None);
        assert!(caps.vision && caps.tools && !caps.brisk);
        let error = MockProvider::from_json("mock", &script(r#"{"vision": true}"#)).unwrap_err();
        assert!(matches!(error, LlmError::Routing(_)), "{error:?}");
    }

    #[tokio::test]
    async fn shipped_example_script_loads_and_plays() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock-script.json");
        let mock = MockProvider::from_file("mock", &path).unwrap();
        assert_eq!(mock.caps("x").context_window, Some(200_000));

        // A rule answers "ping" every time without using a step.
        assert_eq!(reply(&mock, ask("ping?")).await.message.text(), "pong");

        // Step 1: reasoning, text and a tool call.
        let first = reply(&mock, ask("what is in this directory?")).await;
        assert_eq!(first.stop, StopReason::ToolUse);
        assert_eq!(first.message.tool_calls()[0].name, "list_files");
        assert_eq!(first.usage.input, Some(1200));

        // The tool-result rule fires for a failing tool.
        let failed = Message::tool_results(vec![Block::tool_result_text(
            "call_list",
            "permission denied",
            true,
        )]);
        assert_eq!(
            reply(&mock, request(vec![failed])).await.message.text(),
            "The tool failed, so I stopped."
        );

        // Step 2: echo. Step 3: a named stop reason. Step 4: a full stop object.
        assert_eq!(
            reply(&mock, ask("repeat me")).await.message.text(),
            "You said: repeat me"
        );
        assert_eq!(reply(&mock, ask("long")).await.stop, StopReason::MaxTokens);
        assert_eq!(
            reply(&mock, ask("bad")).await.stop,
            StopReason::Refusal {
                category: Some("cyber".into()),
                explanation: None
            }
        );
        // Step 5: an error. Step 6: a delayed reply.
        let error = mock
            .stream(ask("x"), CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(error.code(), "overloaded");
        assert_eq!(
            reply(&mock, ask("x")).await.message.text(),
            "Sorry, that took a moment."
        );
        assert_eq!(mock.remaining_steps(), 0);
    }

    #[test]
    fn bad_scripts_are_rejected_with_a_reason() {
        let wrong_format = MockProvider::from_json("m", r#"{"format": "recode-mock@v9"}"#);
        assert!(
            wrong_format
                .unwrap_err()
                .to_string()
                .contains("recode-mock@v1")
        );
        let no_format = MockProvider::from_json("m", r#"{"steps": []}"#);
        assert!(no_format.unwrap_err().to_string().contains("format"));
        let typo = MockProvider::from_json(
            "m",
            r#"{"format": "recode-mock@v1", "steps": [{"txt": "oops"}]}"#,
        );
        assert!(typo.unwrap_err().to_string().contains("txt"));
        let bad_code = MockProvider::from_json(
            "m",
            r#"{"format": "recode-mock@v1", "steps": [{"error": {"code": "kaboom"}}]}"#,
        );
        assert!(bad_code.unwrap_err().to_string().contains("kaboom"));
        let missing = MockProvider::from_file("m", Path::new("/nonexistent/script.json"));
        assert!(missing.unwrap_err().to_string().contains("cannot read"));
    }

    #[test]
    fn scripts_round_trip_through_json() {
        let script = MockScript::new()
            .rule(MockRule::when_user_says("a", MockStep::text("b")).times(2))
            .step(
                MockStep::text("x")
                    .with_stop(StopReason::PauseTurn)
                    .tool_call("t", json!({"k": 1})),
            );
        let text = serde_json::to_string(&script).unwrap();
        assert_eq!(MockScript::from_json(&text).unwrap(), script);
    }

    #[test]
    fn every_error_code_maps_to_the_error_with_that_code() {
        for code in ERROR_CODES {
            let error = MockError::code(code).to_llm_error("c", "m");
            assert_eq!(error.code(), code);
        }
    }
}
