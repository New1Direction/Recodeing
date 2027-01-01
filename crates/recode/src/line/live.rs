//! What arrives while a session is open: messages, answers to questions, and requests to stop.

use super::MAX_INPUT_PROMPTS;
use super::emitter::Emitter;
use super::input::{parse_command, validate_send_blocks};
use crate::live_input::LiveEvent;
use recode_agent::{ApprovalRequest, ChoiceRequest, valid_approval_answer, valid_choice_answer};
use recode_core::{
    AgentCommand, AgentEvent, Answer, Block, CancellationToken, Delivery, NoticeLevel, RunId,
};
use std::collections::VecDeque;

/// Says of `count` messages that waited what became of them.
pub(super) fn not_run(count: usize) -> String {
    match count {
        1 => "1 queued message was not run".into(),
        _ => format!("{count} queued messages were not run"),
    }
}

pub(super) enum QuestionRequest {
    Choice(ChoiceRequest),
    Approval(ApprovalRequest),
}

impl QuestionRequest {
    fn question(&self) -> &recode_core::Question {
        match self {
            Self::Choice(request) => &request.question,
            Self::Approval(request) => &request.question,
        }
    }

    fn accepts(&self, value: &str) -> bool {
        match self {
            Self::Choice(request) => valid_choice_answer(&request.question, value),
            Self::Approval(request) => valid_approval_answer(&request.question, value),
        }
    }

    fn answer(self, answer: Answer) -> bool {
        match self {
            Self::Choice(request) => request.answer(answer).is_ok(),
            Self::Approval(request) => request.answer(answer).is_ok(),
        }
    }
}

pub(super) struct PendingQuestion {
    id: String,
    request: QuestionRequest,
}

pub(super) fn close_question(
    emitter: &mut Emitter,
    pending: &mut Option<PendingQuestion>,
    answer: Answer,
) -> bool {
    let Some(question) = pending.take() else {
        return false;
    };
    let delivered = question.request.answer(answer);
    emitter.event(AgentEvent::AskClosed { id: question.id });
    delivered
}

pub(super) fn offer_question(
    emitter: &mut Emitter,
    pending: &mut Option<PendingQuestion>,
    request: QuestionRequest,
    run: &RunId,
    next_question: &mut u64,
    input_available: bool,
    cancel: &CancellationToken,
) {
    if !input_available || cancel.is_cancelled() {
        request.answer(Answer::Unavailable);
    } else if pending.is_some() {
        request.answer(Answer::Unavailable);
        cancel.cancel();
    } else if let Some(next) = next_question.checked_add(1) {
        *next_question = next;
        let id = format!("ask_{}_{}", run.as_str(), next);
        let question = request.question().clone();
        *pending = Some(PendingQuestion {
            id: id.clone(),
            request,
        });
        emitter.event(AgentEvent::Asked { id, question });
    } else {
        request.answer(Answer::Unavailable);
        cancel.cancel();
    }
}

// False means input is closed or cut; any active turn must settle before returning.
pub(super) fn handle_live(
    event: Option<LiveEvent>,
    emitter: &mut Emitter,
    signals: (&CancellationToken, &tokio::sync::watch::Sender<bool>),
    pending: &mut VecDeque<(Vec<Block>, Delivery)>,
    question: &mut Option<PendingQuestion>,
    running: bool,
    shutdown_after_turn: &mut bool,
) -> bool {
    let (cancel, pause) = signals;
    match event {
        Some(LiveEvent::Line { number, bytes }) => match parse_command(&bytes, number) {
            Ok(None) => true,
            Ok(Some(AgentCommand::Pause)) if running => {
                pause.send_replace(true);
                emitter.event(AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: "Agent paused — inspect or take over, then resume.".to_owned(),
                });
                true
            }
            Ok(Some(AgentCommand::Pause)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "cannot pause while no turn is running".into(),
                });
                true
            }
            Ok(Some(AgentCommand::Resume)) => {
                pause.send_replace(false);
                emitter.event(AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: "Agent resumed.".to_owned(),
                });
                true
            }
            Ok(Some(AgentCommand::Cut)) if running => {
                pause.send_replace(false);
                let discarded = pending.len();
                pending.clear();
                emitter.event(AgentEvent::Pending { count: 0 });
                if discarded > 0 {
                    emitter.event(AgentEvent::Notice {
                        level: NoticeLevel::Warn,
                        text: format!("{} after cut", not_run(discarded)),
                    });
                }
                cancel.cancel();
                close_question(emitter, question, Answer::Unavailable);
                false
            }
            Ok(Some(AgentCommand::Cut)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "cannot cut while no turn is running".into(),
                });
                true
            }
            Ok(Some(AgentCommand::Send { .. })) if *shutdown_after_turn => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "new messages are unavailable after shutdown was requested".into(),
                });
                true
            }
            Ok(Some(AgentCommand::Send { blocks, delivery })) => {
                let blocks = match validate_send_blocks(blocks) {
                    Ok(blocks) => blocks,
                    Err(problem) => {
                        emitter.input_error(recode_line::LineError::BadField {
                            line: number,
                            field: "message".into(),
                            problem: problem.into(),
                        });
                        return true;
                    }
                };
                let problem = if pending.len() >= MAX_INPUT_PROMPTS {
                    Some("live queue is full")
                } else {
                    None
                };
                if let Some(problem) = problem {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "message".into(),
                        problem: problem.into(),
                    });
                } else {
                    pending.push_back((blocks, delivery));
                    emitter.event(AgentEvent::Pending {
                        count: u32::try_from(pending.len()).unwrap_or(u32::MAX),
                    });
                }
                true
            }
            Ok(Some(AgentCommand::Unsend { index })) => {
                if let Ok(index) = usize::try_from(index)
                    && pending.remove(index).is_some()
                {
                    emitter.event(AgentEvent::Pending {
                        count: u32::try_from(pending.len()).unwrap_or(u32::MAX),
                    });
                } else {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "index".into(),
                        problem: "does not identify a queued message".into(),
                    });
                }
                true
            }
            Ok(Some(AgentCommand::Answer { id, answer })) => {
                let Some(choice) = question.as_ref().filter(|choice| choice.id == id) else {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "id".into(),
                        problem: "does not identify an open question".into(),
                    });
                    return true;
                };
                let valid = match &answer {
                    Answer::Chose { value } => choice.request.accepts(value),
                    Answer::Dismissed => true,
                    Answer::Unavailable => false,
                };
                if !valid {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "value".into(),
                        problem: "is not a valid answer to the open question".into(),
                    });
                } else if !close_question(emitter, question, answer) {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "id".into(),
                        problem: "no longer accepts an answer".into(),
                    });
                }
                true
            }
            Ok(Some(AgentCommand::ShutdownAfterTurn)) if !running => {
                pause.send_replace(false);
                false
            }
            Ok(Some(AgentCommand::ShutdownAfterTurn)) => {
                pause.send_replace(false);
                if !*shutdown_after_turn {
                    *shutdown_after_turn = true;
                    let discarded = pending.len();
                    pending.clear();
                    emitter.event(AgentEvent::Pending { count: 0 });
                    let text = if discarded == 0 {
                        "Shutdown requested; finishing the current turn.".to_owned()
                    } else {
                        format!(
                            "Shutdown requested; finishing the current turn. {}.",
                            not_run(discarded)
                        )
                    };
                    emitter.event(AgentEvent::Notice {
                        level: NoticeLevel::Info,
                        text,
                    });
                }
                true
            }
            Ok(Some(AgentCommand::Shutdown)) if !running => false,
            Ok(Some(AgentCommand::Shutdown)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "shutdown is supported only while idle".into(),
                });
                true
            }
            Ok(Some(AgentCommand::RereadMemory)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "cannot read the memory list again while a turn is running".into(),
                });
                true
            }
            Ok(Some(_)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "is not supported by live input".into(),
                });
                true
            }
            Err(error) => {
                emitter.input_error(error);
                true
            }
        },
        Some(LiveEvent::Limit { number }) => {
            emitter.input_error(recode_line::LineError::BadField {
                line: number,
                field: "input".into(),
                problem: "exceeds the total byte limit".into(),
            });
            pending.clear();
            emitter.event(AgentEvent::Pending { count: 0 });
            pause.send_replace(false);
            cancel.cancel();
            close_question(emitter, question, Answer::Unavailable);
            false
        }
        Some(LiveEvent::ReadError { number }) => {
            emitter.input_error(recode_line::LineError::Read {
                line: number,
                message: "could not read live input".into(),
            });
            pending.clear();
            emitter.event(AgentEvent::Pending { count: 0 });
            pause.send_replace(false);
            cancel.cancel();
            close_question(emitter, question, Answer::Unavailable);
            false
        }
        Some(LiveEvent::End) | None => {
            pause.send_replace(false);
            close_question(emitter, question, Answer::Unavailable);
            false
        }
    }
}

pub(super) fn parse_handoff_command(blocks: &[Block]) -> Option<Option<String>> {
    let [Block::Text { text }] = blocks else {
        return None;
    };
    let trimmed = text.trim();
    if trimmed == "/handoff" {
        return Some(None);
    }
    trimmed.strip_prefix("/handoff ").map(|rest| {
        let goal = rest.trim();
        (!goal.is_empty()).then(|| goal.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::super::output::{self, MAX_QUEUED_BYTES};
    use super::*;
    use recode_line::{Encoder, EncoderOptions, SessionInfo};

    #[test]
    fn live_read_failure_reports_an_error_and_requests_cancellation() {
        let cancel = CancellationToken::new();
        let (sender, mut receiver) = output::queue(MAX_QUEUED_BYTES);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        let mut pending = VecDeque::new();
        let mut question = None;
        let mut shutdown_after_turn = false;
        let (pause, _) = tokio::sync::watch::channel(false);
        assert!(!handle_live(
            Some(LiveEvent::ReadError { number: 2 }),
            &mut emitter,
            (&cancel, &pause),
            &mut pending,
            &mut question,
            true,
            &mut shutdown_after_turn,
        ));
        assert!(cancel.is_cancelled());
        let _init = receiver.try_next().unwrap();
        let line = receiver.try_next().unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["subtype"], "input_error");
        assert_eq!(value["error_code"], "read_failed");
    }
}
