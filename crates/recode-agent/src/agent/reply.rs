//! One reply: reading its stream to the end, what it cost, and what the journal keeps of it.
//!
//! # Limits
//!
//! - A stream that ends without its last event gives `LlmError::Incomplete`. Text and thinking
//!   already passed on stay shown; nothing takes them back.

use super::persistent;
use crate::budget::OpenClaim;
use crate::*;
use recode_store::ModelCallId;

impl Agent {
    /// Notes in the journal that a request leaves now. `None` when the turn is not saved.
    pub(super) async fn note_sent(
        &self,
        run: Option<&RunId>,
        request_hash: String,
    ) -> Result<Option<ModelCallId>, AgentError> {
        let (Some(session), Some(run)) = (&self.session, run) else {
            return Ok(None);
        };
        let start = ModelCallStart {
            channel: Channel::Main,
            model: session.model.clone(),
            request_hash,
        };
        let run = run.clone();
        let call = blocking(session.store.clone(), move |db| {
            Ok(db.model_call_sent(&run, &start)?)
        })
        .await?;
        Ok(Some(call))
    }

    /// What the request to `model` cost, from its list price. Unknown (never zero) when the model has no
    /// price, the usage is incomplete, or another model answered. A failure costs zero only when the
    /// provider provably did no work.
    pub(super) fn reply_cost(
        &self,
        model: &str,
        tempo: recode_core::Tempo,
        reply: &Result<recode_core::Completion, LlmError>,
    ) -> Option<u64> {
        match reply {
            Ok(completion) if completion.served_by.is_none() => {
                let caps = self.provider.caps(model);
                recode_llm::caps::request_cost_micro_usd(
                    caps.price_lookup_model(model),
                    caps.price,
                    &completion.usage,
                    tempo,
                )
            }
            Ok(_) => None,
            Err(error) => error.failure_cost_micro_usd(),
        }
    }

    /// Notes in the journal that the request failed, and ends its claim.
    pub(super) async fn note_failed(
        &self,
        call_id: Option<ModelCallId>,
        error: &LlmError,
        claim: Option<OpenClaim>,
        cost: Option<u64>,
    ) -> Result<(), AgentError> {
        if let (Some(session), Some(call_id)) = (&self.session, call_id) {
            let mut failure = ModelCallFailure::from_error(error);
            failure.message = "model request failed".into();
            // The claim ends in the same blocking write, so a turn cancelled while it
            // waits still ends the claim by what the journal holds.
            blocking(session.store.clone(), move |db| {
                let journaled = db.model_call_failed(call_id, &failure);
                let ended = budget::end_journaled_claim(claim, journaled.is_ok());
                journaled?;
                ended?;
                Ok(())
            })
            .await?;
        } else {
            budget::end_claim(claim, self.session.is_some(), cost).await?;
        }
        Ok(())
    }

    /// Notes in the journal that the request was answered, and ends its claim. The message itself is kept
    /// only with `keep`; `is_clean` says that nothing in the reply looks like a credential.
    pub(super) async fn note_completed(
        &self,
        call_id: Option<ModelCallId>,
        completion: &recode_core::Completion,
        (claim, cost): (Option<OpenClaim>, Option<u64>),
        is_clean: bool,
        keep: bool,
    ) -> Result<(), AgentError> {
        if let (Some(session), Some(call_id)) = (&self.session, call_id) {
            let mut done = ModelCallDone::from_completion(completion, cost);
            if completion.served_by.is_some() {
                // Provider-supplied model identifiers and stop details are untrusted. Record
                // that a substitution occurred without persisting the raw name or reply.
                done.served_by = Some("different model".into());
                done.stop = StopReason::Other {
                    name: super::refusal::DIFFERENT_MODEL.into(),
                };
            } else if !is_clean {
                // A provider can put untrusted text in stop details independently of the
                // assistant message. Do not write those details when the reply is withheld.
                done.stop = StopReason::Other {
                    name: "details_withheld".into(),
                };
            }
            let message = keep.then(|| completion.message.clone());
            blocking(session.store.clone(), move |db| {
                let journaled = db.model_call_completed(call_id, &done, message.as_ref());
                let ended = budget::end_journaled_claim(claim, journaled.is_ok());
                journaled?;
                ended?;
                Ok(())
            })
            .await?;
        } else {
            budget::end_claim(claim, self.session.is_some(), cost).await?;
        }
        Ok(())
    }
}

/// Said when a reply starts over, below what was shown of it.
pub const STARTS_OVER: &str = "The answer broke off and starts over.";

/// Read a reply's stream to its end. With `stream_deltas`, its text and thinking are passed on
/// as they arrive, redacted, and taken back when the reply starts over. The first event of the
/// reply reports [`TurnProgress::ResponseStarted`] for `step`. `Err(LlmError::Incomplete)` when
/// the stream ends without its last event.
///
/// `wait` is the wait that this request is part of, if the turn waits for the provider. The person
/// was told of it. So nothing more is said until the model answers, and then it is over. A wait that
/// began here and had no answer goes on with the next request.
pub(super) async fn drain_reply(
    mut stream: recode_core::EventStream,
    stream_deltas: bool,
    step: u32,
    wait: &mut Option<persistent::Wait>,
    on_update: &mut impl FnMut(Update<'_>),
    on_observation: &mut impl FnMut(TurnObservation<'_>),
    on_progress: &mut impl FnMut(TurnProgress),
) -> Result<recode_core::Completion, LlmError> {
    let mut reported = false;
    let mut is_shown = false;
    let mut waits_since = None;
    let mut text_redactor = stream_filter::StreamRedactor::new();
    let mut thinking_redactor = stream_filter::StreamRedactor::new();
    let mut result: Result<recode_core::Completion, LlmError> = Err(LlmError::Incomplete);
    while let Some(item) = stream.next().await {
        let event = match item {
            Ok(event) => event,
            Err(error) => {
                if stream_deltas {
                    let tail_think = thinking_redactor.finish();
                    if !tail_think.is_empty() {
                        on_observation(TurnObservation::ThinkingDelta(&tail_think));
                    }
                    let tail_text = text_redactor.finish();
                    if !tail_text.is_empty() {
                        on_observation(TurnObservation::TextDelta(&tail_text));
                        on_update(Update::TextDelta(&tail_text));
                    }
                }
                result = Err(error);
                break;
            }
        };
        let mut emitted_delta = false;
        let is_answer = match &event {
            StreamEvent::Text { delta, .. } | StreamEvent::Thinking { delta, .. } => {
                !delta.is_empty()
            }
            StreamEvent::ToolCallStart { .. } => true,
            _ => false,
        };
        if is_answer && let Some(since) = wait.take().map(|(since, _)| since).or(waits_since.take())
        {
            on_update(Update::Notice(&persistent::answers_again(since)));
        }
        match event {
            StreamEvent::Waiting { .. } if wait.is_some() => {}
            StreamEvent::Waiting { message } => {
                waits_since.get_or_insert_with(std::time::SystemTime::now);
                on_update(Update::Warning(&persistent::clean(&message)));
            }
            StreamEvent::Start { .. } => {
                // What is still held back belongs to the earlier try as well.
                text_redactor = stream_filter::StreamRedactor::new();
                thinking_redactor = stream_filter::StreamRedactor::new();
                if std::mem::take(&mut is_shown) {
                    on_observation(TurnObservation::Withdrawn);
                    on_update(Update::Withdrawn);
                    on_update(Update::Notice(STARTS_OVER));
                }
            }
            StreamEvent::Text { delta, .. } if !delta.is_empty() => {
                if !reported {
                    reported = true;
                    on_progress(TurnProgress::ResponseStarted { step });
                }
                if stream_deltas {
                    let tail_think = thinking_redactor.finish();
                    if !tail_think.is_empty() {
                        on_observation(TurnObservation::ThinkingDelta(&tail_think));
                        emitted_delta = true;
                    }
                    let safe = text_redactor.push(&delta);
                    if !safe.is_empty() {
                        on_observation(TurnObservation::TextDelta(&safe));
                        on_update(Update::TextDelta(&safe));
                        emitted_delta = true;
                    }
                }
            }
            StreamEvent::Thinking { delta, .. } if !delta.is_empty() => {
                if !reported {
                    reported = true;
                    on_progress(TurnProgress::ResponseStarted { step });
                }
                if stream_deltas {
                    let tail_text = text_redactor.finish();
                    if !tail_text.is_empty() {
                        on_observation(TurnObservation::TextDelta(&tail_text));
                        on_update(Update::TextDelta(&tail_text));
                        emitted_delta = true;
                    }
                    let safe = thinking_redactor.push(&delta);
                    if !safe.is_empty() {
                        on_observation(TurnObservation::ThinkingDelta(&safe));
                        emitted_delta = true;
                    }
                }
            }
            StreamEvent::ToolCallStart { id, name, .. } => {
                if !reported {
                    reported = true;
                    on_progress(TurnProgress::ResponseStarted { step });
                }
                if stream_deltas {
                    let tail_think = thinking_redactor.finish();
                    if !tail_think.is_empty() {
                        on_observation(TurnObservation::ThinkingDelta(&tail_think));
                    }
                    let tail_text = text_redactor.finish();
                    if !tail_text.is_empty() {
                        on_observation(TurnObservation::TextDelta(&tail_text));
                        on_update(Update::TextDelta(&tail_text));
                    }
                    on_observation(TurnObservation::ToolCallDraft {
                        call_id: &id,
                        name: &name,
                    });
                    emitted_delta = true;
                }
            }
            StreamEvent::ToolCallInput { delta, .. } if !delta.is_empty() && !reported => {
                reported = true;
                on_progress(TurnProgress::ResponseStarted { step });
            }
            StreamEvent::BlockEnd { .. } if stream_deltas => {
                let tail_think = thinking_redactor.finish();
                if !tail_think.is_empty() {
                    on_observation(TurnObservation::ThinkingDelta(&tail_think));
                    emitted_delta = true;
                }
                let tail_text = text_redactor.finish();
                if !tail_text.is_empty() {
                    on_observation(TurnObservation::TextDelta(&tail_text));
                    on_update(Update::TextDelta(&tail_text));
                    emitted_delta = true;
                }
            }
            StreamEvent::Done { completion } => {
                if stream_deltas {
                    let tail_think = thinking_redactor.finish();
                    if !tail_think.is_empty() {
                        on_observation(TurnObservation::ThinkingDelta(&tail_think));
                    }
                    let tail_text = text_redactor.finish();
                    if !tail_text.is_empty() {
                        on_observation(TurnObservation::TextDelta(&tail_text));
                        on_update(Update::TextDelta(&tail_text));
                    }
                }
                result = Ok(*completion);
                break;
            }
            _ => {}
        }
        if emitted_delta {
            is_shown = true;
            tokio::task::yield_now().await;
        }
    }
    if result.is_err() && wait.is_none() {
        *wait = waits_since.map(|since| (since, 0));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::{Completion, Message};
    use std::time::{Duration, SystemTime};

    /// What the person sees of a reply that consists of `events`.
    async fn shown(events: Vec<Result<StreamEvent, LlmError>>) -> Vec<String> {
        shown_in(&mut None, events).await
    }

    /// The same inside a wait of the turn.
    async fn shown_in(
        wait: &mut Option<persistent::Wait>,
        events: Vec<Result<StreamEvent, LlmError>>,
    ) -> Vec<String> {
        let shown = std::cell::RefCell::new(Vec::new());
        let mut update = |update: Update<'_>| {
            let words = match update {
                Update::TextDelta(text) => text.to_owned(),
                Update::Warning(text) => format!("warning: {text}"),
                Update::Notice(text) => format!("notice: {text}"),
                Update::Withdrawn => "withdrawn".to_owned(),
                _ => return,
            };
            shown.borrow_mut().push(words);
        };
        let stream = Box::pin(futures_util::stream::iter(events));
        let _ = drain_reply(stream, true, 1, wait, &mut update, &mut |_| {}, &mut |_| {}).await;
        shown.into_inner()
    }

    fn says(text: &str) -> [Result<StreamEvent, LlmError>; 2] {
        let (index, delta) = (0, text.to_owned());
        [
            Ok(StreamEvent::Text { index, delta }),
            Ok(StreamEvent::BlockEnd { index }),
        ]
    }

    fn waits(message: &str) -> Result<StreamEvent, LlmError> {
        let message = message.into();
        Ok(StreamEvent::Waiting { message })
    }

    /// A program between Recodeing and the provider asks again by itself. The person is told that and for how long.
    #[tokio::test]
    async fn a_wait_inside_a_reply_is_told_and_so_is_its_end() {
        let completion = Box::new(Completion {
            message: Message::assistant(Vec::new()),
            stop: StopReason::EndTurn,
            usage: Default::default(),
            served_by: None,
        });
        let mut events = vec![waits("No connection."), waits("It answers no more.\nx")];
        events.extend(says("One."));
        events.extend(says("Two."));
        events.push(Ok(StreamEvent::Done { completion }));
        assert_eq!(
            shown(events).await,
            [
                "warning: No connection.",
                "warning: It answers no more.",
                "notice: The model answers again after 1 second.",
                "One.",
                "Two."
            ]
        );
    }

    /// The person was told when the wait began. Each request in it would say the same again, for hours.
    #[tokio::test]
    async fn a_wait_from_before_the_request_is_told_no_more_and_its_end_once() {
        let since = SystemTime::now() - Duration::from_secs(3 * 60 * 60);
        let mut waiting = Some((since, 5));
        let no_answer = vec![waits("No connection."), Err(LlmError::Incomplete)];
        assert!(shown_in(&mut waiting, no_answer).await.is_empty());
        assert_eq!(waiting, Some((since, 5)), "it waits on");

        let mut events = vec![waits("It answers no more."), waits("No connection.")];
        events.extend(says("One."));
        // After the answer it is another wait.
        events.push(waits("It broke off."));
        events.extend(says("Two."));
        assert_eq!(
            shown_in(&mut waiting, events).await,
            [
                "notice: The model answers again after 3 hours.",
                "One.",
                "warning: It broke off.",
                "notice: The model answers again after 1 second.",
                "Two."
            ]
        );
        assert_eq!(waiting, None, "the wait is over");
    }

    /// The program in between gives up, and the agent asks again. For the person that is one wait.
    #[tokio::test]
    async fn a_wait_without_an_answer_goes_on_with_the_next_request() {
        let mut wait = None;
        let events = vec![waits("No connection."), Err(LlmError::Incomplete)];
        let shown = shown_in(&mut wait, events).await;
        assert_eq!(shown, ["warning: No connection."]);
        assert!(wait.is_some_and(|(_, tries)| tries == 0), "{wait:?}");

        let mut wait = None;
        let mut events = vec![waits("No connection.")];
        events.extend(says("One."));
        events.push(Err(LlmError::Incomplete));
        shown_in(&mut wait, events).await;
        assert_eq!(wait, None, "it answered, and then broke off");
    }

    /// A call that came before the line broke off is run at once. The model says nothing until it has the result.
    #[tokio::test]
    async fn a_call_from_before_the_wait_is_no_answer() {
        let call = StreamEvent::ToolCallStart {
            index: 0,
            id: "c1".into(),
            name: "read_file".into(),
        };
        let completion = Box::new(Completion {
            message: Message::assistant(Vec::new()),
            stop: StopReason::ToolUse,
            usage: Default::default(),
            served_by: None,
        });
        let events = vec![
            Ok(call),
            waits("It broke off."),
            Ok(StreamEvent::Done { completion }),
        ];
        let mut wait = None;
        let shown = shown_in(&mut wait, events).await;
        assert_eq!(shown, ["warning: It broke off."]);
        assert_eq!(wait, None, "the reply is whole");
    }

    /// Its words come from outside.
    #[tokio::test]
    async fn a_wait_that_names_a_key_does_not_show_it_and_has_no_end_without_an_answer() {
        let key = format!("sk-proj-{}", "a1B2".repeat(12));
        let events = vec![
            waits(&format!("No answer to {key}")),
            Err(LlmError::Incomplete),
        ];
        let shown = shown(events).await;
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(!shown[0].contains(&key), "{shown:?}");
    }
}
