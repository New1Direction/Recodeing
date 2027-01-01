//! What a turn tells the screen, and how the screen takes it in.

use super::Ui;
use crate::render::draw;
use crate::state::AppState;
use recode_agent::{TurnObservation, Update};
use recode_core::checklist::Checklist;
use recode_core::{Message, ToolCall, ToolOutput, Usage};
use std::io;
use tokio::sync::mpsc;

pub(super) enum AgentMsg {
    TextDelta(String),
    ThinkingDelta(String),
    AssistantMessage(Message),
    ToolStarted(ToolCall),
    ToolFinished(ToolCall, ToolOutput, u64),
    ModelCompleted(Usage, Option<u64>),
    Bounced(Option<u64>, Option<u64>),
    Notice(String),
    Meter(String),
    /// A background helper's report: its id, the tool that started it, and its output.
    HelperReport(String, String, ToolOutput),
}

impl AgentMsg {
    pub(super) fn of_update(update: Update<'_>) -> Option<AgentMsg> {
        match update {
            Update::Notice(text) | Update::Warning(text) => Some(AgentMsg::Notice(text.to_owned())),
            Update::Meter(line) => Some(AgentMsg::Meter(line.to_owned())),
            Update::HelperReport { id, tool, output } => Some(AgentMsg::HelperReport(
                id.to_owned(),
                tool.to_owned(),
                output.clone(),
            )),
            _ => None,
        }
    }

    pub(super) fn of_observation(observation: TurnObservation<'_>) -> Option<AgentMsg> {
        Some(match observation {
            TurnObservation::TextDelta(delta) => AgentMsg::TextDelta(delta.to_owned()),
            TurnObservation::ThinkingDelta(delta) => AgentMsg::ThinkingDelta(delta.to_owned()),
            TurnObservation::AssistantMessage(message) => {
                AgentMsg::AssistantMessage(message.clone())
            }
            TurnObservation::ToolStarted { call, .. } => AgentMsg::ToolStarted(call.clone()),
            TurnObservation::ToolFinished {
                call,
                output,
                duration_ms,
            } => AgentMsg::ToolFinished(call.clone(), output.clone(), duration_ms),
            TurnObservation::ModelCompleted {
                usage,
                context_window,
                ..
            } => AgentMsg::ModelCompleted(usage, context_window),
            TurnObservation::Bounced {
                before_tokens,
                after_tokens,
            } => AgentMsg::Bounced(before_tokens, after_tokens),
            TurnObservation::UserMessage(_)
            // Shown when it was typed.
            | TurnObservation::SteeringMessage(_)
            // Shown from Update::HelperReport.
            | TurnObservation::HelperReport(_)
            | TurnObservation::RequestStarted { .. }
            // A notice follows, and the new text begins below it.
            | TurnObservation::Withdrawn
            | TurnObservation::ToolCallDraft { .. } => return None,
        })
    }

    fn apply(self, state: &mut AppState) {
        match self {
            AgentMsg::TextDelta(delta) => state.on_text_delta(&delta),
            AgentMsg::ThinkingDelta(delta) => state.on_thinking_delta(&delta),
            AgentMsg::AssistantMessage(message) => state.on_assistant_message(&message),
            AgentMsg::ToolStarted(call) => state.on_tool_started(&call),
            AgentMsg::ToolFinished(call, output, duration_ms) => {
                finish_tool(state, &call, &output, duration_ms);
            }
            AgentMsg::ModelCompleted(usage, window) => state.on_model_completed(usage, window),
            AgentMsg::Bounced(before, after) => state.on_bounced(before, after),
            AgentMsg::Notice(text) => state.push_notice(&text, false),
            AgentMsg::Meter(line) => state.push_meter(&line),
            AgentMsg::HelperReport(id, tool, output) => state.on_helper_report(&id, &tool, &output),
        }
    }
}

/// A checklist that the model has changed is read again from its file.
fn finish_tool(state: &mut AppState, call: &ToolCall, output: &ToolOutput, duration_ms: u64) {
    let is_checklist = call.name == "checklist_update" && !output.is_error;
    let shown = state.checklist.as_ref().filter(|_| is_checklist);
    let changed = shown.and_then(|checklist| checklist.source_path.clone());
    state.on_tool_finished(call, output, duration_ms);
    if let Some(path) = changed
        && let Ok(reloaded) = Checklist::load(&path)
    {
        state.sync_checklist(reloaded);
    }
}

impl Ui {
    /// Apply buffered transcript updates before status-bar token updates so Row 0 changes do not
    /// interleave mid-token in differential ANSI renders.
    pub(super) fn show_messages(
        &mut self,
        first: Option<AgentMsg>,
        rest: &mut mpsc::UnboundedReceiver<AgentMsg>,
    ) -> io::Result<()> {
        let all = first
            .into_iter()
            .chain(std::iter::from_fn(|| rest.try_recv().ok()));
        let (status, content): (Vec<_>, Vec<_>) =
            all.partition(|message| matches!(message, AgentMsg::ModelCompleted(..)));
        for messages in [content, status] {
            if messages.is_empty() {
                continue;
            }
            for message in messages {
                message.apply(&mut self.state);
            }
            self.guard.terminal.draw(|frame| draw(frame, &self.state))?;
        }
        Ok(())
    }
}
