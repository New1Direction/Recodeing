//! Reading one reply's stream to its end.
//!
//! # Limits
//!
//! - A stream that ends without its last event gives `LlmError::Incomplete`. Text and thinking
//!   already passed on stay shown; nothing takes them back.

use crate::*;

/// Read a reply's stream to its end. With `stream_deltas`, its text and thinking are passed on
/// as they arrive, redacted, and the first event of the reply reports
/// [`TurnProgress::ResponseStarted`] for `step`. `Err(LlmError::Incomplete)` when the stream
/// ends without its last event.
pub(super) async fn drain_reply(
    mut stream: recode_core::EventStream,
    stream_deltas: bool,
    step: u32,
    on_update: &mut impl FnMut(Update<'_>),
    on_observation: &mut impl FnMut(TurnObservation<'_>),
    on_progress: &mut impl FnMut(TurnProgress),
) -> Result<recode_core::Completion, LlmError> {
    let mut reported = false;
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
        match event {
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
            tokio::task::yield_now().await;
        }
    }
    result
}
