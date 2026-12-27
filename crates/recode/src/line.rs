//! Bounded JSON input and output for saved or unsaved conversations.

mod capabilities;
mod emitter;
mod input;
mod live;
mod meter;
mod output;
mod reports;
mod session;

use super::InterruptState;
use super::live_input::LiveInput;
use super::permissions::{APPROVAL_UNAVAILABLE, UnaskedRefusals};
use anyhow::{Context, Result, bail};
pub(super) use capabilities::print_capabilities;
use emitter::Emitter;
pub(super) use input::{read_live_first, read_prompts};
use meter::Meter;
use output::MAX_QUEUED_BYTES;
use recode_agent::budget::{BudgetError, RunBudget, RunUsage};
use recode_agent::{Agent, AgentError};
use recode_core::{AgentEvent, Block, CancellationToken, Coded, Delivery, RunId, Usage};
use recode_line::{Encoder, EncoderOptions, McpServerInfo, OutMessage, SessionInfo};
use recode_tape::redact::redact_string;
use session::{Live, Session};
use std::cell::RefCell;
use std::path::Path;
use std::time::Instant;

const MAX_LINE_BYTES: usize = 1024 * 1024;
pub(super) const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_INPUT_PROMPTS: usize = 16;
const INTERRUPTED: &str = "turn interrupted; review any changes before continuing";

pub(super) struct SavedTake {
    pub record: recode_store::Take,
    pub resumed: bool,
}

pub(super) struct Options<'a> {
    pub cwd: &'a Path,
    pub saved: Option<SavedTake>,
    pub model: Option<&'a str>,
    pub budget: &'a RunBudget,
    pub live_input: Option<LiveInput>,
    pub mcp_hub: Option<&'a recode_mcp::Hub>,
    pub partial_messages: bool,
    pub thinking: bool,
    /// Present when the run cannot ask and asks only by default: refusals are counted, and the
    /// run ends with a coded failure if there were any.
    pub unasked: Option<&'a UnaskedRefusals>,
}

fn mcp_server_snapshot(hub: Option<&recode_mcp::Hub>) -> Vec<McpServerInfo> {
    hub.map(|hub| {
        hub.status()
            .into_iter()
            .map(|server| {
                let status = match server.state {
                    recode_mcp::ServerState::Ready => "connected",
                    recode_mcp::ServerState::Starting => "connecting",
                    _ => server.state.as_str(),
                };
                McpServerInfo {
                    name: recode_tape::redact::redact_string(&server.name).0,
                    status: status.to_string(),
                }
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Emit complete-message output for queued or live text sessions.
pub(super) async fn run(
    agent: &mut Agent,
    prompts: &[(Vec<Block>, Delivery)],
    interrupts: &InterruptState,
    options: Options<'_>,
) -> Result<()> {
    if prompts.is_empty() {
        bail!("at least one prompt is required");
    }
    if options.live_input.is_some() && prompts.len() != 1 {
        bail!("live input requires exactly one initial prompt");
    }
    let cancel = CancellationToken::new();
    interrupts.working(Some(cancel.clone()))?;
    let (sender, receiver) = output::queue(MAX_QUEUED_BYTES);
    let writer_cancel = cancel.clone();
    let writer = tokio::task::spawn_blocking(move || {
        receiver.print(&mut std::io::stdout().lock(), &writer_cancel)
    });
    let cwd = redact_string(&options.cwd.to_string_lossy()).0;
    let info = SessionInfo {
        cwd: Some(cwd.clone()),
        tools: agent.offered_tool_names_with_cancel(&cancel).await?,
        mcp_servers: mcp_server_snapshot(options.mcp_hub),
        ..SessionInfo::default()
    };
    let how = EncoderOptions {
        thinking: options.thinking,
        partial_messages: options.partial_messages,
        ..EncoderOptions::default()
    };
    let mut emitter = Emitter {
        encoder: Encoder::new(how, info),
        sender,
        cancel: cancel.clone(),
        failed: false,
        output_failure: None,
    };
    let started = Instant::now();
    let is_resumed = options.saved.as_ref().is_some_and(|take| take.resumed);
    let lines = opening(&mut emitter.encoder, options.saved, options.model, &cwd);
    emitter.send(lines);
    let session = Session {
        emitter: RefCell::new(emitter),
        waiting: RefCell::new(prompts.iter().cloned().collect()),
        cancel: cancel.clone(),
        meter: Meter::of(options.budget, is_resumed),
        unasked: options.unasked,
        model: options.model,
        cwd,
        is_live: options.live_input.is_some(),
    };
    let mut live = Live::new(options.live_input);
    let (run, result) = session.turns(agent, &mut live).await;
    interrupts.working(None)?;
    let end = End {
        run,
        result,
        is_interrupted: cancel.is_cancelled(),
        usage: session.meter.usage(),
        refused: options.unasked.and_then(UnaskedRefusals::failure),
    };
    let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let Session { emitter, meter, .. } = session;
    let mut emitter = emitter.into_inner();
    end.say(&mut emitter, &meter, elapsed());
    for line in emitter.output_failure_lines(elapsed()) {
        let _ = emitter.sender.push(line);
    }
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
    end.outcome(exit_code)
}

/// The first lines: which conversation it is, or that there is none that is saved.
fn opening(
    encoder: &mut Encoder,
    saved: Option<SavedTake>,
    model: Option<&str>,
    cwd: &str,
) -> Vec<OutMessage> {
    let redacted = |text: &str| redact_string(text).0;
    match (saved, model) {
        (Some(SavedTake { record, resumed }), _) => encoder.encode(&AgentEvent::TakeOpened {
            take: record.id,
            gain: record.gain,
            model: redacted(&record.model.to_string()),
            cwd: cwd.to_owned(),
            title: record.title.as_deref().map(redacted),
            resumed,
        }),
        (None, Some(model)) => encoder.start_without_take_with_model(redacted(model)),
        (None, None) => encoder.start_without_take(),
    }
}

/// How a session came to its end.
struct End {
    run: RunId,
    result: Result<(), AgentError>,
    is_interrupted: bool,
    usage: Result<RunUsage, BudgetError>,
    /// What to say when something was refused because nobody could be asked.
    refused: Option<String>,
}

impl End {
    /// Writes what was used, why it failed if it did, and the result.
    fn say(&self, emitter: &mut Emitter, meter: &Meter<'_>, elapsed: u64) {
        let left = self
            .usage
            .as_ref()
            .ok()
            .and_then(|used| meter.not_said(used));
        if let Some(total) = left {
            emitter.event(AgentEvent::Meter {
                run: self.run.clone(),
                last: Usage::default(),
                total: total.tokens,
                cost_micro_usd: total.cost_micro_usd,
                context_used: None,
                context_window: None,
            });
        }
        if emitter.output_failure.is_some() {
            return;
        }
        if let Some((code, message)) = self.failure() {
            emitter.event(AgentEvent::Failed {
                run: Some(self.run.clone()),
                code: code.into(),
                message,
                retryable: false,
            });
        }
        let lines = emitter.encoder.finish(elapsed);
        emitter.send(lines);
    }

    /// The code and the message of what went wrong.
    fn failure(&self) -> Option<(&'static str, String)> {
        match (&self.result, &self.usage) {
            (Err(_), _) if self.is_interrupted => Some(("cancelled", self.said()?)),
            (Err(error), _) => Some((error.code(), self.said()?)),
            (Ok(()), _) if self.is_interrupted => Some(("cancelled", INTERRUPTED.to_owned())),
            (Ok(()), Err(error)) => Some((error.code(), error.to_string())),
            (Ok(()), Ok(_)) => Some((APPROVAL_UNAVAILABLE, self.refused.clone()?)),
        }
    }

    /// The error of the last turn, redacted.
    fn said(&self) -> Option<String> {
        let error = self.result.as_ref().err()?;
        Some(redact_string(&error.to_string()).0)
    }

    /// What the program ends with.
    fn outcome(self, exit_code: Option<i32>) -> Result<()> {
        let said = self.said().map(|said| super::terminal_safe(&said));
        if exit_code == Some(recode_line::EXIT_USAGE) {
            if let Some(said) = said {
                eprintln!("{said}");
            }
            // The result and writer have completed; this preserves the protocol's usage exit code.
            std::process::exit(recode_line::EXIT_USAGE);
        }
        if let Some(said) = said {
            bail!(said);
        }
        if self.is_interrupted {
            bail!(INTERRUPTED);
        }
        self.usage?;
        match self.refused {
            Some(failure) => bail!(failure),
            None => Ok(()),
        }
    }
}
