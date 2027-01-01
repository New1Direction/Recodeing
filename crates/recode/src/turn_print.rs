//! One turn on the plain terminal: the reply on stdout, and on stderr what the tools did.

use crate::helper_print::{self, print_batch_status, print_edit_batch};
use crate::interrupts::InterruptState;
use crate::permissions::UnaskedRefusals;
use crate::questions::{prompt_choice, prompt_permission};
use crate::terminal::{terminal_command_preview, terminal_safe, terminal_tool_preview};
use anyhow::{Result, bail};
use recode_agent::{Agent, Update};
use recode_core::{Answer, CancellationToken, QuestionKind, ToolCall, ToolOutput};
use std::io::{self, Write};
use std::sync::atomic::Ordering;

/// How the turns of a conversation ask the person, and what stops them.
pub(crate) struct Turns<'a> {
    /// Someone at this terminal can answer.
    pub(crate) can_ask: bool,
    pub(crate) interrupts: &'a InterruptState,
    /// Counts what was refused because nobody could be asked.
    pub(crate) unasked: Option<&'a UnaskedRefusals>,
}

/// What a turn has shown so far.
struct Shown<'a> {
    active_tool: Option<String>,
    streamed_text: bool,
    mid_line: bool,
    unasked: Option<&'a UnaskedRefusals>,
}

impl Shown<'_> {
    fn show(&mut self, update: Update<'_>) {
        match update {
            Update::TextDelta(text) => {
                self.streamed_text = true;
                self.mid_line = !text.ends_with('\n');
                print!("{}", terminal_safe(text));
                let _ = io::stdout().flush();
            }
            Update::Text(text) => {
                if !self.streamed_text {
                    self.mid_line = !text.ends_with('\n');
                    print!("{}", terminal_safe(text));
                    let _ = io::stdout().flush();
                }
            }
            Update::ToolCall(call) => {
                self.streamed_text = false;
                self.active_tool = Some(call.name.clone());
                print_call(call);
            }
            Update::ToolResult(output) => self.show_result(output),
            // Text already shown stays; the notice that follows says it was declined.
            Update::Withdrawn => self.streamed_text = false,
            Update::Notice(text) | Update::Warning(text) => {
                // A notice starts on its own line, even after text that did not end one.
                if std::mem::take(&mut self.mid_line) {
                    println!();
                }
                eprintln!("[{}]", terminal_safe(text));
            }
            Update::Meter(line) => eprintln!("{}", terminal_safe(line)),
            Update::HelperReport { id, tool, output } => {
                let ended = if output.is_error {
                    "ended with an error"
                } else {
                    "finished"
                };
                eprintln!("[background helper {} {ended}]", terminal_safe(id));
                helper_print::print_helper_result(tool, output);
            }
        }
    }

    fn show_result(&mut self, output: &ToolOutput) {
        if let Some(unasked) = self.unasked {
            unasked.observe(output);
        }
        if self.active_tool.as_deref() == Some("batch_read") && !output.is_error {
            print_batch_status(&output.text());
        }
        if let Some(tool) = self.active_tool.as_deref() {
            helper_print::print_helper_result(tool, output);
        }
        if self.active_tool.as_deref() == Some("delegate_investigations")
            && !output.is_error
            && let Some(helpers) = output
                .data
                .get("helpers")
                .and_then(|value| value.as_array())
        {
            print_helpers(helpers);
        }
        if self.active_tool.as_deref() == Some("delegate_edits") && !output.is_error {
            print_edit_batch(&output.text());
        }
        if output.data.get("booth").and_then(|value| value.as_str()) == Some("unavailable") {
            eprintln!("[sandbox unavailable; command ran unconfined in auto mode]");
        }
        if output.is_error {
            eprintln!("[tool failed]");
        }
        if output.is_error
            || matches!(
                self.active_tool.as_deref(),
                Some("patch" | "write_file" | "delete_file" | "move_file" | "execute_command")
            )
        {
            let text = output.text();
            if !text.is_empty() {
                eprintln!("{}", terminal_tool_preview(&text));
            }
        }
        self.active_tool = None;
    }
}

fn print_call(call: &ToolCall) {
    if call.name == "execute_command" {
        if let Some(command) = call.input.get("command").and_then(|value| value.as_str()) {
            eprintln!(
                "\n[execute_command proposed] {}",
                terminal_command_preview(command)
            );
        } else {
            eprintln!("\n[execute_command proposed]");
        }
    } else if call.name == "load_riff" {
        if let Some(name) = call
            .input
            .get("name")
            .and_then(|value| value.as_str())
            .filter(|name| recode_ext::riffs::valid_riff_name(name))
        {
            eprintln!("\n[load_riff {name}]");
        } else {
            eprintln!("\n[load_riff]");
        }
    } else if let Some(path) = call.input.get("path").and_then(|value| value.as_str()) {
        eprintln!("\n[{:?} {:?}]", call.name, path);
    } else {
        eprintln!("\n[{:?}]", call.name);
    }
}

fn print_helpers(helpers: &[serde_json::Value]) {
    for helper in helpers {
        let id = helper
            .get("id")
            .and_then(|value| value.as_str())
            .map(terminal_safe)
            .unwrap_or_else(|| "unknown".into());
        let errors = helper
            .get("tool_errors")
            .and_then(|value| value.as_u64())
            .map(|count| count.to_string())
            .unwrap_or_else(|| "unknown".into());
        let truncated = if helper
            .get("report_truncated")
            .and_then(|value| value.as_bool())
            == Some(true)
        {
            "; report truncated"
        } else {
            ""
        };
        eprintln!("[parallel helper {id} finished; tool errors: {errors}{truncated}]");
    }
}

pub(crate) async fn run(agent: &mut Agent, prompt: &str, turns: &Turns<'_>) -> Result<()> {
    let interrupts = turns.interrupts;
    let mut shown = Shown {
        active_tool: None,
        streamed_text: false,
        mid_line: false,
        unasked: turns.unasked,
    };
    let cancel = CancellationToken::new();
    let prompt_cancel = cancel.clone();
    interrupts.working(Some(cancel.clone()))?;
    let result = agent
        .turn_asking_with_cancel(
            prompt,
            |update| shown.show(update),
            turns.can_ask,
            |question| {
                interrupts.awaiting_input.store(true, Ordering::SeqCst);
                if prompt_cancel.is_cancelled() {
                    interrupts.awaiting_input.store(false, Ordering::SeqCst);
                    return Answer::Unavailable;
                }
                let result = match question.kind {
                    QuestionKind::Choice => prompt_choice(question),
                    QuestionKind::Permission => prompt_permission(question),
                };
                interrupts.awaiting_input.store(false, Ordering::SeqCst);
                result
            },
            cancel.clone(),
        )
        .await;
    interrupts.working(None)?;
    if result.is_ok() || shown.mid_line {
        println!();
    }
    if cancel.is_cancelled() {
        bail!("turn interrupted; review any changes before continuing");
    }
    result?;
    Ok(())
}
