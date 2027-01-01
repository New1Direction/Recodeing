//! A turn that ends early, because the person stops it or because it fails, after which the conversation goes on.
//!
//! The conversation is made whole first, because a provider refuses one with an unanswered call: what the model had
//! said is kept, and each call of its last reply gets an answer that says what is known of it and no more. A note tells
//! the model when the person stopped it. A failure leaves none: the person is told what went wrong, and the answers
//! hold what the model has to know.
//!
//! Nothing is sent or run again here (AGENTS.md, rules 5 and 7). The next request goes out when the person writes.
//!
//! # Limits
//!
//! - A stop is no error only in front ends that ask for it ([`Agent::goes_on_after_a_stop`]). In the others a turn that
//!   was cancelled has failed.
//! - Of a reply that was cut off only the text is kept, and only where it is shown as it arrives
//!   ([`Agent::set_stream_deltas`]). Thinking, and calls the model was still writing, are dropped.
//! - What the request that was cut off cost is not known.
//! - When the rest of the turn cannot be saved, as on a full disk, the conversation goes on once it is opened again
//!   (`reopen.rs`). So it does when the whole session ended during the turn.
//! - The turn of a helper or of a swarm role is not made whole. Nobody writes to it again.

use crate::*;
use recode_core::MessageKind;

const NOTE: &str = "The person stopped this turn here. What it was doing is not finished.";
pub(crate) const NOT_RUN: &str =
    "The person stopped this turn before this call ran, so it changed nothing.";
/// Why nothing goes out after a turn whose end is not saved whole.
pub(crate) const NOT_WHOLE: &str =
    "the end of the last turn could not be saved; open this conversation again to go on";

/// What ended a turn early.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EndedBy {
    ThePerson,
    AFailure,
}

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
            // The reply starts over, or it is whole: then it is in the conversation, or it was left out for a reason.
            TurnObservation::Withdrawn
            | TurnObservation::AssistantMessage(_)
            | TurnObservation::ModelCompleted { .. } => self.text.clear(),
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

    fn answer(&self, id: &str, by: EndedBy) -> Block {
        let is_of_it =
            |block: &&Block| matches!(block, Block::ToolResult { call_id, .. } if call_id == id);
        if let Some(result) = self.results.iter().find(is_of_it) {
            return result.clone();
        }
        let begun = self.begun.iter().find(|(begun, _)| begun == id);
        let begun = begun.map(|(_, effect)| *effect);
        if by == EndedBy::AFailure {
            return Block::tool_result_text(id, crate::reopen::broke_off(begun), true);
        }
        let text = match begun {
            None => NOT_RUN,
            Some(Effect::ReadOnly) => {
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
        self.is_stopped(cancel) && error.is_only_a_stop()
    }

    /// Whether the person can write on after a turn that failed. When the whole session ends there may be no time to
    /// make the conversation whole.
    pub(super) fn goes_on_after_a_failure(&self) -> bool {
        let session = self.session_cancel.as_ref();
        matches!(self.profile, AgentProfile::Normal)
            && !session.is_some_and(CancellationToken::is_cancelled)
    }

    /// Make the conversation whole after a turn that ended early. It adds nothing to one that is.
    pub(super) async fn close_turn(
        &mut self,
        unsaid: Unsaid,
        by: EndedBy,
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
            let answers = calls.iter().map(|call| unsaid.answer(&call.id, by));
            let answers = Message::tool_results(answers.collect());
            self.append_message(&answers).await?;
            self.messages.push(answers);
        }
        if by == EndedBy::ThePerson {
            let note = Message::user(NOTE).with_kind(MessageKind::Harness);
            self.append_message(&note).await?;
            self.messages.push(note);
        }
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
        for by in [EndedBy::ThePerson, EndedBy::AFailure] {
            assert_eq!(unsaid.answer("done", by), result);
            for (id, says) in [
                ("read", "only reads"),
                ("write", "outcome is unknown"),
                ("later", "changed nothing"),
            ] {
                let Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } = unsaid.answer(id, by)
                else {
                    panic!("an answer")
                };
                assert!(call_id == id && is_error);
                let text = format!("{parts:?}");
                assert!(text.contains(says), "{id}: {text}");
                let is_by_person = text.contains("The person stopped");
                assert_eq!(is_by_person, by == EndedBy::ThePerson, "{id}: {text}");
            }
        }
    }
}
