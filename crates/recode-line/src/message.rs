//! The messages the agent writes: one JSON object per line.
//!
//! These types are the wire format of `recode-line@v1` output. Field names and nesting follow the
//! stream-json format other coding agents write, so existing tooling can read the stream. Things
//! that format has no word for are `system` messages with their own `subtype`; a reader that only
//! knows the common format skips them.
//!
//! Two rules decide how a missing value looks on the wire:
//!
//! - A field typed `Option<T>` *without* `skip_serializing_if` is always written. `null` means the
//!   value is unknown. Token counts and costs follow this rule: unknown is `null`, never `0`.
//! - A field *with* `skip_serializing_if` is left out when it does not apply to the message.
//!
//! Every type also implements `Deserialize`, so a client can read the stream with the same types.
//! Use [`parse_out_line`] for that: it keeps messages of an unknown `type` or `subtype` instead of
//! failing on them.

use crate::error::{LineError, quoted};
use recode_core::{Delivery, Effect, Gain, NoticeLevel, Question, Role, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One line of output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutMessage {
    /// `init`, and every extension message.
    System(SystemMessage),
    /// One whole reply from the model: one per model request.
    Assistant(AssistantLine),
    /// A user message that entered the conversation, or the result of one tool call.
    User(UserLine),
    /// A piece of a reply that is still being written. Only with partial messages on.
    StreamEvent(StreamEventLine),
    /// The last line of every stream.
    Result(ResultLine),
}

impl OutMessage {
    /// The value of the `type` field.
    pub fn type_name(&self) -> &'static str {
        match self {
            OutMessage::System(_) => "system",
            OutMessage::Assistant(_) => "assistant",
            OutMessage::User(_) => "user",
            OutMessage::StreamEvent(_) => "stream_event",
            OutMessage::Result(_) => "result",
        }
    }

    /// The take this line belongs to. `None` when the run ended before a take existed.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            OutMessage::System(message) => message.session_id(),
            OutMessage::Assistant(line) => line.session_id.as_deref(),
            OutMessage::User(line) => line.session_id.as_deref(),
            OutMessage::StreamEvent(line) => line.session_id.as_deref(),
            OutMessage::Result(line) => line.session_id.as_deref(),
        }
    }

    /// Whether this is the final `result` line.
    pub fn is_result(&self) -> bool {
        matches!(self, OutMessage::Result(_))
    }
}

/// A `system` message. `init` belongs to the common format; every other subtype is a
/// `recode-line` extension that a reader of the common format ignores.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum SystemMessage {
    /// The first line of the stream.
    Init(Init),
    /// Extension. The gate ruled on a tool call.
    Gate {
        /// The `id` of the `tool_use` block the ruling is about.
        tool_use_id: String,
        /// The tool's name, when the call was seen in an assistant message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        verdict: Verdict,
        /// What decided: a rule, a hook or a pedal. Absent for `allowed` and `asking`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        /// A stable code for a `blocked` verdict.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// What the model was told for a `blocked` verdict.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A tool call passed the gate and is about to run. `input` is what the tool is
    /// given, which differs from the model's `tool_use` input when the gate changed it.
    ToolStarted {
        tool_use_id: String,
        name: String,
        input: Value,
        effect: Effect,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. Token and cost totals after a model request.
    Meter {
        /// The request that just finished.
        usage: WireUsage,
        /// Running total, as the agent counts it.
        total_usage: WireUsage,
        /// Cost so far in US dollars. `null` when any request had no known price.
        total_cost_usd: Option<f64>,
        /// The same cost in millionths of a dollar, as an exact integer.
        total_cost_micro_usd: Option<u64>,
        /// Tokens the model read on the last request.
        context_used: Option<u64>,
        /// The window those tokens must fit in.
        context_window: Option<u64>,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. The conversation was mixed down to a summary.
    Bounce {
        before_tokens: Option<u64>,
        after_tokens: Option<u64>,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A message from the agent to whoever is watching.
    Notice {
        level: NoticeLevel,
        text: String,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A background helper's report reached the conversation.
    HelperReport {
        /// The helper's id in its turn: `bg1`, `bg2`, ...
        id: String,
        /// The helper tool that started it.
        tool: String,
        is_error: bool,
        /// The report, as the tool's result would have held it.
        text: String,
        /// Small facts from the helper, as a tool result's `tool.data`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A helper agent started.
    OverdubStarted {
        overdub_id: String,
        /// The `tool_use` that asked for the overdub. Lines from inside the overdub carry this as
        /// `parent_tool_use_id`. `null` when the call could not be identified; nested lines then
        /// carry `overdub_id` instead.
        tool_use_id: Option<String>,
        description: String,
        background: bool,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A helper agent ended.
    OverdubFinished {
        overdub_id: String,
        tool_use_id: Option<String>,
        status: OverdubStatus,
        /// The helper's final message.
        result: String,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. The agent needs an answer. Reply with an `answer` input line carrying `id`.
    Ask {
        id: String,
        question: Question,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A question no longer needs an answer.
    AskClosed {
        id: String,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. The take got a title.
    Title {
        title: String,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. How many user messages are waiting to be delivered.
    Pending {
        count: u32,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A turn ended on its own or was cut.
    TurnFinished {
        stop_reason: String,
        /// Model requests made in this turn.
        steps: u32,
        /// Text the model had written in a request that never completed. It is not part of any
        /// `assistant` line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unfinished_text: Option<String>,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. A turn could not continue.
    TurnFailed {
        error: String,
        error_code: String,
        retryable: bool,
        /// Model requests made in this turn.
        steps: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unfinished_text: Option<String>,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. Nothing is running and nothing is waiting.
    Idle {
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
    /// Extension. An input line could not be used. The line was skipped.
    InputError {
        /// 1-based number of the input line. `null` when the problem is not tied to one line.
        line: Option<u64>,
        error: String,
        error_code: String,
        parent_tool_use_id: Option<String>,
        session_id: Option<String>,
    },
}

impl SystemMessage {
    /// The value of the `subtype` field.
    pub fn subtype(&self) -> &'static str {
        match self {
            SystemMessage::Init(_) => "init",
            SystemMessage::Gate { .. } => "gate",
            SystemMessage::ToolStarted { .. } => "tool_started",
            SystemMessage::Meter { .. } => "meter",
            SystemMessage::Bounce { .. } => "bounce",
            SystemMessage::Notice { .. } => "notice",
            SystemMessage::HelperReport { .. } => "helper_report",
            SystemMessage::OverdubStarted { .. } => "overdub_started",
            SystemMessage::OverdubFinished { .. } => "overdub_finished",
            SystemMessage::Ask { .. } => "ask",
            SystemMessage::AskClosed { .. } => "ask_closed",
            SystemMessage::Title { .. } => "title",
            SystemMessage::Pending { .. } => "pending",
            SystemMessage::TurnFinished { .. } => "turn_finished",
            SystemMessage::TurnFailed { .. } => "turn_failed",
            SystemMessage::Idle { .. } => "idle",
            SystemMessage::InputError { .. } => "input_error",
        }
    }

    /// The take this line belongs to.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            SystemMessage::Init(init) => init.session_id.as_deref(),
            SystemMessage::Gate { session_id, .. }
            | SystemMessage::ToolStarted { session_id, .. }
            | SystemMessage::Meter { session_id, .. }
            | SystemMessage::Bounce { session_id, .. }
            | SystemMessage::Notice { session_id, .. }
            | SystemMessage::HelperReport { session_id, .. }
            | SystemMessage::OverdubStarted { session_id, .. }
            | SystemMessage::OverdubFinished { session_id, .. }
            | SystemMessage::Ask { session_id, .. }
            | SystemMessage::AskClosed { session_id, .. }
            | SystemMessage::Title { session_id, .. }
            | SystemMessage::Pending { session_id, .. }
            | SystemMessage::TurnFinished { session_id, .. }
            | SystemMessage::TurnFailed { session_id, .. }
            | SystemMessage::Idle { session_id, .. }
            | SystemMessage::InputError { session_id, .. } => session_id.as_deref(),
        }
    }
}

/// Every `subtype` of `system` this build writes.
pub const SYSTEM_SUBTYPES: [&str; 17] = [
    "init",
    "gate",
    "tool_started",
    "meter",
    "bounce",
    "notice",
    "helper_report",
    "overdub_started",
    "overdub_finished",
    "ask",
    "ask_closed",
    "title",
    "pending",
    "turn_finished",
    "turn_failed",
    "idle",
    "input_error",
];

/// Every top-level `type` this build writes.
pub const OUT_TYPES: [&str; 5] = ["system", "assistant", "user", "stream_event", "result"];

/// The first line: what is running, where, and with which tools.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Init {
    /// Always `recode-line@v1`. Only this line carries it.
    pub protocol: String,
    /// The take id. `null` when no take exists, including unsaved or early-failure runs.
    pub session_id: Option<String>,
    /// The working directory.
    pub cwd: Option<String>,
    /// The model the take talks to, as `connection/model`.
    pub model: Option<String>,
    /// Names of the tools offered to the model.
    pub tools: Vec<String>,
    pub mcp_servers: Vec<McpServerInfo>,
    /// Extension. The take's gain.
    pub gain: Option<Gain>,
    /// Extension. The take's title, when it has one.
    pub title: Option<String>,
    /// Extension. Whether an earlier take was reopened.
    pub resumed: bool,
    /// Extension. The version of the program that wrote the stream.
    pub version: String,
}

/// One MCP server and whether its tools are usable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerInfo {
    pub name: String,
    /// One of [`MCP_STATUSES`]. Readers must accept other values.
    pub status: String,
}

/// The `status` values this build writes for an MCP server.
pub const MCP_STATUSES: [&str; 8] = [
    "connected",
    "connecting",
    "failed",
    "awaiting-approval",
    "disabled",
    "awaiting-trust",
    "needs-login",
    "stopped",
];

/// The gate's ruling, as one word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The call runs as the model asked.
    Allowed,
    /// The call runs with a rewritten input.
    Modified,
    /// The call does not run. The model was told why.
    Blocked,
    /// A pedal answered in place of the tool.
    Synthesized,
    /// Waiting for a person to approve.
    Asking,
}

/// How an overdub ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverdubStatus {
    /// The helper ended normally. This is its own claim, not proof the work is right.
    Completed,
    /// The helper did not end normally.
    Failed,
}

/// The constant `"message"` in `message.type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageType {
    /// `"message"`.
    #[default]
    Message,
}

/// An `assistant` line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssistantLine {
    pub message: AssistantBody,
    /// `null` for the main agent. Inside an overdub, the `id` of the `tool_use` that started it.
    pub parent_tool_use_id: Option<String>,
    pub session_id: Option<String>,
}

/// The `message` object of an `assistant` line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssistantBody {
    /// The message id (`msg_...`).
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: MessageType,
    /// Always `assistant`.
    pub role: Role,
    /// The model id that answered, as the provider reported it. `null` when not recorded.
    pub model: Option<String>,
    pub content: Vec<ContentBlock>,
    /// `end_turn`, `tool_use`, `max_tokens`, `pause_turn`, `refusal`, `cancelled`, or a name the
    /// provider gave. `null` when not recorded.
    pub stop_reason: Option<String>,
    /// Present only when `stop_reason` is `refusal` and the provider said more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Refusal>,
    /// Tokens of the request that produced this message. `null` when not recorded.
    pub usage: Option<WireUsage>,
}

/// What a provider said about declining.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub category: Option<String>,
    pub explanation: Option<String>,
}

/// A `user` line: either a user message, or the result of one tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserLine {
    pub message: UserBody,
    /// Extension. How a user message was delivered. Absent on tool results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// Extension. Facts about the tool call. Present only on tool results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolMeta>,
    pub parent_tool_use_id: Option<String>,
    pub session_id: Option<String>,
}

/// The `message` object of a `user` line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserBody {
    /// The message id, for user messages. Absent on tool results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Always `user`.
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

/// Facts about a finished tool call that the model does not see.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolMeta {
    pub name: String,
    pub duration_ms: u64,
    /// Small machine-readable facts from the tool (exit code, bytes written). Absent when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// A richer view of the result (a diff, a command, match counts), in the shape of
    /// `recode_core::Display`. Absent when the tool gave none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Value>,
}

/// One block of a message's `content`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Plain text.
    Text { text: String },
    /// Model reasoning. Written only when thinking is on. An empty string means the provider
    /// reasoned but hid the text.
    Thinking { thinking: String },
    /// The model asks for a tool. `input` is what the model wrote.
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// What one tool call returned.
    ToolResult {
        tool_use_id: String,
        content: ToolResultContent,
        is_error: bool,
    },
    /// An image, usually inside a tool result.
    Image { source: MediaSource },
    /// A PDF or other document.
    Document {
        source: MediaSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Extension. A provider-specific block this build does not model. Its content is not written.
    Opaque {
        /// The wire family that produced it, for example `anthropic`.
        family: String,
        /// The provider's own `type` for the block, when it has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_type: Option<String>,
    },
    /// A block type this build does not know. Only ever produced by reading.
    #[serde(other)]
    Unknown,
}

/// What a tool returned: plain text, or blocks when it returned an image.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    /// The tool returned only text. Parts are joined with newlines.
    Text(String),
    /// The tool returned an image: `text` and `image` blocks in the tool's order.
    Blocks(Vec<ContentBlock>),
}

/// Where image or document bytes are.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MediaSource {
    /// Standard base64, no line breaks.
    Base64 { media_type: String, data: String },
    /// The bytes are at this address.
    Url { url: String },
    /// Extension. The bytes were left out of the stream to keep lines short.
    Omitted {
        media_type: String,
        /// Size of the decoded data.
        bytes: u64,
    },
}

/// Token counts in the common format's names. Every field is always written; `null` means the
/// provider did not report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireUsage {
    /// Input tokens billed at the normal rate (not read from or written to the cache).
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    /// Extension. Reasoning tokens, where the provider reports them apart from output.
    pub reasoning_tokens: Option<u64>,
}

impl From<&Usage> for WireUsage {
    fn from(usage: &Usage) -> Self {
        Self {
            input_tokens: usage.input,
            output_tokens: usage.output,
            cache_read_input_tokens: usage.cache_read,
            cache_creation_input_tokens: usage.cache_write,
            reasoning_tokens: usage.reasoning,
        }
    }
}

/// A `stream_event` line: a piece of a reply that is still being written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamEventLine {
    pub event: StreamEvent,
    pub parent_tool_use_id: Option<String>,
    pub session_id: Option<String>,
}

/// What happened in the reply being written. The names are those of the Anthropic Messages
/// stream, which the common format passes through.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    /// The model began a reply.
    MessageStart { message: DraftBody },
    /// A block began. `content_block` is the empty block: no text yet, no tool input yet.
    ContentBlockStart {
        index: u32,
        content_block: ContentBlock,
    },
    /// More of the block at `index`.
    ContentBlockDelta { index: u32, delta: Delta },
    /// The block at `index` is complete.
    ContentBlockStop { index: u32 },
    /// The reply is complete. The `assistant` line with the whole message follows.
    MessageStop,
    /// An event this build does not know. Only ever produced by reading.
    #[serde(other)]
    Unknown,
}

/// The empty message a `message_start` announces.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DraftBody {
    #[serde(rename = "type", default)]
    pub kind: MessageType,
    /// Always `assistant`.
    pub role: DraftRole,
    /// Always empty.
    pub content: Vec<ContentBlock>,
    /// Always `null`.
    pub stop_reason: Option<String>,
}

/// The constant `"assistant"` in a draft message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftRole {
    /// `"assistant"`.
    #[default]
    Assistant,
}

/// A piece of a block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    /// More text.
    TextDelta { text: String },
    /// More reasoning. Only with the thinking switch on.
    ThinkingDelta { thinking: String },
    /// A delta this build does not know. Only ever produced by reading.
    #[serde(other)]
    Unknown,
}

/// The `result` line: how the run ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResultLine {
    pub subtype: ResultSubtype,
    /// `false` exactly when `subtype` is `success`.
    pub is_error: bool,
    /// Wall-clock time of the run, as measured by the program that wrote the stream.
    pub duration_ms: u64,
    /// Model requests the main agent started. Requests made inside overdubs are not counted.
    pub num_turns: u32,
    /// Text of the last `assistant` line of the last turn. `null` when that turn produced none.
    pub result: Option<String>,
    /// What went wrong, in words. Present exactly when `is_error` is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Extension. A stable code for `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Extension. Whether running the same thing again could work without changing anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    /// Extension. The stop reason of the last turn. `null` when no turn ended.
    pub stop_reason: Option<String>,
    /// Running total from the last `meter` line. `null` when the agent reported none.
    pub usage: Option<WireUsage>,
    /// Cost of the run in US dollars. `null` when unknown.
    pub total_cost_usd: Option<f64>,
    /// Extension. The same cost in millionths of a dollar, as an exact integer.
    pub total_cost_micro_usd: Option<u64>,
    /// Tool calls the gate blocked, oldest first.
    pub permission_denials: Vec<PermissionDenial>,
    pub session_id: Option<String>,
}

impl ResultLine {
    /// The exit code of one-shot mode that goes with this result.
    pub fn exit_code(&self) -> i32 {
        self.subtype.exit_code()
    }
}

/// One tool call the gate blocked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDenial {
    /// `null` when the call was never seen in an assistant message.
    pub tool_name: Option<String>,
    pub tool_use_id: String,
    pub code: String,
    pub message: String,
    pub by: String,
    /// `null` for the main agent.
    pub parent_tool_use_id: Option<String>,
}

/// How a run ended. `success` and the first two error names belong to the common format.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultSubtype {
    /// The last turn ended on its own.
    Success,
    /// The agent reported a failure.
    ErrorDuringExecution,
    /// The limit on model requests in one turn was reached.
    ErrorMaxTurns,
    /// Extension. The last turn was cut.
    ErrorCancelled,
    /// Extension. The model hit its output limit, so the last reply is incomplete.
    ErrorMaxTokens,
    /// Extension. The provider declined to answer.
    ErrorRefusal,
    /// Extension. Settings, credentials or arguments are wrong. Nothing was attempted, or it
    /// cannot work until they are fixed.
    ErrorConfiguration,
    /// A subtype this build does not know. Only ever produced by reading.
    #[serde(untagged)]
    Other(String),
}

impl ResultSubtype {
    /// The wire name.
    pub fn as_str(&self) -> &str {
        match self {
            ResultSubtype::Success => "success",
            ResultSubtype::ErrorDuringExecution => "error_during_execution",
            ResultSubtype::ErrorMaxTurns => "error_max_turns",
            ResultSubtype::ErrorCancelled => "error_cancelled",
            ResultSubtype::ErrorMaxTokens => "error_max_tokens",
            ResultSubtype::ErrorRefusal => "error_refusal",
            ResultSubtype::ErrorConfiguration => "error_configuration",
            ResultSubtype::Other(name) => name,
        }
    }

    /// `0` for success, `2` for a configuration or usage error, `1` for every other error.
    pub fn exit_code(&self) -> i32 {
        match self {
            ResultSubtype::Success => EXIT_OK,
            ResultSubtype::ErrorConfiguration => EXIT_USAGE,
            _ => EXIT_ERROR,
        }
    }
}

/// Exit code of one-shot mode: the run succeeded.
pub const EXIT_OK: i32 = 0;
/// Exit code of one-shot mode: the agent ended with an error.
pub const EXIT_ERROR: i32 = 1;
/// Exit code of one-shot mode: usage or configuration error.
pub const EXIT_USAGE: i32 = 2;

/// An output line as a reader sees it.
#[derive(Clone, Debug, PartialEq)]
pub enum Parsed {
    /// A message this build knows.
    Known(Box<OutMessage>),
    /// A `type` (or a `system` `subtype`) this build does not know. Readers skip these.
    Unknown {
        /// The `type`, or `system/<subtype>`.
        kind: String,
        value: Value,
    },
}

/// How much of the parser's own message an error about an output line repeats, in characters.
const SHAPE_ERROR_MAX: usize = 240;

/// Read one output line the way the stability rules ask: unknown fields are ignored, and a
/// message of an unknown `type` or `subtype` is returned as [`Parsed::Unknown`] rather than as an
/// error. `number` is the 1-based line number, used only in errors.
pub fn parse_out_line(line: &str, number: u64) -> Result<Parsed, LineError> {
    let value: Value = serde_json::from_str(line).map_err(|error| LineError::BadJson {
        line: number,
        message: error.to_string(),
    })?;
    let Some(object) = value.as_object() else {
        return Err(LineError::NotAnObject {
            line: number,
            found: json_kind(&value),
        });
    };
    let kind = match object.get("type") {
        Some(Value::String(kind)) => kind.clone(),
        Some(_) => {
            return Err(LineError::BadField {
                line: number,
                field: "type".into(),
                problem: "must be a string".into(),
            });
        }
        None => {
            return Err(LineError::MissingField {
                line: number,
                field: "type".into(),
            });
        }
    };
    if !OUT_TYPES.contains(&kind.as_str()) {
        return Ok(Parsed::Unknown { kind, value });
    }
    if kind == "system" {
        let subtype = object.get("subtype").and_then(Value::as_str).unwrap_or("");
        if !SYSTEM_SUBTYPES.contains(&subtype) {
            return Ok(Parsed::Unknown {
                kind: format!("system/{subtype}"),
                value,
            });
        }
    }
    // The parser's message can quote the line, which is whatever its writer sent: keep it short.
    serde_json::from_value::<OutMessage>(value)
        .map(|message| Parsed::Known(Box::new(message)))
        .map_err(|error| LineError::BadField {
            line: number,
            field: kind,
            problem: format!(
                "does not have the expected shape: {}",
                quoted(&error.to_string(), SHAPE_ERROR_MAX)
            ),
        })
}

/// A plain-words name for the kind of a JSON value, for error messages.
pub(crate) fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn type_comes_first_then_subtype() {
        let message = OutMessage::System(SystemMessage::Idle {
            parent_tool_use_id: None,
            session_id: Some("tk_x".into()),
        });
        let text = serde_json::to_string(&message).unwrap();
        assert_eq!(
            text,
            r#"{"type":"system","subtype":"idle","parent_tool_use_id":null,"session_id":"tk_x"}"#
        );
        assert_eq!(message.type_name(), "system");
        assert_eq!(message.session_id(), Some("tk_x"));
    }

    #[test]
    fn every_system_subtype_is_listed() {
        let idle = SystemMessage::Idle {
            parent_tool_use_id: None,
            session_id: None,
        };
        assert!(SYSTEM_SUBTYPES.contains(&idle.subtype()));
        let value = serde_json::to_value(OutMessage::System(idle)).unwrap();
        assert_eq!(value["subtype"], "idle");
    }

    #[test]
    fn unknown_usage_is_null_not_zero() {
        let usage = WireUsage::from(&Usage {
            input: Some(12),
            ..Usage::default()
        });
        let value = serde_json::to_value(usage).unwrap();
        assert_eq!(value["input_tokens"], 12);
        assert!(value["output_tokens"].is_null());
        assert!(value["cache_read_input_tokens"].is_null());
        assert!(value["cache_creation_input_tokens"].is_null());
        assert!(value["reasoning_tokens"].is_null());
        assert_eq!(value.as_object().unwrap().len(), 5);
    }

    #[test]
    fn result_subtypes_map_to_exit_codes() {
        assert_eq!(ResultSubtype::Success.exit_code(), 0);
        assert_eq!(ResultSubtype::ErrorDuringExecution.exit_code(), 1);
        assert_eq!(ResultSubtype::ErrorCancelled.exit_code(), 1);
        assert_eq!(ResultSubtype::ErrorConfiguration.exit_code(), 2);
        assert_eq!(
            serde_json::to_string(&ResultSubtype::ErrorMaxTurns).unwrap(),
            "\"error_max_turns\""
        );
        let other: ResultSubtype = serde_json::from_str("\"error_from_the_future\"").unwrap();
        assert_eq!(other, ResultSubtype::Other("error_from_the_future".into()));
        assert_eq!(other.exit_code(), 1);
        let known: ResultSubtype = serde_json::from_str("\"success\"").unwrap();
        assert_eq!(known, ResultSubtype::Success);
    }

    #[test]
    fn tool_result_content_is_a_string_or_blocks() {
        let text = ContentBlock::ToolResult {
            tool_use_id: "c1".into(),
            content: ToolResultContent::Text("ok".into()),
            is_error: false,
        };
        let value = serde_json::to_value(&text).unwrap();
        assert_eq!(
            value,
            json!({"type": "tool_result", "tool_use_id": "c1", "content": "ok", "is_error": false})
        );
        let back: ContentBlock = serde_json::from_value(value).unwrap();
        assert_eq!(back, text);

        let blocks: ContentBlock = serde_json::from_value(json!({
            "type": "tool_result", "tool_use_id": "c2", "is_error": true,
            "content": [{"type": "text", "text": "a"}, {"type": "image", "source": {"type": "url", "url": "http://127.0.0.1/x.png"}}]
        }))
        .unwrap();
        match blocks {
            ContentBlock::ToolResult {
                content: ToolResultContent::Blocks(blocks),
                ..
            } => assert_eq!(blocks.len(), 2),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn readers_keep_unknown_messages_and_ignore_unknown_fields() {
        let unknown = parse_out_line(r#"{"type":"hologram","x":1}"#, 3).unwrap();
        assert!(matches!(unknown, Parsed::Unknown { ref kind, .. } if kind == "hologram"));
        let unknown = parse_out_line(
            r#"{"type":"system","subtype":"weather","session_id":"t"}"#,
            3,
        )
        .unwrap();
        assert!(matches!(unknown, Parsed::Unknown { ref kind, .. } if kind == "system/weather"));

        let known = parse_out_line(
            r#"{"type":"system","subtype":"idle","parent_tool_use_id":null,"session_id":"t","new_field":[1,2]}"#,
            3,
        )
        .unwrap();
        assert!(matches!(known, Parsed::Known(_)));

        let block: ContentBlock =
            serde_json::from_value(json!({"type": "hologram", "depth": 3})).unwrap();
        assert_eq!(block, ContentBlock::Unknown);
        let event: StreamEvent =
            serde_json::from_value(json!({"type": "message_delta", "delta": {}})).unwrap();
        assert_eq!(event, StreamEvent::Unknown);
    }

    #[test]
    fn readers_report_broken_lines_with_the_line_number() {
        assert_eq!(parse_out_line("{", 7).unwrap_err().line(), Some(7));
        assert!(matches!(
            parse_out_line("[1]", 7).unwrap_err(),
            LineError::NotAnObject {
                line: 7,
                found: "an array"
            }
        ));
        assert!(matches!(
            parse_out_line("{}", 7).unwrap_err(),
            LineError::MissingField { line: 7, .. }
        ));
        assert!(matches!(
            parse_out_line(r#"{"type":5}"#, 7).unwrap_err(),
            LineError::BadField { line: 7, .. }
        ));
        assert!(matches!(
            parse_out_line(r#"{"type":"result","subtype":"success"}"#, 7).unwrap_err(),
            LineError::BadField { line: 7, .. }
        ));
    }
}
