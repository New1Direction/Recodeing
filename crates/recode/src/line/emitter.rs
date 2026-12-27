//! Writing the lines of a run in order, each redacted and none longer than the protocol allows.

use super::MAX_LINE_BYTES;
use super::output::LineSender;
use recode_core::{AgentEvent, CancellationToken, ToolOutput};
use recode_line::{Encoder, Failure, OutMessage, SystemMessage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutputFailure {
    LineTooLarge { bytes: usize },
    SerializeFailed,
    QueueFull,
}

pub(super) struct Emitter {
    pub(super) encoder: Encoder,
    pub(super) sender: LineSender,
    pub(super) cancel: CancellationToken,
    pub(super) failed: bool,
    pub(super) output_failure: Option<OutputFailure>,
}

impl Emitter {
    fn record_output_failure(&mut self, failure: OutputFailure) {
        self.failed = true;
        self.output_failure.get_or_insert(failure);
        self.cancel.cancel();
    }

    /// Stops the run: what it did cannot be told safely.
    pub(super) fn give_up(&mut self) {
        self.failed = true;
        self.cancel.cancel();
    }

    pub(super) fn send(&mut self, messages: Vec<OutMessage>) {
        if self.failed {
            return;
        }
        for message in messages {
            let line = match recode_line::to_line(&message) {
                Ok(line) => crate::json_terminal_safe(&line),
                _ => {
                    self.record_output_failure(OutputFailure::SerializeFailed);
                    return;
                }
            };
            if line.len() > MAX_LINE_BYTES {
                self.record_output_failure(OutputFailure::LineTooLarge { bytes: line.len() });
                return;
            }
            if self.sender.push(format!("{line}\n")).is_err() {
                self.record_output_failure(OutputFailure::QueueFull);
                return;
            }
        }
    }

    pub(super) fn output_failure_lines(&mut self, elapsed: u64) -> Vec<String> {
        let failure = match self.output_failure {
            Some(OutputFailure::LineTooLarge { bytes }) => Failure::execution(
                "output_too_large",
                format!(
                    "JSON output line exceeded {MAX_LINE_BYTES} bytes ({bytes} bytes); the turn was stopped"
                ),
            ),
            Some(OutputFailure::SerializeFailed) => Failure::execution(
                "output_serialize_failed",
                "could not serialize JSON output line; the turn was stopped",
            ),
            Some(OutputFailure::QueueFull) | None => return Vec::new(),
        };

        let mut encoded = Vec::new();
        for message in self.encoder.fail(failure, elapsed) {
            let line = match message {
                init @ OutMessage::System(SystemMessage::Init(_)) => recode_line::to_line(&init),
                OutMessage::Result(mut res) => {
                    let serialized = recode_line::to_line(&OutMessage::Result(res.clone()));
                    match serialized {
                        Ok(s) if s.len() <= MAX_LINE_BYTES => Ok(s),
                        Ok(_) => {
                            res.result = None;
                            recode_line::to_line(&OutMessage::Result(res))
                        }
                        Err(e) => Err(e),
                    }
                }
                _ => continue,
            };
            if let Ok(raw) = line {
                let safe = crate::json_terminal_safe(&raw);
                if safe.len() <= MAX_LINE_BYTES {
                    encoded.push(format!("{safe}\n"));
                }
            }
        }
        encoded
    }

    #[cfg(test)]
    pub(super) fn finish_with_output_failure(&mut self, elapsed: u64) {
        for line in self.output_failure_lines(elapsed) {
            let _ = self.sender.push(line);
        }
    }

    pub(super) fn event(&mut self, event: AgentEvent) {
        let lines = self.encoder.encode(&event);
        self.send(lines);
    }

    pub(super) fn input_error(&mut self, error: recode_line::LineError) {
        let lines = self.encoder.input_error(&error);
        self.send(lines);
    }
}

/// A tool's output with everything in it redacted, metadata included, since that can hold outside
/// content too. `None` if it could not be redacted safely.
pub(super) fn redacted_output(output: &ToolOutput) -> Option<ToolOutput> {
    serde_json::to_value(output)
        .map(|value| recode_tape::redact::redact(&value).0)
        .and_then(serde_json::from_value::<ToolOutput>)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::super::output::{self, MAX_QUEUED_BYTES};
    use super::*;
    use recode_core::{Block, NoticeLevel, RunId};
    use recode_line::{EncoderOptions, SessionInfo};

    #[test]
    fn a_full_output_queue_stops_the_turn() {
        let cancel = CancellationToken::new();
        let (sender, _receiver) = output::queue(1024);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "x".repeat(1024),
        });
        assert!(emitter.failed);
        assert_eq!(emitter.output_failure, Some(OutputFailure::QueueFull));
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn an_oversized_line_stops_the_turn() {
        let cancel = CancellationToken::new();
        let (sender, _receiver) = output::queue(MAX_QUEUED_BYTES);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "x".repeat(MAX_LINE_BYTES),
        });
        assert!(emitter.failed);
        assert!(matches!(
            emitter.output_failure,
            Some(OutputFailure::LineTooLarge { .. })
        ));
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn an_oversized_line_still_emits_a_final_result_line() {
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
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "x".repeat(MAX_LINE_BYTES),
        });
        assert!(matches!(
            emitter.output_failure,
            Some(OutputFailure::LineTooLarge { .. })
        ));
        assert!(cancel.is_cancelled());
        emitter.finish_with_output_failure(12);

        let mut drained = Vec::new();
        while let Some(raw) = receiver.try_next() {
            drained.push(raw);
        }
        let last = drained.last().expect("expected final result line");
        assert!(last.trim_end_matches('\n').len() <= MAX_LINE_BYTES);
        let value: serde_json::Value = serde_json::from_str(last).expect("valid result JSON");
        assert_eq!(value["type"], "result");
        assert_eq!(value["subtype"], "error_during_execution");
        assert_eq!(value["is_error"], true);
        assert_eq!(value["error_code"], "output_too_large");
        assert_eq!(emitter.encoder.exit_code(), Some(recode_line::EXIT_ERROR));
    }

    #[test]
    fn an_oversized_result_text_is_dropped_on_output_failure() {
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
        let run = RunId::new();
        emitter.event(AgentEvent::TurnStarted { run: run.clone() });
        emitter.event(AgentEvent::AssistantMessage {
            run,
            message: recode_core::Message::assistant(vec![Block::text(
                "y".repeat(MAX_LINE_BYTES - 128),
            )]),
        });
        assert!(matches!(
            emitter.output_failure,
            Some(OutputFailure::LineTooLarge { .. })
        ));
        emitter.finish_with_output_failure(25);
        let mut drained = Vec::new();
        while let Some(raw) = receiver.try_next() {
            drained.push(raw);
        }
        let last = drained.last().expect("expected final result line");
        assert!(last.trim_end_matches('\n').len() <= MAX_LINE_BYTES);
        let value: serde_json::Value = serde_json::from_str(last).expect("valid result JSON");
        assert_eq!(value["type"], "result");
        assert_eq!(value["error_code"], "output_too_large");
        assert!(value["result"].is_null());
    }
}
