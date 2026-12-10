//! The encoder: agent events in, protocol lines out.
//!
//! [`Encoder`] is a small state machine. It does no I/O and reads no clock: the caller feeds it
//! [`AgentEvent`]s, writes the lines it returns, and ends the stream with [`Encoder::finish`] or
//! [`Encoder::fail`], passing the run's duration.
//!
//! What the state is for:
//!
//! - **Order.** `init` is always the first line and `result` always the last, exactly once.
//!   Events that arrive before the take is opened are held and written right after `init`. Lines
//!   about a tool call are held until the `assistant` line with that call has been written.
//! - **Replies in the making.** Text deltas of the model request in progress are collected. When
//!   the whole message arrives it is written as one `assistant` line. With partial messages on,
//!   the deltas are also written as `stream_event` lines as they arrive. If the request never
//!   completes, the collected text is reported as `unfinished_text` on the line that ends the turn.
//! - **Nested work.** Events from inside an overdub are tagged with the `tool_use` id that
//!   started it.
//! - **The result.** Step count, last reply, totals from the last meter, blocked calls.

use crate::error::LineError;
use crate::message::{
    AssistantBody, AssistantLine, ContentBlock, Delta, DraftBody, Init, McpServerInfo, MediaSource,
    MessageType, OutMessage, OverdubStatus, PermissionDenial, Refusal, ResultLine, ResultSubtype,
    StreamEvent, StreamEventLine, SystemMessage, ToolMeta, ToolResultContent, UserBody, UserLine,
    Verdict, WireUsage,
};
use recode_core::names::{LINE_PROTOCOL, VERSION};
use recode_core::{
    AgentEvent, Block, Coded, GateVerdict, ImageSource, Message, Part, Role, StopReason,
    ToolOutput, Usage,
};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;

/// Error codes that mean "settings, credentials or arguments are wrong". A run that ends with one
/// of them gets the result subtype `error_configuration` and exit code 2.
pub const CONFIGURATION_CODES: [&str; 9] = [
    "usage_error",
    "config_error",
    "invalid_settings",
    "no_home",
    "bad_model_ref",
    "no_credentials",
    "auth_failed",
    "unknown_model",
    "routing_error",
];

/// Error codes that mean "the limit on model requests in one turn was reached". A run that ends
/// with one of them gets the result subtype `error_max_turns`.
pub const MAX_TURNS_CODES: [&str; 2] = ["max_steps", "max_turns"];

/// The error code that means "cut". A run that ends with it gets the result subtype
/// `error_cancelled`, whether the agent reported a turn that finished with the stop reason
/// `cancelled` or a failure with this code (the code of `recode_core::LlmError::Cancelled`).
pub const CANCELLED_CODE: &str = "cancelled";

/// How many events are held while waiting for the take to open. One more and the stream starts
/// without a take: `init` is written with a `null` session id and the held events follow.
pub const HOLD_LIMIT: usize = 256;

/// What the encoder writes besides the basics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncoderOptions {
    /// Write `thinking` blocks, and thinking deltas when partial messages are on.
    pub thinking: bool,
    /// Also write `stream_event` lines as the model's reply arrives.
    pub partial_messages: bool,
    /// Write image and document bytes into the stream. Off by default: a placeholder with the
    /// media type and the size is written instead, so lines stay short.
    pub inline_media: bool,
}

/// What the caller knows about the session that no event carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    /// Names of the tools offered to the model, in the order they are sent.
    pub tools: Vec<String>,
    /// MCP servers and their state when the stream starts.
    pub mcp_servers: Vec<McpServerInfo>,
    /// The working directory, used for `init` only when the run ends before a take is opened.
    pub cwd: Option<String>,
    /// The version written to `init`. Defaults to this build's version.
    pub version: String,
}

impl Default for SessionInfo {
    fn default() -> Self {
        Self {
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            cwd: None,
            version: VERSION.to_string(),
        }
    }
}

/// A reason to end the run that did not arrive as an event: bad arguments, settings that do not
/// load, a signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// A stable snake_case code.
    pub code: String,
    /// What went wrong, in words fit to show a person.
    pub message: String,
    /// Whether running the same thing again could work with nothing changed.
    pub retryable: bool,
    /// Usage or configuration error: the result says `error_configuration` and the exit code is 2.
    /// When `false`, the code still decides: one of [`CONFIGURATION_CODES`] or
    /// [`MAX_TURNS_CODES`], or [`CANCELLED_CODE`], keeps its meaning; anything else is
    /// `error_during_execution`.
    pub configuration: bool,
}

impl Failure {
    /// The run could not finish. Exit code 1, unless `code` is one of [`CONFIGURATION_CODES`].
    pub fn execution(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: false,
            configuration: false,
        }
    }

    /// Arguments, settings or credentials are wrong. Exit code 2.
    pub fn configuration(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: false,
            configuration: true,
        }
    }

    /// Build from any coded error. It counts as a configuration error when its code is one of
    /// [`CONFIGURATION_CODES`].
    pub fn from_error(error: &(impl Coded + fmt::Display)) -> Self {
        Self {
            code: error.code().to_string(),
            message: error.to_string(),
            retryable: error.retryable(),
            configuration: CONFIGURATION_CODES.contains(&error.code()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No take yet. Events are held.
    Waiting,
    /// `init` has been written.
    Open,
    /// `result` has been written. Nothing more is.
    Finished,
}

/// Something that arrived before `init` could be written.
#[derive(Clone, Debug)]
enum Held {
    Event(Box<AgentEvent>),
    InputError(LineError),
}

/// How the main agent's last turn ended.
#[derive(Clone, Debug)]
enum Outcome {
    Finished(StopReason),
    Failed {
        code: String,
        message: String,
        retryable: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    Text,
    Thinking,
    Tool,
}

/// The reply the model is writing right now.
#[derive(Debug, Default)]
struct Draft {
    /// `message_start` has been written.
    announced: bool,
    next_index: u32,
    open: Option<(BlockKind, u32)>,
    /// Text so far, kept so an abandoned request can be reported.
    text: String,
}

impl Draft {
    /// Make a block of `kind` the open one, closing another first. Returns its index.
    fn open_block(
        &mut self,
        kind: BlockKind,
        empty: ContentBlock,
        events: &mut Vec<StreamEvent>,
    ) -> u32 {
        if !self.announced {
            self.announced = true;
            events.push(StreamEvent::MessageStart {
                message: DraftBody::default(),
            });
        }
        if let Some((open, index)) = self.open {
            // Consecutive text (or thinking) deltas extend one block; every tool call is its own.
            if open == kind && kind != BlockKind::Tool {
                return index;
            }
            events.push(StreamEvent::ContentBlockStop { index });
        }
        let index = self.next_index;
        self.next_index += 1;
        events.push(StreamEvent::ContentBlockStart {
            index,
            content_block: empty,
        });
        self.open = Some((kind, index));
        index
    }

    /// The whole message arrived: close what is open.
    fn close(&mut self, events: &mut Vec<StreamEvent>) {
        if !self.announced {
            return;
        }
        if let Some((_, index)) = self.open.take() {
            events.push(StreamEvent::ContentBlockStop { index });
        }
        events.push(StreamEvent::MessageStop);
    }
}

/// One tool call, as far as the encoder has seen it.
#[derive(Debug)]
struct Call {
    name: String,
    /// `input.description`, when the input has one. Used to match overdubs to calls.
    description: Option<String>,
    /// No result yet.
    open: bool,
    /// The tool is running: it was started and has no result yet. A call the gate blocked, or one
    /// the model only asked for, never is. Only a running call can have started an overdub.
    running: bool,
    /// An overdub has been matched to this call.
    linked: bool,
    /// The `assistant` line holding this call has been written.
    announced: bool,
}

/// The id of the one call in `calls`. `None` when there is none, or more than one.
fn only(calls: &[(&String, &Call)]) -> Option<String> {
    match calls {
        [(id, _)] => Some(String::clone(id)),
        _ => None,
    }
}

/// State of one agent: the main one, or one overdub.
#[derive(Debug, Default)]
struct Scope {
    draft: Option<Draft>,
    calls: HashMap<String, Call>,
    /// Lines about calls whose `assistant` line has not been written yet.
    early: Vec<(String, OutMessage)>,
    /// Model requests in the current turn.
    steps: u32,
}

impl Scope {
    fn call_mut(&mut self, id: &str, name: &str) -> &mut Call {
        self.calls.entry(id.to_string()).or_insert_with(|| Call {
            name: name.to_string(),
            description: None,
            open: true,
            running: false,
            linked: false,
            announced: false,
        })
    }

    /// Write a line about a call now, or hold it until the call's `assistant` line is out.
    fn emit(&mut self, call_id: &str, line: OutMessage, out: &mut Vec<OutMessage>) {
        if self.calls.get(call_id).is_some_and(|call| call.announced) {
            out.push(line);
        } else {
            self.early.push((call_id.to_string(), line));
        }
    }

    /// Write held lines whose call has been announced, keeping their order.
    fn release(&mut self, out: &mut Vec<OutMessage>) {
        if self.early.is_empty() {
            return;
        }
        let mut waiting = Vec::new();
        for (call_id, line) in std::mem::take(&mut self.early) {
            if self.calls.get(&call_id).is_some_and(|call| call.announced) {
                out.push(line);
            } else {
                waiting.push((call_id, line));
            }
        }
        self.early = waiting;
    }

    /// Write every held line. Used when a turn or the run ends, so nothing is lost.
    fn release_all(&mut self, out: &mut Vec<OutMessage>) {
        out.extend(self.early.drain(..).map(|(_, line)| line));
    }

    /// Pick the tool call an overdub belongs to, or `None`. This never guesses: a wrong link
    /// would file a helper's work under a call that did not ask for it, and nothing later in the
    /// stream could put that right.
    ///
    /// Only a running call (started, no result yet) can have started an overdub. Among those,
    /// in this order:
    ///
    /// 1. the one call whose `input.description` equals the overdub's description;
    /// 2. when several running calls have that description, the one of them that no overdub has
    ///    been matched to yet;
    /// 3. when no running call has that description, the only running call there is (a tool
    ///    may start several overdubs, so it does not matter whether it already has one).
    ///
    /// Anything else is ambiguous.
    fn claim(&mut self, description: &str) -> Option<String> {
        let chosen = {
            let running: Vec<(&String, &Call)> =
                self.calls.iter().filter(|(_, call)| call.running).collect();
            let described: Vec<(&String, &Call)> = running
                .iter()
                .copied()
                .filter(|(_, call)| call.description.as_deref() == Some(description))
                .collect();
            match described.len() {
                0 => only(&running),
                1 => only(&described),
                _ => {
                    let free: Vec<(&String, &Call)> = described
                        .iter()
                        .copied()
                        .filter(|(_, call)| !call.linked)
                        .collect();
                    only(&free)
                }
            }
        }?;
        if let Some(call) = self.calls.get_mut(&chosen) {
            call.linked = true;
        }
        Some(chosen)
    }

    /// End the turn: forget its calls and return the text of a request that never completed.
    fn end_turn(&mut self) -> (u32, Option<String>) {
        let unfinished = self
            .draft
            .take()
            .map(|draft| draft.text)
            .filter(|text| !text.is_empty());
        let steps = self.steps;
        self.steps = 0;
        self.calls.clear();
        (steps, unfinished)
    }
}

/// One overdub: the call that started it, and its own state.
#[derive(Debug, Default)]
struct Overdub {
    link: Option<String>,
    scope: Scope,
}

/// Turns [`AgentEvent`]s into `recode-line@v1` output lines.
///
/// Feed every event to [`encode`](Encoder::encode) in the order the agent sent it and write the
/// returned lines in order. When the event stream ends, call [`finish`](Encoder::finish) once
/// (or [`fail`](Encoder::fail) for an error the agent did not report) and write those lines too.
/// The last of them is the `result`. After that the encoder returns nothing.
#[derive(Debug)]
pub struct Encoder {
    options: EncoderOptions,
    session: SessionInfo,
    phase: Phase,
    held: Vec<Held>,
    take: Option<String>,
    main: Scope,
    overdubs: HashMap<String, Overdub>,
    /// Model requests the main agent started.
    steps: u32,
    turn_open: bool,
    outcome: Option<Outcome>,
    /// Text of the main agent's last whole reply in the current turn.
    last_text: Option<String>,
    usage: Option<Usage>,
    cost_micro_usd: Option<u64>,
    denials: Vec<PermissionDenial>,
    exit_code: Option<i32>,
}

impl Encoder {
    /// A fresh encoder. Nothing is written until the first event.
    pub fn new(options: EncoderOptions, session: SessionInfo) -> Self {
        Self {
            options,
            session,
            phase: Phase::Waiting,
            held: Vec::new(),
            take: None,
            main: Scope::default(),
            overdubs: HashMap::new(),
            steps: 0,
            turn_open: false,
            outcome: None,
            last_text: None,
            usage: None,
            cost_micro_usd: None,
            denials: Vec::new(),
            exit_code: None,
        }
    }

    /// The options this encoder was built with.
    pub fn options(&self) -> EncoderOptions {
        self.options
    }

    /// The take id, once the take is open.
    pub fn session_id(&self) -> Option<&str> {
        self.take.as_deref()
    }

    /// Whether the `result` line has been produced.
    pub fn is_finished(&self) -> bool {
        self.phase == Phase::Finished
    }

    /// The exit code that goes with the `result` line: 0, 1 or 2. `None` until the run is finished.
    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    /// Start a stream without a saved take, so later events can be written immediately.
    ///
    /// The init line has a null session id. Events already held while waiting are replayed after
    /// it, in order. Calling this after the stream has started or finished does nothing. If a
    /// take is subsequently opened, its own init is emitted as usual.
    pub fn start_without_take(&mut self) -> Vec<OutMessage> {
        let mut out = Vec::new();
        if self.phase == Phase::Waiting {
            self.open_without_take(&mut out);
        }
        out
    }

    /// Start without a saved take while reporting a known `connection/model` identity.
    /// Like [`Self::start_without_take`], this does nothing after the stream starts or finishes.
    pub fn start_without_take_with_model(&mut self, model: impl Into<String>) -> Vec<OutMessage> {
        let mut out = self.start_without_take();
        if let Some(OutMessage::System(SystemMessage::Init(init))) = out.first_mut() {
            init.model = Some(model.into());
        }
        out
    }

    /// Convert one event. Returns the lines to write, in order; often none.
    ///
    /// Events that arrive before [`AgentEvent::TakeOpened`] are held, so that `init` can be the
    /// first line, and are written right after it. After the result has been produced every event
    /// is dropped.
    pub fn encode(&mut self, event: &AgentEvent) -> Vec<OutMessage> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Finished => {}
            Phase::Open => self.dispatch(None, event, &mut out),
            Phase::Waiting => {
                if matches!(event, AgentEvent::TakeOpened { .. }) {
                    self.phase = Phase::Open;
                    self.dispatch(None, event, &mut out);
                    self.replay(&mut out);
                } else {
                    self.held.push(Held::Event(Box::new(event.clone())));
                    if self.held.len() > HOLD_LIMIT {
                        self.open_without_take(&mut out);
                    }
                }
            }
        }
        out
    }

    /// Report an input line that could not be used, as a `system`/`input_error` line.
    pub fn input_error(&mut self, error: &LineError) -> Vec<OutMessage> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Finished => {}
            Phase::Waiting => {
                self.held.push(Held::InputError(error.clone()));
                if self.held.len() > HOLD_LIMIT {
                    self.open_without_take(&mut out);
                }
            }
            Phase::Open => out.push(self.input_error_line(error)),
        }
        out
    }

    /// End the stream. The outcome is that of the main agent's last turn: `success` when it ended
    /// on its own, an error subtype when it failed, was cut, was refused, ran out of output, or
    /// was still running. `duration_ms` is the wall-clock time of the run, measured by the caller.
    ///
    /// Returns the lines to write; the last one is the `result`. A second call returns nothing.
    pub fn finish(&mut self, duration_ms: u64) -> Vec<OutMessage> {
        self.end(None, duration_ms)
    }

    /// End the stream with an error the agent did not report as an event. Works at any point,
    /// also before a take exists: `init` is then written with a `null` session id.
    ///
    /// Returns the lines to write; the last one is the `result`. Returns nothing if the stream
    /// has already ended.
    pub fn fail(&mut self, failure: Failure, duration_ms: u64) -> Vec<OutMessage> {
        self.end(Some(failure), duration_ms)
    }

    fn end(&mut self, forced: Option<Failure>, duration_ms: u64) -> Vec<OutMessage> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Finished => return out,
            Phase::Waiting => self.open_without_take(&mut out),
            Phase::Open => {}
        }
        self.release_everything(&mut out);

        let last_stop = match &self.outcome {
            Some(Outcome::Finished(stop)) if !self.turn_open => Some(stop_name(stop)),
            _ => None,
        };
        let ending = match forced {
            Some(failure) => Ending::failure(
                if failure.configuration {
                    ResultSubtype::ErrorConfiguration
                } else {
                    subtype_for_code(&failure.code)
                },
                failure.code,
                failure.message,
                failure.retryable,
            ),
            None => self.natural_ending(),
        };
        let result = ResultLine {
            is_error: ending.subtype != ResultSubtype::Success,
            subtype: ending.subtype,
            duration_ms,
            num_turns: self.steps,
            result: self.last_text.clone(),
            error: ending.error,
            error_code: ending.error_code,
            retryable: ending.retryable,
            stop_reason: last_stop,
            usage: self.usage.as_ref().map(WireUsage::from),
            total_cost_usd: self.cost_micro_usd.map(micro_to_usd),
            total_cost_micro_usd: self.cost_micro_usd,
            permission_denials: std::mem::take(&mut self.denials),
            session_id: self.take.clone(),
        };
        self.exit_code = Some(result.exit_code());
        self.phase = Phase::Finished;
        out.push(OutMessage::Result(result));
        out
    }

    fn natural_ending(&self) -> Ending {
        if self.turn_open {
            return Ending::failure(
                ResultSubtype::ErrorDuringExecution,
                "turn_incomplete".into(),
                "the run ended while a turn was still in progress".into(),
                false,
            );
        }
        match &self.outcome {
            None => Ending::success(),
            Some(Outcome::Failed {
                code,
                message,
                retryable,
            }) => Ending::failure(
                subtype_for_code(code),
                code.clone(),
                message.clone(),
                *retryable,
            ),
            Some(Outcome::Finished(stop)) => match stop {
                StopReason::Cancelled => Ending::failure(
                    ResultSubtype::ErrorCancelled,
                    CANCELLED_CODE.into(),
                    "the turn was cut".into(),
                    false,
                ),
                StopReason::MaxTokens => Ending::failure(
                    ResultSubtype::ErrorMaxTokens,
                    "max_tokens".into(),
                    "the model reached its output limit before it finished".into(),
                    false,
                ),
                StopReason::Refusal { explanation, .. } => Ending::failure(
                    ResultSubtype::ErrorRefusal,
                    "refusal".into(),
                    explanation
                        .clone()
                        .unwrap_or_else(|| "the provider declined to answer".into()),
                    false,
                ),
                StopReason::EndTurn
                | StopReason::ToolUse
                | StopReason::PauseTurn
                | StopReason::Other { .. } => Ending::success(),
            },
        }
    }

    /// Write every line still held for a tool call, the main agent's first, then each overdub's
    /// in the order of their ids.
    fn release_everything(&mut self, out: &mut Vec<OutMessage>) {
        self.main.release_all(out);
        let mut ids: Vec<String> = self.overdubs.keys().cloned().collect();
        ids.sort_unstable();
        for id in ids {
            if let Some(overdub) = self.overdubs.get_mut(&id) {
                overdub.scope.release_all(out);
            }
        }
    }

    /// Start the stream although no take was opened.
    fn open_without_take(&mut self, out: &mut Vec<OutMessage>) {
        self.phase = Phase::Open;
        out.push(OutMessage::System(SystemMessage::Init(Init {
            protocol: LINE_PROTOCOL.to_string(),
            session_id: None,
            cwd: self.session.cwd.clone(),
            model: None,
            tools: self.session.tools.clone(),
            mcp_servers: self.session.mcp_servers.clone(),
            gain: None,
            title: None,
            resumed: false,
            version: self.session.version.clone(),
        })));
        self.replay(out);
    }

    fn replay(&mut self, out: &mut Vec<OutMessage>) {
        for held in std::mem::take(&mut self.held) {
            match held {
                Held::Event(event) => self.dispatch(None, &event, out),
                Held::InputError(error) => out.push(self.input_error_line(&error)),
            }
        }
    }

    fn input_error_line(&self, error: &LineError) -> OutMessage {
        OutMessage::System(SystemMessage::InputError {
            line: error.line(),
            error: error.to_string(),
            error_code: error.code().to_string(),
            parent_tool_use_id: None,
            session_id: self.take.clone(),
        })
    }

    fn scope_mut(&mut self, scope: Option<&str>) -> &mut Scope {
        match scope {
            None => &mut self.main,
            Some(id) => &mut self.overdubs.entry(id.to_string()).or_default().scope,
        }
    }

    /// The `parent_tool_use_id` for lines from `scope`: `None` for the main agent, otherwise the
    /// call that started the overdub, or the overdub's own id when that call is not known.
    fn parent_of(&self, scope: Option<&str>) -> Option<String> {
        let id = scope?;
        let link = self
            .overdubs
            .get(id)
            .and_then(|overdub| overdub.link.clone());
        Some(link.unwrap_or_else(|| id.to_string()))
    }

    fn dispatch(&mut self, scope: Option<&str>, event: &AgentEvent, out: &mut Vec<OutMessage>) {
        let parent = self.parent_of(scope);
        let session = self.take.clone();
        let main = scope.is_none();
        let system = |message: SystemMessage| OutMessage::System(message);

        match event {
            AgentEvent::TakeOpened {
                take,
                gain,
                model,
                cwd,
                title,
                resumed,
            } => {
                // An overdub's own take is not announced. A second `init` is written only when
                // the main agent moves to a different take.
                if main && self.take.as_deref() != Some(take.as_str()) {
                    // Lines held under the old take are written before the new one is announced.
                    self.release_everything(out);
                    self.take = Some(take.as_str().to_string());
                    out.push(system(SystemMessage::Init(Init {
                        protocol: LINE_PROTOCOL.to_string(),
                        session_id: self.take.clone(),
                        cwd: Some(cwd.clone()),
                        model: Some(model.clone()),
                        tools: self.session.tools.clone(),
                        mcp_servers: self.session.mcp_servers.clone(),
                        gain: Some(*gain),
                        title: title.clone(),
                        resumed: *resumed,
                        version: self.session.version.clone(),
                    })));
                }
            }
            AgentEvent::UserMessage {
                message,
                text,
                delivery,
            } => out.push(OutMessage::User(UserLine {
                message: UserBody {
                    id: Some(message.as_str().to_string()),
                    role: Role::User,
                    content: vec![ContentBlock::Text { text: text.clone() }],
                },
                delivery: Some(*delivery),
                tool: None,
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::Pending { count } => out.push(system(SystemMessage::Pending {
                count: *count,
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::TurnStarted { .. } => {
                let state = self.scope_mut(scope);
                state.steps = 0;
                state.draft = None;
                if main {
                    self.turn_open = true;
                    self.outcome = None;
                    self.last_text = None;
                }
            }
            AgentEvent::StepStarted { .. } => {
                let state = self.scope_mut(scope);
                state.steps += 1;
                // A request that was still being written is abandoned by the next one.
                state.draft = Some(Draft::default());
                if main {
                    self.steps += 1;
                    self.turn_open = true;
                }
            }
            AgentEvent::TextDelta { delta, .. } => {
                if delta.is_empty() {
                    return;
                }
                let partial = self.options.partial_messages;
                let draft = self.scope_mut(scope).draft.get_or_insert_default();
                draft.text.push_str(delta);
                if partial {
                    let mut events = Vec::new();
                    let index = draft.open_block(
                        BlockKind::Text,
                        ContentBlock::Text {
                            text: String::new(),
                        },
                        &mut events,
                    );
                    events.push(StreamEvent::ContentBlockDelta {
                        index,
                        delta: Delta::TextDelta {
                            text: delta.clone(),
                        },
                    });
                    push_stream(out, events, &parent, &session);
                }
            }
            AgentEvent::ThinkingDelta { delta, .. } => {
                if delta.is_empty() || !self.options.thinking || !self.options.partial_messages {
                    return;
                }
                let draft = self.scope_mut(scope).draft.get_or_insert_default();
                let mut events = Vec::new();
                let index = draft.open_block(
                    BlockKind::Thinking,
                    ContentBlock::Thinking {
                        thinking: String::new(),
                    },
                    &mut events,
                );
                events.push(StreamEvent::ContentBlockDelta {
                    index,
                    delta: Delta::ThinkingDelta {
                        thinking: delta.clone(),
                    },
                });
                push_stream(out, events, &parent, &session);
            }
            AgentEvent::ToolCallDraft { call_id, name, .. } => {
                if !self.options.partial_messages {
                    return;
                }
                let draft = self.scope_mut(scope).draft.get_or_insert_default();
                let mut events = Vec::new();
                draft.open_block(
                    BlockKind::Tool,
                    ContentBlock::ToolUse {
                        id: call_id.clone(),
                        name: name.clone(),
                        input: Value::Object(serde_json::Map::new()),
                    },
                    &mut events,
                );
                push_stream(out, events, &parent, &session);
            }
            AgentEvent::AssistantMessage { message, .. } => {
                let line = self.assistant_line(message, parent.clone(), session.clone());
                let partial = self.options.partial_messages;
                let calls = message.tool_calls();
                let state = self.scope_mut(scope);
                // The draft is done either way; only partial mode has open blocks to close.
                let draft = state.draft.take();
                if let Some(mut draft) = draft.filter(|_| partial) {
                    let mut events = Vec::new();
                    draft.close(&mut events);
                    push_stream(out, events, &parent, &session);
                }
                // Calls that already have a result belong to an earlier request.
                state.calls.retain(|_, call| call.open);
                for call in &calls {
                    let description = description_of(&call.input);
                    let entry = state.call_mut(&call.id, &call.name);
                    entry.announced = true;
                    entry.name.clone_from(&call.name);
                    if entry.description.is_none() {
                        entry.description = description;
                    }
                }
                out.push(line);
                state.release(out);
                if main {
                    self.last_text = Some(message.text());
                }
            }
            AgentEvent::ToolStarted { call, effect, .. } => {
                let line = system(SystemMessage::ToolStarted {
                    tool_use_id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                    effect: *effect,
                    parent_tool_use_id: parent,
                    session_id: session,
                });
                let state = self.scope_mut(scope);
                let entry = state.call_mut(&call.id, &call.name);
                entry.open = true;
                entry.running = true;
                if let Some(description) = description_of(&call.input) {
                    entry.description = Some(description);
                }
                state.emit(&call.id, line, out);
            }
            AgentEvent::ToolProgress { .. } => {}
            AgentEvent::ToolFinished {
                call_id,
                name,
                output,
                duration_ms,
                ..
            } => {
                let line =
                    self.tool_result_line(call_id, name, output, *duration_ms, parent, session);
                let state = self.scope_mut(scope);
                let entry = state.call_mut(call_id, name);
                entry.open = false;
                entry.running = false;
                state.emit(call_id, line, out);
            }
            AgentEvent::Gate {
                call_id, verdict, ..
            } => {
                let state = self.scope_mut(scope);
                let tool_name = state.calls.get(call_id).map(|call| call.name.clone());
                let (word, by, code, message) = match verdict {
                    GateVerdict::Allowed => (Verdict::Allowed, None, None, None),
                    GateVerdict::Asking => (Verdict::Asking, None, None, None),
                    GateVerdict::Modified { by } => {
                        (Verdict::Modified, Some(by.clone()), None, None)
                    }
                    GateVerdict::Synthesized { by } => {
                        (Verdict::Synthesized, Some(by.clone()), None, None)
                    }
                    GateVerdict::Blocked { code, message, by } => (
                        Verdict::Blocked,
                        Some(by.clone()),
                        Some(code.clone()),
                        Some(message.clone()),
                    ),
                };
                let line = system(SystemMessage::Gate {
                    tool_use_id: call_id.clone(),
                    tool_name: tool_name.clone(),
                    verdict: word,
                    by,
                    code,
                    message,
                    parent_tool_use_id: parent.clone(),
                    session_id: session,
                });
                state.emit(call_id, line, out);
                if let GateVerdict::Blocked { code, message, by } = verdict {
                    self.denials.push(PermissionDenial {
                        tool_name,
                        tool_use_id: call_id.clone(),
                        code: code.clone(),
                        message: message.clone(),
                        by: by.clone(),
                        parent_tool_use_id: parent,
                    });
                }
            }
            AgentEvent::Asked { id, question } => out.push(system(SystemMessage::Ask {
                id: id.clone(),
                question: question.clone(),
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::AskClosed { id } => out.push(system(SystemMessage::AskClosed {
                id: id.clone(),
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::Meter {
                last,
                total,
                cost_micro_usd,
                context_used,
                context_window,
                ..
            } => {
                if main {
                    // All-null totals mean the total is unknown, including after a later failed
                    // request. Clear an older total instead of carrying it into the result.
                    self.usage = (*total != Usage::default()).then_some(*total);
                    self.cost_micro_usd = *cost_micro_usd;
                }
                out.push(system(SystemMessage::Meter {
                    usage: WireUsage::from(last),
                    total_usage: WireUsage::from(total),
                    total_cost_usd: cost_micro_usd.map(micro_to_usd),
                    total_cost_micro_usd: *cost_micro_usd,
                    context_used: *context_used,
                    context_window: *context_window,
                    parent_tool_use_id: parent,
                    session_id: session,
                }));
            }
            AgentEvent::Bounced {
                before_tokens,
                after_tokens,
            } => out.push(system(SystemMessage::Bounce {
                before_tokens: *before_tokens,
                after_tokens: *after_tokens,
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::OverdubStarted {
                id,
                description,
                background,
                ..
            } => {
                let link = self.scope_mut(scope).claim(description);
                let overdub = self.overdubs.entry(id.clone()).or_default();
                // A resumed overdub keeps its first link unless a new call can be matched.
                if link.is_some() {
                    overdub.link = link;
                }
                out.push(system(SystemMessage::OverdubStarted {
                    overdub_id: id.clone(),
                    tool_use_id: overdub.link.clone(),
                    description: description.clone(),
                    background: *background,
                    parent_tool_use_id: parent,
                    session_id: session,
                }));
            }
            AgentEvent::OverdubEvent { id, event } => {
                self.overdubs.entry(id.clone()).or_default();
                self.dispatch(Some(id.as_str()), event, out);
            }
            AgentEvent::OverdubFinished { id, ok, text } => {
                let mut tool_use_id = None;
                if let Some(overdub) = self.overdubs.get_mut(id) {
                    overdub.scope.release_all(out);
                    overdub.scope.draft = None;
                    tool_use_id.clone_from(&overdub.link);
                }
                out.push(system(SystemMessage::OverdubFinished {
                    overdub_id: id.clone(),
                    tool_use_id,
                    status: if *ok {
                        OverdubStatus::Completed
                    } else {
                        OverdubStatus::Failed
                    },
                    result: text.clone(),
                    parent_tool_use_id: parent,
                    session_id: session,
                }));
            }
            AgentEvent::Titled { title } => out.push(system(SystemMessage::Title {
                title: title.clone(),
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::HelperReport {
                id, tool, output, ..
            } => out.push(system(SystemMessage::HelperReport {
                id: id.clone(),
                tool: tool.clone(),
                is_error: output.is_error,
                text: output.text(),
                data: (!output.data.is_null()).then(|| output.data.clone()),
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::Notice { level, text } => out.push(system(SystemMessage::Notice {
                level: *level,
                text: text.clone(),
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::TurnFinished { stop, .. } => {
                let state = self.scope_mut(scope);
                state.release_all(out);
                let (steps, unfinished_text) = state.end_turn();
                out.push(system(SystemMessage::TurnFinished {
                    stop_reason: stop_name(stop),
                    steps,
                    unfinished_text,
                    parent_tool_use_id: parent,
                    session_id: session,
                }));
                if main {
                    // Fail closed. Only a turn in progress can end well: when the agent reported
                    // a failure and then also closes the same turn, the failure stands, whatever
                    // stop reason comes with the closing event.
                    let failed = matches!(self.outcome, Some(Outcome::Failed { .. }));
                    if self.turn_open || !failed {
                        self.outcome = Some(Outcome::Finished(stop.clone()));
                    }
                    self.turn_open = false;
                }
            }
            AgentEvent::Failed {
                code,
                message,
                retryable,
                ..
            } => {
                let state = self.scope_mut(scope);
                state.release_all(out);
                let (steps, unfinished_text) = state.end_turn();
                out.push(system(SystemMessage::TurnFailed {
                    error: message.clone(),
                    error_code: code.clone(),
                    retryable: *retryable,
                    steps,
                    unfinished_text,
                    parent_tool_use_id: parent,
                    session_id: session,
                }));
                if main {
                    self.turn_open = false;
                    self.outcome = Some(Outcome::Failed {
                        code: code.clone(),
                        message: message.clone(),
                        retryable: *retryable,
                    });
                }
            }
            AgentEvent::Idle => out.push(system(SystemMessage::Idle {
                parent_tool_use_id: parent,
                session_id: session,
            })),
            AgentEvent::Closed => {}
        }
    }

    fn assistant_line(
        &self,
        message: &Message,
        parent: Option<String>,
        session: Option<String>,
    ) -> OutMessage {
        let refusal = match &message.meta.stop {
            Some(StopReason::Refusal {
                category,
                explanation,
            }) if category.is_some() || explanation.is_some() => Some(Refusal {
                category: category.clone(),
                explanation: explanation.clone(),
            }),
            _ => None,
        };
        OutMessage::Assistant(AssistantLine {
            message: AssistantBody {
                id: message.id.as_str().to_string(),
                kind: MessageType::Message,
                role: Role::Assistant,
                model: message.origin.as_ref().map(|origin| origin.model.clone()),
                content: self.content(&message.blocks),
                stop_reason: message.meta.stop.as_ref().map(stop_name),
                refusal,
                usage: message.meta.usage.as_ref().map(WireUsage::from),
            },
            parent_tool_use_id: parent,
            session_id: session,
        })
    }

    fn tool_result_line(
        &self,
        call_id: &str,
        name: &str,
        output: &ToolOutput,
        duration_ms: u64,
        parent: Option<String>,
        session: Option<String>,
    ) -> OutMessage {
        OutMessage::User(UserLine {
            message: UserBody {
                id: None,
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: call_id.to_string(),
                    content: self.tool_content(&output.parts),
                    is_error: output.is_error,
                }],
            },
            delivery: None,
            tool: Some(ToolMeta {
                name: name.to_string(),
                duration_ms,
                data: (!output.data.is_null()).then(|| output.data.clone()),
                // `Display` is plain strings and numbers; turning it into JSON cannot fail. If it
                // ever did, the view would be left out rather than the whole result lost.
                display: output
                    .display
                    .as_ref()
                    .and_then(|display| serde_json::to_value(display).ok()),
            }),
            parent_tool_use_id: parent,
            session_id: session,
        })
    }

    fn content(&self, blocks: &[Block]) -> Vec<ContentBlock> {
        let mut out = Vec::with_capacity(blocks.len());
        for block in blocks {
            match block {
                Block::Text { text } => out.push(ContentBlock::Text { text: text.clone() }),
                Block::Thinking { text } => {
                    if self.options.thinking {
                        out.push(ContentBlock::Thinking {
                            thinking: text.clone(),
                        });
                    }
                }
                Block::ToolCall { id, name, input } => out.push(ContentBlock::ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                }),
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } => out.push(ContentBlock::ToolResult {
                    tool_use_id: call_id.clone(),
                    content: self.tool_content(parts),
                    is_error: *is_error,
                }),
                Block::Image { source } => out.push(ContentBlock::Image {
                    source: self.media(source),
                }),
                Block::Document {
                    media_type,
                    data,
                    name,
                } => out.push(ContentBlock::Document {
                    source: self.base64(media_type, data),
                    name: name.clone(),
                }),
                Block::Opaque { family, raw } => out.push(ContentBlock::Opaque {
                    family: family.clone(),
                    raw_type: raw.get("type").and_then(Value::as_str).map(str::to_string),
                }),
            }
        }
        out
    }

    /// Text-only output becomes one string, parts joined with newlines. Output with an image
    /// becomes a list of blocks.
    fn tool_content(&self, parts: &[Part]) -> ToolResultContent {
        if parts.iter().all(|part| matches!(part, Part::Text { .. })) {
            let mut text = String::new();
            for part in parts {
                if let Part::Text { text: piece } = part {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(piece);
                }
            }
            return ToolResultContent::Text(text);
        }
        ToolResultContent::Blocks(
            parts
                .iter()
                .map(|part| match part {
                    Part::Text { text } => ContentBlock::Text { text: text.clone() },
                    Part::Image { source } => ContentBlock::Image {
                        source: self.media(source),
                    },
                })
                .collect(),
        )
    }

    fn media(&self, source: &ImageSource) -> MediaSource {
        match source {
            // A `data:` address holds the bytes themselves, so it is treated like base64 data.
            ImageSource::Url { url } => match data_url(url) {
                Some((media_type, bytes)) if !self.options.inline_media => {
                    MediaSource::Omitted { media_type, bytes }
                }
                _ => MediaSource::Url { url: url.clone() },
            },
            ImageSource::Base64 { media_type, data } => self.base64(media_type, data),
        }
    }

    fn base64(&self, media_type: &str, data: &str) -> MediaSource {
        if self.options.inline_media {
            MediaSource::Base64 {
                media_type: media_type.to_string(),
                data: data.to_string(),
            }
        } else {
            MediaSource::Omitted {
                media_type: media_type.to_string(),
                bytes: base64_decoded_len(data),
            }
        }
    }
}

/// How the run ended, before it is written into the result line.
struct Ending {
    subtype: ResultSubtype,
    error: Option<String>,
    error_code: Option<String>,
    retryable: Option<bool>,
}

impl Ending {
    fn success() -> Self {
        Self {
            subtype: ResultSubtype::Success,
            error: None,
            error_code: None,
            retryable: None,
        }
    }

    fn failure(subtype: ResultSubtype, code: String, message: String, retryable: bool) -> Self {
        Self {
            subtype,
            error: Some(message),
            error_code: Some(code),
            retryable: Some(retryable),
        }
    }
}

fn subtype_for_code(code: &str) -> ResultSubtype {
    if MAX_TURNS_CODES.contains(&code) {
        ResultSubtype::ErrorMaxTurns
    } else if CONFIGURATION_CODES.contains(&code) {
        ResultSubtype::ErrorConfiguration
    } else if code == CANCELLED_CODE {
        ResultSubtype::ErrorCancelled
    } else {
        ResultSubtype::ErrorDuringExecution
    }
}

fn push_stream(
    out: &mut Vec<OutMessage>,
    events: Vec<StreamEvent>,
    parent: &Option<String>,
    session: &Option<String>,
) {
    out.extend(events.into_iter().map(|event| {
        OutMessage::StreamEvent(StreamEventLine {
            event,
            parent_tool_use_id: parent.clone(),
            session_id: session.clone(),
        })
    }));
}

fn description_of(input: &Value) -> Option<String> {
    input
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The wire name of a stop reason.
pub fn stop_name(stop: &StopReason) -> String {
    match stop {
        StopReason::EndTurn => "end_turn".to_string(),
        StopReason::ToolUse => "tool_use".to_string(),
        StopReason::MaxTokens => "max_tokens".to_string(),
        StopReason::PauseTurn => "pause_turn".to_string(),
        StopReason::Refusal { .. } => "refusal".to_string(),
        StopReason::Cancelled => "cancelled".to_string(),
        StopReason::Other { name } => name.clone(),
    }
}

/// Micro-dollars as dollars. Exact for every amount a run can reach (below 2^53 micro-dollars).
fn micro_to_usd(micro: u64) -> f64 {
    micro as f64 / 1_000_000.0
}

/// Size of the data a base64 string decodes to, from its length alone.
fn base64_decoded_len(data: &str) -> u64 {
    let significant = data.trim_end_matches('=').len() as u64;
    significant * 3 / 4
}

/// The longest media type repeated from a `data:` address. Real ones are far shorter.
const MEDIA_TYPE_MAX: usize = 127;

/// The media type and the size of the data inside a `data:` address
/// (`data:[<media type>][;base64],<data>`). `None` for every other address, and for one with no
/// comma, which is not a `data:` address at all.
fn data_url(url: &str) -> Option<(String, u64)> {
    let scheme = url.get(..5)?;
    if !scheme.eq_ignore_ascii_case("data:") {
        return None;
    }
    // `get(..5)` succeeded, so 5 is a character boundary and this cannot fail either.
    let (header, payload) = url.get(5..)?.split_once(',')?;
    let mut parts = header.split(';');
    // With no media type the standard says `text/plain`.
    let media_type = parts
        .next()
        .filter(|kind| !kind.is_empty())
        .unwrap_or("text/plain");
    let bytes = if parts.any(|part| part.eq_ignore_ascii_case("base64")) {
        base64_decoded_len(payload)
    } else {
        percent_decoded_len(payload)
    };
    Some((media_type.chars().take(MEDIA_TYPE_MAX).collect(), bytes))
}

/// Size of the data a percent-encoded string decodes to: `%` and two hex digits are one byte.
fn percent_decoded_len(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let hex = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_hexdigit);
    let (mut at, mut count) = (0, 0);
    while at < bytes.len() {
        let escaped = bytes.get(at) == Some(&b'%') && hex(at + 1) && hex(at + 2);
        at += if escaped { 3 } else { 1 };
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::{Gain, LlmError, NoticeLevel, RunId, TakeId};
    use serde_json::json;

    fn take() -> TakeId {
        TakeId::from_parts(1, [1; 10])
    }

    fn run() -> RunId {
        RunId::from_parts(2, [2; 10])
    }

    fn opened() -> AgentEvent {
        AgentEvent::TakeOpened {
            take: take(),
            gain: Gain::Warm,
            model: "mock/echo".into(),
            cwd: "/work".into(),
            title: None,
            resumed: false,
        }
    }

    fn encoder(options: EncoderOptions) -> Encoder {
        Encoder::new(options, SessionInfo::default())
    }

    fn types(lines: &[OutMessage]) -> Vec<String> {
        lines
            .iter()
            .map(|line| match line {
                OutMessage::System(message) => format!("system/{}", message.subtype()),
                other => other.type_name().to_string(),
            })
            .collect()
    }

    #[test]
    fn base64_length_is_computed_without_decoding() {
        assert_eq!(base64_decoded_len(""), 0);
        assert_eq!(base64_decoded_len("TQ=="), 1);
        assert_eq!(base64_decoded_len("TWE="), 2);
        assert_eq!(base64_decoded_len("TWFu"), 3);
        assert_eq!(base64_decoded_len("TWFuTQ"), 4);
    }

    #[test]
    fn events_before_the_take_are_held_until_init() {
        let mut encoder = encoder(EncoderOptions::default());
        let early = encoder.encode(&AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: "starting".into(),
        });
        assert!(early.is_empty());
        let lines = encoder.encode(&opened());
        assert_eq!(types(&lines), ["system/init", "system/notice"]);
        assert_eq!(lines[1].session_id(), Some(take().as_str()));
    }

    #[test]
    fn a_helper_report_is_a_system_line_with_its_text_and_data() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.encode(&opened());
        let mut output = ToolOutput::ok("Read-only code helper report");
        output.data = json!({"helper_kind": "code", "tool_errors": 0});
        let lines = encoder.encode(&AgentEvent::HelperReport {
            run: RunId::new(),
            id: "bg1".into(),
            tool: "delegate_investigation".into(),
            output,
        });
        assert_eq!(types(&lines), ["system/helper_report"]);
        let value = serde_json::to_value(&lines[0]).unwrap();
        assert_eq!(value["id"], "bg1");
        assert_eq!(value["tool"], "delegate_investigation");
        assert_eq!(value["is_error"], false);
        assert_eq!(value["text"], "Read-only code helper report");
        assert_eq!(value["data"]["helper_kind"], "code");
        assert_eq!(value["session_id"], take().as_str());
        assert!(value["parent_tool_use_id"].is_null());
    }

    #[test]
    fn the_hold_is_bounded() {
        let mut encoder = encoder(EncoderOptions::default());
        let mut lines = Vec::new();
        for _ in 0..=HOLD_LIMIT {
            lines.extend(encoder.encode(&AgentEvent::Idle));
        }
        assert_eq!(lines.len(), HOLD_LIMIT + 2);
        assert_eq!(types(&lines[..2]), ["system/init", "system/idle"]);
        assert_eq!(lines[0].session_id(), None);
        // The take opening late is announced with a second init.
        let late = encoder.encode(&opened());
        assert_eq!(types(&late), ["system/init"]);
        assert_eq!(late[0].session_id(), Some(take().as_str()));
        // The same take again says nothing.
        assert!(encoder.encode(&opened()).is_empty());
    }

    #[test]
    fn a_failure_before_any_take_still_gives_init_and_result() {
        let mut encoder = Encoder::new(
            EncoderOptions::default(),
            SessionInfo {
                cwd: Some("/work".into()),
                ..SessionInfo::default()
            },
        );
        let lines = encoder.fail(
            Failure::from_error(&LlmError::NoCredentials {
                connection: "anthropic".into(),
                hint: "set ANTHROPIC_API_KEY".into(),
            }),
            12,
        );
        assert_eq!(types(&lines), ["system/init", "result"]);
        let OutMessage::Result(result) = &lines[1] else {
            panic!("no result");
        };
        assert_eq!(result.subtype, ResultSubtype::ErrorConfiguration);
        assert_eq!(result.error_code.as_deref(), Some("no_credentials"));
        assert_eq!(result.session_id, None);
        assert_eq!(result.exit_code(), 2);
        assert_eq!(encoder.exit_code(), Some(2));
        assert!(encoder.is_finished());
        assert!(encoder.finish(13).is_empty());
        assert!(encoder.encode(&opened()).is_empty());
    }

    #[test]
    fn tool_lines_wait_for_the_assistant_line() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.encode(&opened());
        encoder.encode(&AgentEvent::TurnStarted { run: run() });
        let early = encoder.encode(&AgentEvent::ToolFinished {
            run: run(),
            call_id: "c1".into(),
            name: "read_file".into(),
            output: ToolOutput::ok("data"),
            duration_ms: 3,
        });
        assert!(early.is_empty());
        let message = Message::assistant(vec![Block::ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            input: json!({"path": "a"}),
        }]);
        let lines = encoder.encode(&AgentEvent::AssistantMessage {
            run: run(),
            message,
        });
        assert_eq!(types(&lines), ["assistant", "user"]);
    }

    #[test]
    fn held_tool_lines_are_written_when_the_turn_ends() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.encode(&opened());
        encoder.encode(&AgentEvent::TurnStarted { run: run() });
        encoder.encode(&AgentEvent::ToolFinished {
            run: run(),
            call_id: "stray".into(),
            name: "read_file".into(),
            output: ToolOutput::ok("data"),
            duration_ms: 3,
        });
        let lines = encoder.encode(&AgentEvent::TurnFinished {
            run: run(),
            stop: StopReason::EndTurn,
        });
        assert_eq!(types(&lines), ["user", "system/turn_finished"]);
    }

    #[test]
    fn an_open_turn_at_the_end_is_an_error() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.encode(&opened());
        encoder.encode(&AgentEvent::TurnStarted { run: run() });
        let lines = encoder.finish(5);
        let OutMessage::Result(result) = &lines[0] else {
            panic!("no result");
        };
        assert_eq!(result.subtype, ResultSubtype::ErrorDuringExecution);
        assert_eq!(result.error_code.as_deref(), Some("turn_incomplete"));
        assert!(result.is_error);
    }

    #[test]
    fn a_run_with_no_turn_succeeds_with_no_text() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.encode(&opened());
        let lines = encoder.finish(5);
        let OutMessage::Result(result) = &lines[0] else {
            panic!("no result");
        };
        assert_eq!(result.subtype, ResultSubtype::Success);
        assert_eq!(result.result, None);
        assert_eq!(result.num_turns, 0);
        assert_eq!(result.usage, None);
        assert_eq!(result.total_cost_usd, None);
        assert_eq!(encoder.exit_code(), Some(0));
    }

    #[test]
    fn stop_reasons_decide_the_result() {
        let cases = [
            (StopReason::EndTurn, ResultSubtype::Success, 0),
            (
                StopReason::Other {
                    name: "content_filter".into(),
                },
                ResultSubtype::Success,
                0,
            ),
            (StopReason::Cancelled, ResultSubtype::ErrorCancelled, 1),
            (StopReason::MaxTokens, ResultSubtype::ErrorMaxTokens, 1),
            (
                StopReason::Refusal {
                    category: None,
                    explanation: Some("no".into()),
                },
                ResultSubtype::ErrorRefusal,
                1,
            ),
        ];
        for (stop, subtype, exit) in cases {
            let mut encoder = encoder(EncoderOptions::default());
            encoder.encode(&opened());
            encoder.encode(&AgentEvent::TurnStarted { run: run() });
            encoder.encode(&AgentEvent::TurnFinished {
                run: run(),
                stop: stop.clone(),
            });
            let lines = encoder.finish(1);
            let OutMessage::Result(result) = &lines[0] else {
                panic!("no result");
            };
            assert_eq!(result.subtype, subtype, "{stop:?}");
            assert_eq!(result.exit_code(), exit);
            assert_eq!(result.stop_reason, Some(stop_name(&stop)));
            assert_eq!(result.is_error, exit != 0);
            assert_eq!(result.error.is_some(), exit != 0);
        }
    }

    #[test]
    fn failure_codes_decide_the_result() {
        let cases = [
            ("max_steps", ResultSubtype::ErrorMaxTurns, 1),
            ("unknown_model", ResultSubtype::ErrorConfiguration, 2),
            ("outcome_unknown", ResultSubtype::ErrorDuringExecution, 1),
        ];
        for (code, subtype, exit) in cases {
            let mut encoder = encoder(EncoderOptions::default());
            encoder.encode(&opened());
            encoder.encode(&AgentEvent::TurnStarted { run: run() });
            encoder.encode(&AgentEvent::Failed {
                run: Some(run()),
                code: code.into(),
                message: "it broke".into(),
                retryable: false,
            });
            let lines = encoder.finish(1);
            let OutMessage::Result(result) = &lines[0] else {
                panic!("no result");
            };
            assert_eq!(result.subtype, subtype, "{code}");
            assert_eq!(result.exit_code(), exit);
            assert_eq!(result.stop_reason, None);
        }
    }

    #[test]
    fn a_later_turn_replaces_an_earlier_failure() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.encode(&opened());
        encoder.encode(&AgentEvent::TurnStarted { run: run() });
        encoder.encode(&AgentEvent::Failed {
            run: Some(run()),
            code: "overloaded".into(),
            message: "busy".into(),
            retryable: true,
        });
        encoder.encode(&AgentEvent::TurnStarted { run: run() });
        encoder.encode(&AgentEvent::StepStarted {
            run: run(),
            step: 1,
        });
        encoder.encode(&AgentEvent::AssistantMessage {
            run: run(),
            message: Message::assistant(vec![Block::text("done")]),
        });
        encoder.encode(&AgentEvent::TurnFinished {
            run: run(),
            stop: StopReason::EndTurn,
        });
        let lines = encoder.finish(1);
        let OutMessage::Result(result) = &lines[0] else {
            panic!("no result");
        };
        assert_eq!(result.subtype, ResultSubtype::Success);
        assert_eq!(result.result.as_deref(), Some("done"));
        assert_eq!(result.num_turns, 1);
    }

    fn scope_with(calls: &[(&str, &str, Option<&str>, bool)]) -> Scope {
        let mut scope = Scope::default();
        for (id, name, description, running) in calls {
            let call = scope.call_mut(id, name);
            call.description = description.map(str::to_string);
            call.running = *running;
        }
        scope
    }

    #[test]
    fn overdubs_are_matched_to_running_calls_and_never_by_guess() {
        let mut scope = scope_with(&[
            ("c1", "read_file", None, true),
            ("c2", "overdub", Some("find the bug"), true),
            ("c3", "overdub", Some("write the test"), true),
            ("c4", "overdub", Some("never started"), false),
        ]);
        // The one running call with that description.
        assert_eq!(scope.claim("write the test").as_deref(), Some("c3"));
        // The same call may start another overdub.
        assert_eq!(scope.claim("write the test").as_deref(), Some("c3"));
        // No running call has this description and three are running: not decidable. The tool
        // name is no evidence, because other tools start helpers too.
        assert_eq!(scope.claim("something else"), None);
        // A call that is not running is no candidate, even with the right description.
        assert_eq!(scope.claim("never started"), None);

        // Exactly one call is running: it is that one, whatever the description.
        let mut scope = scope_with(&[
            ("c1", "needle", None, true),
            ("c2", "overdub", Some("done already"), false),
        ]);
        assert_eq!(scope.claim("anything").as_deref(), Some("c1"));
        assert_eq!(scope.claim("anything else").as_deref(), Some("c1"));

        // Nothing is running: nothing to link to.
        assert_eq!(Scope::default().claim("anything"), None);
    }

    #[test]
    fn calls_that_share_a_description_are_told_apart_only_by_what_is_already_linked() {
        let mut scope = scope_with(&[
            ("c1", "overdub", Some("check"), true),
            ("c2", "overdub", Some("check"), true),
        ]);
        // Both are free: which one is unknown.
        assert_eq!(scope.claim("check"), None);
        // One of them already has its overdub: the next one is the other's.
        if let Some(call) = scope.calls.get_mut("c1") {
            call.linked = true;
        }
        assert_eq!(scope.claim("check").as_deref(), Some("c2"));
        // Now both have one, and a third overdub with that description is undecidable again.
        assert_eq!(scope.claim("check"), None);
    }

    #[test]
    fn data_addresses_are_recognized_and_measured() {
        assert_eq!(
            data_url("data:image/png;base64,TWFu"),
            Some(("image/png".into(), 3))
        );
        assert_eq!(
            data_url("DaTa:image/svg+xml;charset=utf-8;BASE64,TQ=="),
            Some(("image/svg+xml".into(), 1))
        );
        assert_eq!(
            data_url("data:,hello%2C%20world"),
            Some(("text/plain".into(), 12))
        );
        assert_eq!(data_url("data:;base64,"), Some(("text/plain".into(), 0)));
        // A lone `%` or a half escape is a byte of its own.
        assert_eq!(percent_decoded_len("%"), 1);
        assert_eq!(percent_decoded_len("%4"), 2);
        assert_eq!(percent_decoded_len("%zz%41"), 4);
        let long = format!("data:{},x", "a".repeat(1_000));
        assert_eq!(
            data_url(&long).map(|(kind, _)| kind.len()),
            Some(MEDIA_TYPE_MAX)
        );
        for other in [
            "",
            "data",
            "data:",
            "data:no-comma",
            "http://127.0.0.1/a.png",
            "dat\u{e9}:,x",
            "\u{1f600}\u{1f600}",
        ] {
            assert_eq!(data_url(other), None, "{other:?}");
        }
    }

    #[test]
    fn an_overdub_with_no_matching_call_is_its_own_parent() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.encode(&opened());
        let started = encoder.encode(&AgentEvent::OverdubStarted {
            run: run(),
            id: "od_9".into(),
            description: "look around".into(),
            background: true,
        });
        let OutMessage::System(SystemMessage::OverdubStarted { tool_use_id, .. }) = &started[0]
        else {
            panic!("no overdub_started");
        };
        assert_eq!(*tool_use_id, None);
        let nested = encoder.encode(&AgentEvent::OverdubEvent {
            id: "od_9".into(),
            event: Box::new(AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "inside".into(),
            }),
        });
        let OutMessage::System(SystemMessage::Notice {
            parent_tool_use_id, ..
        }) = &nested[0]
        else {
            panic!("no notice");
        };
        assert_eq!(parent_tool_use_id.as_deref(), Some("od_9"));
    }

    #[test]
    fn input_errors_become_lines() {
        let mut encoder = encoder(EncoderOptions::default());
        let error = LineError::UnknownType {
            line: 4,
            found: "dance".into(),
        };
        assert!(encoder.input_error(&error).is_empty());
        let lines = encoder.encode(&opened());
        assert_eq!(types(&lines), ["system/init", "system/input_error"]);
        let lines = encoder.input_error(&error);
        let OutMessage::System(SystemMessage::InputError {
            line, error_code, ..
        }) = &lines[0]
        else {
            panic!("no input_error");
        };
        assert_eq!(*line, Some(4));
        assert_eq!(error_code, "unknown_type");
    }

    #[test]
    fn held_input_errors_count_toward_the_hold_limit() {
        let mut encoder = encoder(EncoderOptions::default());
        let error = LineError::BadUtf8 { line: 1 };
        let mut lines = Vec::new();
        for _ in 0..=HOLD_LIMIT {
            lines.extend(encoder.input_error(&error));
        }
        assert_eq!(lines.len(), HOLD_LIMIT + 2);
        assert_eq!(types(&lines[..2]), ["system/init", "system/input_error"]);
    }

    #[test]
    fn an_execution_failure_with_a_configuration_code_keeps_exit_code_two() {
        let mut encoder = encoder(EncoderOptions::default());
        encoder.fail(Failure::execution("no_credentials", "no key"), 1);
        assert_eq!(encoder.exit_code(), Some(2));
        let mut encoder = self::encoder(EncoderOptions::default());
        encoder.fail(Failure::execution("signal", "terminated"), 1);
        assert_eq!(encoder.exit_code(), Some(1));
    }
}
