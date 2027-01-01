//! The plain chat: reading lines at the `recode>` prompt, what each asks for, pasting several lines, and
//! `/undo`, `/redo` and `/rewind`, which do and say what [`recode_agent::recovery`] does for every
//! front end. The terminal UI has its own commands (`recode_tui`).
//!
//! # Limits
//!
//! - Where nobody is at the terminal, a turn that fails ends the chat: the lines that follow were written for one that
//!   went well.

use crate::args::Args;
use crate::model_list::ModelLists;
use crate::permissions::unasked_failure;
use crate::prompt_context::{PromptContext, add_context};
use crate::providers::Connection;
use crate::spending::{Spending, print_usage};
use crate::turn_print::{self, Turns};
use crate::{InterruptState, model_switch, riff_cli, terminal_safe, update_check};
use anyhow::{Context as _, Result, bail};
use recode_agent::Agent;
use recode_agent::recovery::{
    REWIND_USAGE, RecoveryError, RewindCommand, RewindRequest, listed_points, rewind_command,
    went_back,
};
use recode_core::CancellationToken;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_tape::redact::redact_string;
use std::io::{self, BufRead, IsTerminal, Write as _};

const MAX_PASTE_BYTES: usize = 256 * 1024;
/// How the conversation that a rewind left is opened again.
const RESUME: &str = "recode --resume";
/// Of the chosen message, shown after going back. The whole of it stays in the conversation left.
const MAX_SHOWN_CHARS: usize = 4_000;

enum Paste {
    Text(String),
    Cancelled,
    Incomplete,
}

const PROMPT_HELP: &str = "\
Commands, each on its own line:
  /help   Show this list. Nothing is sent to the model.
  /model [provider/model]  List connected models or switch active model for this conversation.
  /paste  Enter several lines as one prompt; finish with /end, or discard with /cancel.
  /handoff [goal]  Summarize the conversation into a fresh thread.
  /mcp [off|on <server>]  List MCP servers, or turn one off or on for this conversation.
  /undo [list|ID]  Take back the files the last turn changed, or list the turns that can be undone.
  /redo   Put the files of the turn that was undone last forward again.
  /rewind [n] [chat]  Go back to before your n-th message from the end, with the files changed
                      since, or without them (chat). Alone it lists your messages.
  /quit   Leave the conversation.
  /name [arguments]  Run the riff (skill) with that name; /help lists them.
Any other line is sent to the model as a prompt. A single word that starts with a slash and names
no riff is treated as a mistyped command and is not sent; use /paste to send it as text.";

/// What one line typed at the interactive prompt asks for.
#[derive(Debug, PartialEq, Eq)]
enum PromptCommand {
    Quit,
    Help,
    Paste,
    Model(String),
    Handoff(Option<String>),
    /// `/mcp` and what followed it.
    Mcp(String),
    Recover(Recover),
    /// One slash-prefixed word that is not a command. It is not sent to the model.
    Unknown,
    Text,
}

/// Going back, in the files or in the conversation too. Nothing of it is sent to the model.
#[derive(Debug, PartialEq, Eq)]
enum Recover {
    /// With what followed `/undo`: an ID, `list` or nothing.
    Undo(String),
    Redo,
    /// With what followed `/rewind`.
    Rewind(String),
}

/// Reads prompts until the person leaves or the input ends. The context goes with the first of them.
pub(crate) async fn run(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    connection: &Connection,
    mut context: Option<PromptContext>,
    turns: &Turns<'_>,
    spending: &Spending,
) -> Result<()> {
    if io::stdin().is_terminal()
        && let Ok(dirs) = Dirs::from_env()
        && let Some(notice) = update_check::check_on_startup(
            &dirs,
            env!("CARGO_PKG_VERSION"),
            std::env::current_exe().ok().as_deref(),
            settings.ui.check_updates,
            true,
            args.mock.is_some(),
        )
    {
        eprintln!("[{}]", terminal_safe(&notice));
    }
    let mut chat = Chat {
        args,
        settings,
        connection,
        turns,
        provider: connection.provider.connection().to_owned(),
        model: connection.model.clone(),
        models: ModelLists::start(settings, io::stdin().is_terminal() && args.mock.is_none()),
    };
    eprintln!("Enter a prompt, /help for commands, or /quit to exit.");
    loop {
        eprint!("recode> ");
        io::stderr().flush()?;
        let mut prompt = String::new();
        if io::stdin().read_line(&mut prompt)? == 0 {
            break;
        }
        let prompt = match chat.take(agent, prompt.trim().to_owned()).await? {
            Next::Send(prompt) => prompt,
            Next::Ask => continue,
            Next::Leave => break,
        };
        if !prompt.trim().is_empty() {
            let prompt = add_context(&prompt, context.take())?;
            let result = turn_print::run(agent, &prompt, turns).await;
            if let Some(budget) = &spending.budget {
                print_usage(&budget.usage()?);
            }
            if let Err(error) = result {
                if !turns.can_ask || turns.interrupts.is_ending() {
                    return Err(error);
                }
                eprintln!("Error: {}", terminal_safe(&format!("{error:#}")));
            }
        }
    }
    unasked_failure(turns.unasked)
}

/// What the chat does after a line.
enum Next {
    /// The prompt goes to the model.
    Send(String),
    Ask,
    Leave,
}

struct Chat<'a> {
    args: &'a Args,
    settings: &'a Settings,
    connection: &'a Connection,
    turns: &'a Turns<'a>,
    /// The connection and the model that answer now; `/model` changes them.
    provider: String,
    model: String,
    models: ModelLists,
}

impl Chat<'_> {
    async fn take(&mut self, agent: &mut Agent, mut prompt: String) -> Result<Next> {
        match prompt_command(&prompt) {
            PromptCommand::Quit => return Ok(Next::Leave),
            PromptCommand::Help => {
                eprintln!("{PROMPT_HELP}");
                match agent.runnable_riffs().await {
                    Ok(riffs) if riffs.is_empty() => eprintln!("No riffs found."),
                    Ok(riffs) => eprintln!("{}", riff_cli::help(&riffs)),
                    Err(err) => {
                        eprintln!("[cannot list riffs: {}]", terminal_safe(&err.to_string()))
                    }
                }
                return Ok(Next::Ask);
            }
            PromptCommand::Model(target) => {
                model_switch::handle_repl_model_command(
                    &target,
                    agent,
                    &mut self.provider,
                    &mut self.model,
                    self.settings,
                    &self.models,
                    self.args.mock.as_ref().map(|_| &self.connection.provider),
                );
                return Ok(Next::Ask);
            }
            PromptCommand::Handoff(goal) => {
                handoff(agent, goal.as_deref(), self.turns.interrupts).await?;
                return Ok(Next::Ask);
            }
            PromptCommand::Mcp(args) => {
                match agent.mcp_command(&args).await {
                    Ok(text) => eprintln!("{}", terminal_safe(&text)),
                    Err(err) => eprintln!("[{}]", terminal_safe(&err.to_string())),
                }
                return Ok(Next::Ask);
            }
            PromptCommand::Recover(command) => {
                recover(agent, command).await;
                return Ok(Next::Ask);
            }
            PromptCommand::Unknown => match agent.runnable_riffs().await {
                // The agent runs the riff when the line reaches it.
                Ok(riffs) if riffs.iter().any(|riff| prompt[1..] == riff.name) => {}
                Ok(_) => {
                    eprintln!(
                        "[unknown command; nothing was sent. Enter /help for commands and riffs, or /paste to send text that starts with a slash]"
                    );
                    return Ok(Next::Ask);
                }
                Err(err) => {
                    eprintln!(
                        "[cannot list riffs, so nothing was sent: {}]",
                        terminal_safe(&err.to_string())
                    );
                    return Ok(Next::Ask);
                }
            },
            PromptCommand::Paste | PromptCommand::Text => {}
        }
        if prompt == "/paste" {
            match read_paste()? {
                Paste::Text(text) => prompt = text,
                Paste::Cancelled => {
                    eprintln!("[paste cancelled; nothing was sent]");
                    return Ok(Next::Ask);
                }
                Paste::Incomplete => {
                    eprintln!("[input ended before /end; nothing was sent]");
                    return Ok(Next::Leave);
                }
            }
        }
        Ok(Next::Send(prompt))
    }
}

fn recover_command(line: &str) -> Option<Recover> {
    let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim().to_owned();
    match command {
        "/undo" => Some(Recover::Undo(rest)),
        "/redo" if rest.is_empty() => Some(Recover::Redo),
        "/rewind" => Some(Recover::Rewind(rest)),
        _ => None,
    }
}

/// Classify a trimmed interactive line. Only a slash followed by ASCII letters is a command, so
/// paths such as `/src/main.rs` and ordinary sentences remain prompts.
fn prompt_command(line: &str) -> PromptCommand {
    if line == "/model" || line == "/models" {
        return PromptCommand::Model(String::new());
    }
    if let Some(rest) = line
        .strip_prefix("/models ")
        .or_else(|| line.strip_prefix("/model "))
    {
        return PromptCommand::Model(rest.trim().to_owned());
    }
    if line == "/handoff" {
        return PromptCommand::Handoff(None);
    }
    if let Some(rest) = line.strip_prefix("/handoff ") {
        let goal = rest.trim();
        return PromptCommand::Handoff((!goal.is_empty()).then(|| goal.to_owned()));
    }
    if line == "/mcp" {
        return PromptCommand::Mcp(String::new());
    }
    if let Some(rest) = line.strip_prefix("/mcp ") {
        return PromptCommand::Mcp(rest.trim().to_owned());
    }
    if let Some(recover) = recover_command(line) {
        return PromptCommand::Recover(recover);
    }
    match line {
        "/quit" => PromptCommand::Quit,
        "/help" => PromptCommand::Help,
        "/paste" => PromptCommand::Paste,
        _ => match line.strip_prefix('/') {
            Some(word) if !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphabetic()) => {
                PromptCommand::Unknown
            }
            _ => PromptCommand::Text,
        },
    }
}

fn read_paste() -> Result<Paste> {
    eprintln!("[paste text; enter /end on its own line to send, or /cancel to discard]");
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut text = String::new();
    loop {
        let Some(line) = bounded_input_line(&mut reader)? else {
            return Ok(Paste::Incomplete);
        };
        let command = line.strip_suffix('\n').unwrap_or(&line);
        let command = command.strip_suffix('\r').unwrap_or(command);
        match command {
            "/end" => return Ok(Paste::Text(text)),
            "/cancel" => return Ok(Paste::Cancelled),
            _ => {}
        }
        if text.len().saturating_add(line.len()) > MAX_PASTE_BYTES {
            bail!("paste exceeds 256 KiB; nothing was sent");
        }
        text.push_str(&line);
    }
}

pub(crate) fn bounded_input_line(reader: &mut impl BufRead) -> Result<Option<String>> {
    let mut bytes = Vec::new();
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Ok(Some(
                    String::from_utf8(bytes).context("paste must be UTF-8")?,
                ))
            };
        }
        let newline = chunk.iter().position(|byte| *byte == b'\n');
        let used = newline.map_or(chunk.len(), |index| index + 1);
        if bytes.len().saturating_add(used) > MAX_PASTE_BYTES + 1 {
            bail!("paste exceeds 256 KiB; nothing was sent");
        }
        bytes.extend_from_slice(&chunk[..used]);
        reader.consume(used);
        if newline.is_some() {
            return Ok(Some(
                String::from_utf8(bytes).context("paste must be UTF-8")?,
            ));
        }
    }
}

/// `/handoff`: a summary of the conversation starts a fresh one. Ctrl-C stops it.
async fn handoff(agent: &mut Agent, goal: Option<&str>, interrupts: &InterruptState) -> Result<()> {
    let cancel = CancellationToken::new();
    interrupts.working(Some(cancel.clone()))?;
    let outcome = agent.handoff(goal, &cancel).await;
    interrupts.working(None)?;
    if interrupts.is_ending() {
        bail!("the handoff was stopped");
    }
    match outcome {
        Ok(outcome) => {
            if let Some(take) = outcome.take {
                eprintln!("[handed off to new conversation: {}]", take.id);
            } else {
                eprintln!(
                    "[handed off to a fresh in-memory conversation: {}]",
                    agent.current_take_id()
                );
            }
        }
        Err(err) => {
            let safe = redact_string(&err.to_string()).0;
            eprintln!("[handoff error: {}]", terminal_safe(&safe));
        }
    }
    Ok(io::stderr().flush()?)
}

/// Runs a [`Recover`] command and says on stderr what came of it. A refusal ends nothing: the
/// conversation is as it was.
async fn recover(agent: &mut Agent, command: Recover) {
    let done = match command {
        Recover::Undo(arg) => match agent.recovery() {
            Ok(recovery) => recovery.undo_command(Some(&arg)).await,
            Err(error) => Err(error),
        },
        Recover::Redo => match agent.recovery() {
            Ok(recovery) => recovery.redo_command().await,
            Err(error) => Err(error),
        },
        Recover::Rewind(arg) => rewind(agent, &arg).await,
    };
    let shown = |text: &str| terminal_safe(&redact_string(text).0);
    match done {
        Ok(text) => eprintln!("{}", shown(&text)),
        Err(error) => eprintln!("[{}]", shown(&error.to_string())),
    }
}

async fn rewind(agent: &mut Agent, arg: &str) -> Result<String, RecoveryError> {
    match rewind_command(arg) {
        None => Ok(REWIND_USAGE.into()),
        Some(RewindCommand::List) => Ok(listed_points(&agent.rewind_points().await?)),
        Some(RewindCommand::Go(request)) => go_back(agent, &request).await,
    }
}

/// There is no input box to put the message in, so it is shown for the person to type again.
async fn go_back(agent: &mut Agent, request: &RewindRequest) -> Result<String, RecoveryError> {
    let back = agent.go_back(request).await?;
    let said = went_back(&back, RESUME);
    let mut message: String = back.text.chars().take(MAX_SHOWN_CHARS).collect();
    if message.len() < back.text.len() {
        message.push_str("\n(cut here; the whole message is in the conversation as it was)");
    }
    let take = back.take;
    Ok(format!(
        "{said}\n[saved conversation: {take}]\nYour message was:\n{message}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_back_is_a_command_and_a_sentence_about_it_is_not() {
        let recover = PromptCommand::Recover;
        assert_eq!(prompt_command("/undo"), recover(Recover::Undo("".into())));
        let listed = recover(Recover::Undo("list".into()));
        assert_eq!(prompt_command("/undo  list"), listed);
        assert_eq!(prompt_command("/redo"), recover(Recover::Redo));
        let to = recover(Recover::Rewind("2 chat".into()));
        assert_eq!(prompt_command("/rewind 2 chat"), to);
        for sentence in [
            "undo that",
            "/undo.rs is wrong",
            "/redo it with tests",
            "/src/undo",
        ] {
            assert_eq!(prompt_command(sentence), PromptCommand::Text, "{sentence}");
        }
        assert_eq!(prompt_command("/undoo"), PromptCommand::Unknown);
    }

    #[test]
    fn help_names_every_command_that_goes_back() {
        for command in ["/undo [list|ID]", "/redo", "/rewind [n] [chat]"] {
            assert!(PROMPT_HELP.contains(command), "{command}");
        }
    }
}
