//! A turn that the person stops, after which the conversation goes on.
//!
//! The conversation is made whole first, because a provider refuses one with an unanswered call: what the model had
//! said is kept, each call of its last reply gets an answer that says what is known of it and no more, and a note
//! tells the model that it was stopped.
//!
//! # Limits
//!
//! - It holds in front ends that ask for it ([`Agent::goes_on_after_a_stop`]). In the others a cancelled turn has
//!   failed, as before.
//! - Of a reply that was cut off only the text is kept, and only where it is shown as it arrives
//!   ([`Agent::set_stream_deltas`]). Thinking, and calls the model was still writing, are dropped.
//! - What the request that was cut off cost is not known.

use crate::*;
use recode_core::MessageKind;

const NOTE: &str = "The person stopped this turn here. What it was doing is not finished.";
pub(super) const NOT_RUN: &str =
    "The person stopped this turn before this call ran, so it changed nothing.";

/// What a turn has shown and the conversation does not have yet.
#[derive(Default)]
pub(super) struct Unsaid {
    text: String,
    begun: Vec<(String, Effect)>,
    results: Vec<Block>,
}

impl Unsaid {
    pub(super) fn note(&mut self, observation: &TurnObservation<'_>) {
        match observation {
            TurnObservation::RequestStarted { .. } => *self = Self::default(),
            TurnObservation::TextDelta(text) => self.text.push_str(text),
            // The reply is whole. It is in the conversation, or it was left out for a reason.
            TurnObservation::AssistantMessage(_) | TurnObservation::ModelCompleted { .. } => {
                self.text.clear();
            }
            TurnObservation::ToolStarted { call, effect } => {
                self.begun.push((call.id.clone(), *effect));
            }
            TurnObservation::ToolFinished { call, output, .. } => {
                self.results.push(Block::ToolResult {
                    call_id: call.id.clone(),
                    is_error: output.is_error,
                    parts: output.parts.clone(),
                });
            }
            _ => {}
        }
    }

    fn answer(&self, id: &str) -> Block {
        let is_of_it =
            |block: &&Block| matches!(block, Block::ToolResult { call_id, .. } if call_id == id);
        if let Some(result) = self.results.iter().find(is_of_it) {
            return result.clone();
        }
        let text = match self.begun.iter().find(|(begun, _)| begun == id) {
            None => NOT_RUN,
            Some((_, Effect::ReadOnly)) => {
                "The person stopped this turn while this call was running, so there is no result. \
                 It only reads: make the call again if you still need it."
            }
            Some(_) => {
                "The person stopped this turn while this call was running. Its outcome is unknown: \
                 all, part or none of its effect may have happened. Check the current state before \
                 you repeat it."
            }
        };
        Block::tool_result_text(id, text, true)
    }
}

impl Agent {
    /// Say which token ends the whole session. A turn that is cancelled while this one is not was stopped by the
    /// person: it ends without an error, and the next one can begin.
    pub fn goes_on_after_a_stop(&mut self, session: CancellationToken) {
        self.session_cancel = Some(session);
    }

    /// Whether the person stopped the last turn, be it after its last reply.
    pub fn was_stopped(&self) -> bool {
        self.was_stopped
    }

    /// Whether the person has stopped the turn that `cancel` ends, and nothing more.
    pub(super) fn is_stopped(&self, cancel: &CancellationToken) -> bool {
        let session = self.session_cancel.as_ref();
        cancel.is_cancelled() && session.is_some_and(|session| !session.is_cancelled())
    }

    /// The same before anything of the turn is recorded. The turn then leaves no trace.
    pub(super) fn is_stopped_before_it_begins(&mut self, cancel: &CancellationToken) -> bool {
        self.was_stopped = self.is_stopped(cancel);
        self.was_stopped
    }

    /// Whether a turn ended with `error` because the person stopped it.
    pub(super) fn is_stop(&self, error: &AgentError, cancel: &CancellationToken) -> bool {
        self.is_stopped(cancel)
            && (matches!(error, AgentError::Stop(_)) || error.code() == "cancelled")
    }

    /// Make the conversation whole after the person stopped the turn.
    pub(super) async fn close_stopped_turn(
        &mut self,
        unsaid: Unsaid,
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<(), AgentError> {
        let text = clean_text(&unsaid.text).unwrap_or_default();
        if !text.trim().is_empty() {
            let reply = Message::assistant(vec![Block::text(text)]);
            self.append_message(&reply).await?;
            on_observation(TurnObservation::AssistantMessage(&reply));
            self.messages.push(reply);
        }
        let calls = self.messages.last().map(Message::tool_calls);
        let calls = calls.unwrap_or_default();
        if !calls.is_empty() {
            let answers = calls.iter().map(|call| unsaid.answer(&call.id));
            let answers = Message::tool_results(answers.collect());
            self.append_message(&answers).await?;
            self.messages.push(answers);
        }
        let note = Message::user(NOTE).with_kind(MessageKind::Harness);
        self.append_message(&note).await?;
        self.messages.push(note);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_to_a_call_says_what_is_known_of_it_and_no_more() {
        let mut unsaid = Unsaid::default();
        for (id, effect) in [
            ("read", Effect::ReadOnly),
            ("write", Effect::NonIdempotentEffect),
            ("done", Effect::NonIdempotentEffect),
        ] {
            unsaid.begun.push((id.into(), effect));
        }
        let result = Block::tool_result_text("done", "all of it", false);
        unsaid.results.push(result.clone());
        assert_eq!(unsaid.answer("done"), result);
        for (id, says) in [
            ("read", "only reads"),
            ("write", "outcome is unknown"),
            ("later", "changed nothing"),
        ] {
            let Block::ToolResult {
                call_id,
                is_error,
                parts,
            } = unsaid.answer(id)
            else {
                panic!("an answer")
            };
            assert!(call_id == id && is_error);
            assert!(format!("{parts:?}").contains(says), "{id}: {parts:?}");
        }
    }
}
