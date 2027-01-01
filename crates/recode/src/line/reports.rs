//! What the agent reports during a turn, as lines.

use super::emitter::{Emitter, redacted_output};
use super::meter::{Meter, exact_context_used};
use crate::permissions::UnaskedRefusals;
use recode_agent::{TurnObservation, TurnProgress, Update};
use recode_core::{
    AgentEvent, Delivery, GateVerdict, NoticeLevel, RunId, ToolCall, ToolOutput, Usage,
};
use std::cell::RefCell;

/// Where the gate leaves why it refused a call, in the metadata of the output. It gets a line of its own.
const GATE_DENIAL: &str = "_recode_gate_denial_v1";

/// The reports of one turn.
pub(super) struct Reports<'a> {
    pub(super) emitter: &'a RefCell<Emitter>,
    pub(super) meter: &'a Meter<'a>,
    pub(super) unasked: Option<&'a UnaskedRefusals>,
    pub(super) run: &'a RunId,
    /// How the message that began the turn came.
    pub(super) delivery: Delivery,
}

impl Reports<'_> {
    pub(super) fn update(&self, update: Update<'_>) {
        let event = match update {
            // The meter line keeps its `[meter]` tag, so front ends can show it as one.
            Update::Notice(text) | Update::Meter(text) => AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: text.to_owned(),
            },
            Update::Warning(text) => AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: text.to_owned(),
            },
            Update::HelperReport { id, tool, output } => {
                let Some(output) = redacted_output(output) else {
                    return self.emitter.borrow_mut().give_up();
                };
                AgentEvent::HelperReport {
                    run: self.run.clone(),
                    id: id.to_owned(),
                    tool: tool.to_owned(),
                    output,
                }
            }
            _ => return,
        };
        self.emitter.borrow_mut().event(event);
    }

    pub(super) fn progress(&self, progress: TurnProgress) {
        let TurnProgress::ResponseStarted { step } = progress;
        self.emitter.borrow_mut().event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: format!("Model response for step {step} is arriving."),
        });
    }

    pub(super) fn observe(&self, observation: TurnObservation<'_>) {
        let run = self.run.clone();
        let event = match observation {
            TurnObservation::UserMessage(message) => AgentEvent::UserMessage {
                message: message.id.clone(),
                text: message.text(),
                delivery: self.delivery,
            },
            TurnObservation::SteeringMessage(message) => AgentEvent::UserMessage {
                message: message.id.clone(),
                text: message.text(),
                delivery: Delivery::PunchIn,
            },
            TurnObservation::TextDelta(delta) => AgentEvent::TextDelta {
                run,
                delta: delta.to_owned(),
            },
            TurnObservation::ThinkingDelta(delta) => AgentEvent::ThinkingDelta {
                run,
                delta: delta.to_owned(),
            },
            TurnObservation::Withdrawn => AgentEvent::Withdrawn { run },
            TurnObservation::ToolCallDraft { call_id, name } => AgentEvent::ToolCallDraft {
                run,
                call_id: call_id.to_owned(),
                name: name.to_owned(),
            },
            TurnObservation::RequestStarted { step } => AgentEvent::StepStarted { run, step },
            TurnObservation::ModelCompleted {
                usage,
                context_window,
                ..
            } => return self.used(usage, context_window),
            TurnObservation::AssistantMessage(message) => AgentEvent::AssistantMessage {
                run,
                message: message.clone(),
            },
            TurnObservation::ToolStarted { call, effect } => AgentEvent::ToolStarted {
                run,
                call: call.clone(),
                effect,
            },
            TurnObservation::ToolFinished {
                call,
                output,
                duration_ms,
            } => return self.tool_finished(call, output, duration_ms),
            TurnObservation::Bounced {
                before_tokens,
                after_tokens,
            } => AgentEvent::Bounced {
                before_tokens,
                after_tokens,
            },
            // Written from `Update::HelperReport`, which carries the helper's output.
            TurnObservation::HelperReport(_) => return,
        };
        self.emitter.borrow_mut().event(event);
    }

    fn used(&self, usage: Usage, context_window: Option<u64>) {
        let Ok(total) = self.meter.total() else {
            return self.emitter.borrow_mut().give_up();
        };
        self.meter.said(total);
        self.emitter.borrow_mut().event(AgentEvent::Meter {
            run: self.run.clone(),
            last: usage,
            total: total.tokens,
            cost_micro_usd: total.cost_micro_usd,
            context_used: exact_context_used(&usage),
            context_window,
        });
    }

    fn tool_finished(&self, call: &ToolCall, output: &ToolOutput, duration_ms: u64) {
        let mut emitter = self.emitter.borrow_mut();
        let Some(mut output) = redacted_output(output) else {
            return emitter.give_up();
        };
        if output.data.get(GATE_DENIAL).is_some() {
            let Some(verdict) = take_denial(&mut output) else {
                return emitter.give_up();
            };
            if let (Some(unasked), GateVerdict::Blocked { code, .. }) = (self.unasked, &verdict) {
                unasked.observe_code(code);
            }
            emitter.event(AgentEvent::Gate {
                run: self.run.clone(),
                call_id: call.id.clone(),
                verdict,
            });
        }
        emitter.event(AgentEvent::ToolFinished {
            run: self.run.clone(),
            call_id: call.id.clone(),
            name: call.name.clone(),
            output,
            duration_ms,
        });
    }
}

/// Takes the gate's refusal out of the metadata of `output`. `None` if it is not whole.
fn take_denial(output: &mut ToolOutput) -> Option<GateVerdict> {
    let data = output.data.as_object_mut()?;
    let denial = data.remove(GATE_DENIAL)?;
    let is_empty = data.is_empty();
    if is_empty {
        output.data = serde_json::Value::Null;
    }
    let part = |name| denial.get(name)?.as_str().map(str::to_owned);
    Some(GateVerdict::Blocked {
        code: part("code")?,
        message: part("message")?,
        by: part("by")?,
    })
}
