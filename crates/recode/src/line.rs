//! Bounded one-shot output for saved or unsaved conversations.

use super::InterruptState;
use anyhow::{Context, Result, bail};
use recode_agent::budget::RunBudget;
use recode_agent::{Agent, TurnObservation, Update};
use recode_core::{
    AgentCommand, AgentEvent, Answer, Block, CancellationToken, Coded, Delivery, GateVerdict,
    NoticeLevel, RunId, StopReason, ToolOutput, Usage,
};
use recode_line::{Encoder, EncoderOptions, OutMessage, SessionInfo};
use std::cell::RefCell;
use std::io::Read;
use std::path::Path;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

// Bound both queued lines and individual lines. Rejection cancels rather than dropping output.
const QUEUED_LINES: usize = 32;
const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_INPUT_BYTES: u64 = 256 * 1024;

/// Read exactly one complete text prompt before opening a conversation or a model connection.
pub(super) fn read_one_prompt() -> Result<(String, Delivery)> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("could not read JSON input")?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        bail!("JSON input exceeds 256 KiB");
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    if bytes.contains(&b'\n') || bytes.contains(&b'\r') {
        bail!("JSON input must contain exactly one line");
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| anyhow::anyhow!("JSON input is not UTF-8"))?;
    let command = recode_line::decode_line(text, 1, &recode_line::DecoderOptions::default())
        .map_err(|_| anyhow::anyhow!("invalid JSON input message"))?;
    match command {
        Some(AgentCommand::Send {
            mut blocks,
            delivery,
        }) if blocks.len() == 1 => match blocks.pop() {
            Some(Block::Text { text }) => Ok((text, delivery)),
            _ => bail!("JSON input must contain one text block"),
        },
        _ => bail!("JSON input must contain one text-only user message"),
    }
}

struct Emitter {
    encoder: Encoder,
    sender: mpsc::Sender<String>,
    cancel: CancellationToken,
    failed: bool,
}

pub(super) struct SavedTake {
    pub record: recode_store::Take,
    pub resumed: bool,
}

pub(super) struct Options<'a> {
    pub cwd: &'a Path,
    pub saved: Option<SavedTake>,
    pub model: Option<&'a str>,
    pub budget: &'a RunBudget,
    pub delivery: Delivery,
}

impl Emitter {
    fn send(&mut self, messages: Vec<OutMessage>) {
        if self.failed {
            return;
        }
        for message in messages {
            let line = match recode_line::to_line(&message) {
                Ok(line) => super::json_terminal_safe(&line),
                _ => {
                    self.failed = true;
                    self.cancel.cancel();
                    return;
                }
            };
            if line.len() > MAX_LINE_BYTES {
                self.failed = true;
                self.cancel.cancel();
                return;
            }
            if self.sender.try_send(format!("{line}\n")).is_err() {
                self.failed = true;
                self.cancel.cancel();
                return;
            }
        }
    }

    fn event(&mut self, event: AgentEvent) {
        let lines = self.encoder.encode(&event);
        self.send(lines);
    }
}

/// Emit one complete-message stream. Provider token deltas and input streaming are not available.
pub(super) async fn run(
    agent: &mut Agent,
    prompt: &str,
    interrupts: &InterruptState,
    options: Options<'_>,
) -> Result<()> {
    let Options {
        cwd,
        saved,
        model,
        budget,
        delivery,
    } = options;
    // A resumed take can contain older untracked helper usage, so its lifetime total is unknown.
    let complete_take_usage = saved.as_ref().is_none_or(|take| !take.resumed);
    let cancel = CancellationToken::new();
    *interrupts
        .active
        .lock()
        .map_err(|_| anyhow::anyhow!("interrupt controller unavailable"))? = Some(cancel.clone());
    let (sender, mut receiver) = mpsc::channel::<String>(QUEUED_LINES);
    let writer_cancel = cancel.clone();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = receiver.recv().await {
            if let Err(error) = stdout.write_all(line.as_bytes()).await {
                writer_cancel.cancel();
                return Err(error);
            }
            if let Err(error) = stdout.flush().await {
                writer_cancel.cancel();
                return Err(error);
            }
        }
        Ok(())
    });
    let safe_cwd = recode_tape::redact::redact_string(&cwd.to_string_lossy()).0;
    let encoder = Encoder::new(
        EncoderOptions::default(),
        SessionInfo {
            cwd: Some(safe_cwd.clone()),
            tools: agent.offered_tool_names(),
            ..SessionInfo::default()
        },
    );
    let emitter = RefCell::new(Emitter {
        encoder,
        sender,
        cancel: cancel.clone(),
        failed: false,
    });
    let run = RunId::new();
    let started = Instant::now();
    {
        let mut emitter = emitter.borrow_mut();
        let lines = if let Some(saved) = saved {
            emitter.encoder.encode(&AgentEvent::TakeOpened {
                take: saved.record.id,
                gain: saved.record.gain,
                model: recode_tape::redact::redact_string(&saved.record.model.to_string()).0,
                cwd: safe_cwd,
                title: saved
                    .record
                    .title
                    .map(|title| recode_tape::redact::redact_string(&title).0),
                resumed: saved.resumed,
            })
        } else if let Some(model) = model {
            emitter
                .encoder
                .start_without_take_with_model(recode_tape::redact::redact_string(model).0)
        } else {
            emitter.encoder.start_without_take()
        };
        emitter.send(lines);
        emitter.event(AgentEvent::TurnStarted { run: run.clone() });
    }
    let result = agent
        .turn_asking_observed_with_cancel(
            prompt,
            |update| {
                if let Update::Notice(text) = update {
                    emitter.borrow_mut().event(AgentEvent::Notice {
                        level: NoticeLevel::Info,
                        text: text.to_owned(),
                    });
                }
            },
            |observation| {
                let event = match observation {
                    TurnObservation::UserMessage(message) => AgentEvent::UserMessage {
                        message: message.id.clone(),
                        text: message.text(),
                        delivery,
                    },
                    TurnObservation::RequestStarted { step } => AgentEvent::StepStarted {
                        run: run.clone(),
                        step,
                    },
                    TurnObservation::AssistantMessage(message) => AgentEvent::AssistantMessage {
                        run: run.clone(),
                        message: message.clone(),
                    },
                    TurnObservation::ToolFinished {
                        call,
                        output,
                        duration_ms,
                    } => {
                        // Tool metadata can contain outside content too; redact it before output.
                        let safe = serde_json::to_value(output)
                            .map(|value| recode_tape::redact::redact(&value).0)
                            .and_then(serde_json::from_value::<ToolOutput>);
                        let Ok(mut output) = safe else {
                            let mut emitter = emitter.borrow_mut();
                            emitter.failed = true;
                            emitter.cancel.cancel();
                            return;
                        };
                        if let Some(denial) = output.data.get("_recode_gate_denial_v1") {
                            let details = denial
                                .get("code")
                                .and_then(|v| v.as_str())
                                .zip(denial.get("message").and_then(|v| v.as_str()))
                                .zip(denial.get("by").and_then(|v| v.as_str()));
                            let Some(((code, message), by)) = details else {
                                let mut emitter = emitter.borrow_mut();
                                emitter.failed = true;
                                emitter.cancel.cancel();
                                return;
                            };
                            emitter.borrow_mut().event(AgentEvent::Gate {
                                run: run.clone(),
                                call_id: call.id.clone(),
                                verdict: GateVerdict::Blocked {
                                    code: code.to_owned(),
                                    message: message.to_owned(),
                                    by: by.to_owned(),
                                },
                            });
                            if let Some(data) = output.data.as_object_mut() {
                                data.remove("_recode_gate_denial_v1");
                                if data.is_empty() {
                                    output.data = serde_json::Value::Null;
                                }
                            }
                        }
                        AgentEvent::ToolFinished {
                            run: run.clone(),
                            call_id: call.id.clone(),
                            name: call.name.clone(),
                            output,
                            duration_ms,
                        }
                    }
                };
                emitter.borrow_mut().event(event);
            },
            false,
            |_| Answer::Unavailable,
            cancel.clone(),
        )
        .await;
    *interrupts
        .active
        .lock()
        .map_err(|_| anyhow::anyhow!("interrupt controller unavailable"))? = None;
    let interrupted = cancel.is_cancelled();
    let usage = budget.usage();
    {
        let mut emitter = emitter.borrow_mut();
        if complete_take_usage && let Ok(usage) = &usage {
            let total = Usage {
                input: usage.input_tokens,
                output: usage.output_tokens,
                cache_read: usage.cache_read_tokens,
                cache_write: usage.cache_write_tokens,
                reasoning: usage.reasoning_tokens,
            };
            if total != Usage::default() {
                emitter.event(AgentEvent::Meter {
                    run: run.clone(),
                    last: Usage::default(),
                    total,
                    cost_micro_usd: None,
                    context_used: None,
                    context_window: None,
                });
            }
        }
        match (&result, &usage, interrupted) {
            (Ok(()), Ok(_), false) => emitter.event(AgentEvent::TurnFinished {
                run: run.clone(),
                stop: StopReason::EndTurn,
            }),
            (Ok(()), Err(error), false) => emitter.event(AgentEvent::Failed {
                run: Some(run),
                code: error.code().into(),
                message: error.to_string(),
                retryable: false,
            }),
            (Ok(()), _, true) => emitter.event(AgentEvent::Failed {
                run: Some(run),
                code: "cancelled".into(),
                message: "turn interrupted; review any changes before continuing".into(),
                retryable: false,
            }),
            (Err(error), _, _) => emitter.event(AgentEvent::Failed {
                run: Some(run),
                code: if interrupted {
                    "cancelled"
                } else {
                    error.code()
                }
                .into(),
                message: recode_tape::redact::redact_string(&error.to_string()).0,
                retryable: false,
            }),
        }
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let lines = emitter.encoder.finish(elapsed);
        emitter.send(lines);
    }
    let emitter = emitter.into_inner();
    let output_failed = emitter.failed;
    let exit_code = emitter.encoder.exit_code();
    drop(emitter);
    writer
        .await
        .context("JSON output writer stopped")?
        .context("could not write JSON output")?;
    if output_failed {
        bail!("JSON output was too large, unavailable, or could not keep up; the turn was stopped");
    }
    if exit_code == Some(recode_line::EXIT_USAGE) {
        if let Err(error) = result {
            let safe = recode_tape::redact::redact_string(&error.to_string()).0;
            eprintln!("{}", super::terminal_safe(&safe));
        }
        // The result and writer have completed; this preserves the protocol's usage exit code.
        std::process::exit(recode_line::EXIT_USAGE);
    }
    if interrupted && result.is_ok() {
        bail!("turn interrupted; review any changes before continuing");
    }
    if let Err(error) = result {
        let safe = recode_tape::redact::redact_string(&error.to_string()).0;
        bail!("{}", super::terminal_safe(&safe));
    }
    usage?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_output_queue_stops_the_turn() {
        let cancel = CancellationToken::new();
        let (sender, _receiver) = mpsc::channel(1);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "another line".into(),
        });
        assert!(emitter.failed);
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn an_oversized_line_stops_the_turn() {
        let cancel = CancellationToken::new();
        let (sender, _receiver) = mpsc::channel(2);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "x".repeat(MAX_LINE_BYTES),
        });
        assert!(emitter.failed);
        assert!(cancel.is_cancelled());
    }
}
