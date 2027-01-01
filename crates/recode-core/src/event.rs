//! What the agent tells a front end, and what a front end tells the agent.
//!
//! One agent loop drives many surfaces (the terminal UI, one-shot mode, line out, the Control
//! Room). They all consume [`AgentEvent`] and all send [`AgentCommand`]. Nothing surface-specific
//! belongs here.

use crate::content::{Block, Message};
use crate::gain::Gain;
use crate::host::{Answer, Question};
use crate::ids::{MessageId, RunId, TakeId};
use crate::model::{StopReason, Usage};
use crate::tool::{Effect, ToolCall, ToolOutput, ToolProgress};
use serde::{Deserialize, Serialize};

/// How a user message should be delivered when the agent is busy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Punch in: deliver after the current step (the default), or at once if the agent is idle.
    #[default]
    PunchIn,
    /// Line up: wait until the whole turn ends.
    LineUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

/// The gate's ruling on one tool call, as shown to front ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum GateVerdict {
    Allowed,
    /// The input was rewritten before the tool ran.
    Modified {
        by: String,
    },
    /// The tool did not run. The model was told why and carried on.
    Blocked {
        code: String,
        message: String,
        by: String,
    },
    /// A pedal answered in place of the tool.
    Synthesized {
        by: String,
    },
    /// Waiting for the person to approve.
    Asking,
}

/// Something that happened in a take.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// Sent once when a take is opened or created.
    TakeOpened {
        take: TakeId,
        gain: Gain,
        model: String,
        cwd: String,
        title: Option<String>,
        resumed: bool,
    },
    /// A user message was accepted into the conversation.
    UserMessage {
        message: MessageId,
        text: String,
        delivery: Delivery,
    },
    /// A message is waiting (punch-in not yet delivered, or lined up).
    Pending {
        count: u32,
    },
    /// The agent started working on a turn.
    TurnStarted {
        run: RunId,
    },
    /// A request went to the model. `step` counts from 1 within the turn.
    StepStarted {
        run: RunId,
        step: u32,
    },
    TextDelta {
        run: RunId,
        delta: String,
    },
    ThinkingDelta {
        run: RunId,
        delta: String,
    },
    /// The reply starts over: the deltas of this step so far are not part of it.
    Withdrawn {
        run: RunId,
    },
    /// The model started writing a tool call. Input is still streaming.
    ToolCallDraft {
        run: RunId,
        call_id: String,
        name: String,
    },
    /// A full assistant message was stored.
    AssistantMessage {
        run: RunId,
        message: Message,
    },
    /// A tool is about to run (after the gate).
    ToolStarted {
        run: RunId,
        call: ToolCall,
        effect: Effect,
    },
    ToolProgress {
        run: RunId,
        call_id: String,
        update: ToolProgress,
    },
    ToolFinished {
        run: RunId,
        call_id: String,
        name: String,
        output: ToolOutput,
        duration_ms: u64,
    },
    /// A background helper's report reached the conversation. `output` is what `tool` would have
    /// returned had the helper not run in the background.
    HelperReport {
        run: RunId,
        id: String,
        tool: String,
        output: ToolOutput,
    },
    Gate {
        run: RunId,
        call_id: String,
        verdict: GateVerdict,
    },
    /// The agent needs an answer. Reply with [`AgentCommand::Answer`].
    Asked {
        id: String,
        question: Question,
    },
    /// The question no longer needs an answer (answered elsewhere, or the turn was cut).
    AskClosed {
        id: String,
    },
    /// Totals after a model request.
    Meter {
        run: RunId,
        /// Usage of the request that just finished.
        last: Usage,
        /// Running total for the take.
        total: Usage,
        /// Cost so far in micro-dollars. `None` when any request had no known price.
        cost_micro_usd: Option<u64>,
        /// Tokens the model read on the last request, and the window they must fit in.
        context_used: Option<u64>,
        context_window: Option<u64>,
    },
    /// The conversation was mixed down to a summary.
    Bounced {
        before_tokens: Option<u64>,
        after_tokens: Option<u64>,
    },
    OverdubStarted {
        run: RunId,
        id: String,
        description: String,
        background: bool,
    },
    /// An event from inside an overdub, for front ends that show nested work.
    OverdubEvent {
        id: String,
        event: Box<AgentEvent>,
    },
    OverdubFinished {
        id: String,
        ok: bool,
        text: String,
    },
    /// The take got a title.
    Titled {
        title: String,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    /// The turn ended. `stop` is the last model stop reason, or `Cancelled` after a cut.
    TurnFinished {
        run: RunId,
        stop: StopReason,
    },
    /// The turn could not continue.
    Failed {
        run: Option<RunId>,
        code: String,
        message: String,
        retryable: bool,
    },
    /// Nothing is running and nothing is waiting.
    Idle,
    /// The agent has shut down. No more events follow.
    Closed,
}

/// Something a front end asks the agent to do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentCommand {
    /// Send a user message. `blocks` may carry images and documents as well as text.
    Send {
        blocks: Vec<Block>,
        #[serde(default)]
        delivery: Delivery,
    },
    /// Remove a message that has not been delivered yet. `index` counts from 0, oldest first.
    Unsend { index: u32 },
    /// Cut: stop the current turn now. Running tools are cancelled; the take stays usable.
    Cut,
    /// Stop the current turn now, drop the messages that wait, and stay for the next one.
    StopTurn,
    /// Read the list of conversations in the system prompt again, between two turns.
    RereadMemory,
    /// Answer an [`AgentEvent::Asked`].
    Answer { id: String, answer: Answer },
    /// Bounce now instead of waiting for the threshold.
    Bounce,
    /// Suspend the active turn before its next model step or tool call without cancelling it.
    Pause,
    /// Continue a paused turn.
    Resume,
    /// Stop after the current step and close the take.
    Shutdown,
    /// Finish the current turn, discard queued user messages, then close the session.
    ShutdownAfterTurn,
}

impl AgentCommand {
    pub fn text(text: impl Into<String>) -> Self {
        AgentCommand::Send {
            blocks: vec![Block::text(text)],
            delivery: Delivery::PunchIn,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_carry_a_type_tag() {
        let event = AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: "careful".into(),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "notice");
        assert_eq!(value["level"], "warn");
        assert_eq!(
            serde_json::to_value(AgentEvent::Idle).unwrap()["type"],
            "idle"
        );
    }

    #[test]
    fn a_helper_report_names_its_helper_and_tool() {
        let event = AgentEvent::HelperReport {
            run: RunId::new(),
            id: "bg1".into(),
            tool: "delegate_investigation".into(),
            output: ToolOutput::ok("found it"),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "helper_report");
        assert_eq!(value["id"], "bg1");
        assert_eq!(value["tool"], "delegate_investigation");
        assert_eq!(serde_json::from_value::<AgentEvent>(value).unwrap(), event);
    }

    #[test]
    fn commands_round_trip() {
        let command = AgentCommand::text("hello");
        let json = serde_json::to_string(&command).unwrap();
        assert_eq!(
            serde_json::from_str::<AgentCommand>(&json).unwrap(),
            command
        );
        let cut: AgentCommand = serde_json::from_str(r#"{"type":"cut"}"#).unwrap();
        assert_eq!(cut, AgentCommand::Cut);
        let stop: AgentCommand = serde_json::from_str(r#"{"type":"stop_turn"}"#).unwrap();
        assert_eq!(stop, AgentCommand::StopTurn);
        let pause: AgentCommand = serde_json::from_str(r#"{"type":"pause"}"#).unwrap();
        assert_eq!(pause, AgentCommand::Pause);
        let resume: AgentCommand = serde_json::from_str(r#"{"type":"resume"}"#).unwrap();
        assert_eq!(resume, AgentCommand::Resume);
        let shutdown = AgentCommand::ShutdownAfterTurn;
        assert_eq!(
            serde_json::to_string(&shutdown).unwrap(),
            r#"{"type":"shutdown_after_turn"}"#
        );
        assert_eq!(
            serde_json::from_str::<AgentCommand>(r#"{"type":"shutdown_after_turn"}"#).unwrap(),
            shutdown
        );
    }

    #[test]
    fn delivery_defaults_to_punch_in() {
        let command: AgentCommand = serde_json::from_str(r#"{"type":"send","blocks":[]}"#).unwrap();
        assert_eq!(
            command,
            AgentCommand::Send {
                blocks: vec![],
                delivery: Delivery::PunchIn
            }
        );
    }
}
