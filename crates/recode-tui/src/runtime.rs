//! Interactive event loop tying crossterm terminal I/O to `Agent`.

use crate::TuiConfig;
use crate::bridge::BridgeEnvelope;
use crate::render::draw;
use crate::state::{AppState, UiAction};
use crossterm::cursor::{Hide, Show};
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste, Event};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use recode_agent::Agent;
use recode_core::sandbox::SandboxPreset;
use recode_tools::sandbox::SandboxHandle;
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

mod helpers;
mod input;
mod messages;
mod rewind;
mod sandbox;
mod side;
mod start;
mod turn;
use helpers::{
    apply_model_switch, apply_until_spec, apply_web_teleport, handle_bridge_envelope,
    open_resume_picker, resume_saved_take, run_inline_shell,
};
use input::Input;
use rewind::{open_rewind_picker, redo, rewind, undo};
use sandbox::handle_sandbox_action;

pub use crate::error::TuiError;

pub(crate) struct TerminalGuard {
    pub(crate) terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    pub(crate) fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, EnableBracketedPaste, Hide) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        let backend = CrosstermBackend::new(stdout);
        match Terminal::new(backend) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(err) => {
                leave_screen();
                Err(err)
            }
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        leave_screen();
    }
}

/// Gives the terminal back as [`run`] found it. Also for a program that ends while the screen is open.
pub fn leave_screen() {
    // First: the rest is written, and that takes forever when the terminal has stopped reading.
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        Show,
        DisableBracketedPaste,
        LeaveAlternateScreen
    );
}

/// The open screen, and what is typed into it.
struct Ui {
    side: side::Side,
    guard: TerminalGuard,
    state: AppState,
    input: Input,
    /// Requests of a program that looks at the screen, if one may.
    bridge: Option<mpsc::Receiver<BridgeEnvelope>>,
}

impl Ui {
    async fn capture_side_start(&mut self, agent: &mut Agent, prompt: &str) {
        self.side.start = match agent.side_start(prompt).await {
            Ok(start) => Some(start),
            Err(error) => {
                self.state
                    .push_notice(&format!("Side conversation unavailable: {error}"), true);
                None
            }
        };
    }

    fn draw(&mut self) -> io::Result<()> {
        self.guard.terminal.draw(|frame| draw(frame, &self.state))?;
        Ok(())
    }

    /// What to do next. Everything but an action itself is dealt with here.
    async fn next_action(&mut self) -> io::Result<UiAction> {
        tokio::select! {
            () = self.side.finish(&mut self.state), if self.side.running() => {
                self.draw()?;
                Ok(UiAction::None)
            }
            Some(envelope) = recv_bridge(&mut self.bridge) => {
                let size = current_size(&self.guard);
                let action = handle_bridge_envelope(envelope, &mut self.state, size);
                self.draw()?;
                Ok(action)
            }
            event = self.input.next() => Ok(match event {
                Some(Event::Key(key)) => self.state.handle_key(key),
                Some(event) => {
                    self.pasted_or_resized(event)?;
                    UiAction::None
                }
                None => UiAction::Quit,
            }),
        }
    }

    /// Every event but a key.
    fn pasted_or_resized(&mut self, event: Event) -> io::Result<()> {
        match event {
            Event::Paste(text) => self.state.handle_paste(&text),
            Event::Resize(..) => self.guard.terminal.autoresize()?,
            _ => return Ok(()),
        }
        self.draw()
    }
}

/// The sandbox that was opened from the screen.
#[derive(Default)]
struct OpenSandbox {
    handle: Option<Arc<SandboxHandle>>,
    preset: Option<SandboxPreset>,
}

async fn recv_bridge(rx: &mut Option<mpsc::Receiver<BridgeEnvelope>>) -> Option<BridgeEnvelope> {
    match rx.as_mut() {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

fn current_size(guard: &TerminalGuard) -> (u16, u16) {
    match guard.terminal.size() {
        Ok(sz) => (sz.width.max(20), sz.height.max(6)),
        Err(_) => (120, 36),
    }
}

pub async fn run(agent: &mut Agent, mut config: TuiConfig) -> Result<(), TuiError> {
    let guard = TerminalGuard::enter()?;
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut state = start::first_state(agent, &config, &root).await;
    let (_server, bridge) = start::open_bridge(&config, &mut state).unzip();
    let mut ui = Ui {
        side: side::Side::default(),
        guard,
        state,
        input: Input::until(config.stop.clone()),
        bridge,
    };
    ui.draw()?;
    let mut sandbox = OpenSandbox::default();
    let mut next = None;
    while !ui.state.should_quit {
        let action = match next.take() {
            Some(waiting) => waiting,
            None => ui.next_action().await?,
        };
        if matches!(action, UiAction::Quit) {
            break;
        }
        next = act(agent, &mut ui, &mut sandbox, &mut config, &root, action).await?;
    }
    if let Some(open) = sandbox.handle.take() {
        let _ = tokio::task::spawn_blocking(move || open.stop()).await;
    }
    Ok(())
}

/// Does what was asked for and shows the result. Gives what was asked for while a turn ran.
async fn act(
    agent: &mut Agent,
    ui: &mut Ui,
    sandbox: &mut OpenSandbox,
    config: &mut TuiConfig,
    root: &Path,
    action: UiAction,
) -> io::Result<Option<UiAction>> {
    if matches!(
        &action,
        UiAction::SwitchModel(_)
            | UiAction::SetAccess(_)
            | UiAction::ResumeTake(_)
            | UiAction::Handoff(_)
            | UiAction::Rewind(_)
            | UiAction::SetEffort(_)
    ) {
        ui.side = side::Side::default();
    }
    if matches!(&action, UiAction::Side(input) if !matches!(input.as_str(), "" | "clear" | "send"))
    {
        ui.capture_side_start(agent, "").await;
    }
    let state = &mut ui.state;
    match action {
        UiAction::Side(input) => {
            if let Some(answer) = ui.side.command(state, &input) {
                return Ok(Some(state.submit_text(answer)));
            }
        }
        UiAction::Quit | UiAction::None | UiAction::CancelTurn | UiAction::AnswerModal(_) => {}
        UiAction::SwitchModel(target) => {
            apply_model_switch(agent, state, &config.model_switcher, &target);
        }
        UiAction::OpenResumePicker => open_resume_picker(agent, state).await,
        UiAction::ResumeTake(take) => {
            resume_saved_take(agent, state, &take).await;
            refresh_riffs(agent, state).await;
        }
        UiAction::SetEffort(effort) => {
            agent.set_effort(effort);
            state.apply_effort(effort);
        }
        UiAction::SetAccess(level) => config.access.apply(agent, state, &level),
        UiAction::SetUntil(spec) => apply_until_spec(agent, state, spec),
        UiAction::TeleportWeb => apply_web_teleport(state, &config.web_teleporter),
        UiAction::UndoTurn(arg) => undo(agent, state, arg.as_deref()).await,
        UiAction::RedoTurn => redo(agent, state).await,
        UiAction::LoadChecklist(path) => {
            start::load_checklist(agent, state, &root.join(path), |path, count| {
                format!("Loaded QA checklist {path} ({count} items).")
            });
        }
        UiAction::SaveChecklist => save_checklist(state),
        UiAction::CopyClipboard { text, summary } => {
            match crate::file_copy::write_system_clipboard(&text) {
                Ok(()) => state.push_notice(&summary, false),
                Err(error) => state.push_notice(&error, true),
            }
        }
        UiAction::InlineShell(line) => {
            let (output, is_good) = run_inline_shell(root, &line, &config.stop).await;
            state.push_shell_output(&line, &output, is_good);
        }
        UiAction::OpenRewindPicker => open_rewind_picker(agent, state).await,
        UiAction::Rewind(request) => {
            rewind(agent, state, &request).await;
            refresh_riffs(agent, state).await;
        }
        UiAction::Sandbox(command) => {
            let (handle, preset) = (&mut sandbox.handle, &mut sandbox.preset);
            handle_sandbox_action(state, &mut ui.guard, handle, preset, command).await?;
            return Ok(None);
        }
        UiAction::Mcp(args) => match agent.mcp_command(&args).await {
            Ok(text) => state.push_notice(&text, false),
            Err(error) => state.push_notice(&error.to_string(), true),
        },
        UiAction::Handoff(goal) => return turn::hand_off(agent, ui, goal.as_deref()).await,
        UiAction::SubmitPrompt(prompt) => match agent.set_ask_first(state.status.asks_first()) {
            Ok(()) => {
                let prompt = match config.initial_context.take() {
                    Some(context) => format!("{prompt}\n\n{context}"),
                    None => prompt,
                };
                return turn::submit(agent, ui, &prompt).await;
            }
            Err(error) => state.push_notice(&format!("Not sent: {error}"), true),
        },
    }
    ui.draw()?;
    Ok(None)
}

fn save_checklist(state: &mut AppState) {
    if let Some(checklist) = &state.checklist
        && checklist.source_path.is_some()
        && let Err(error) = checklist.save()
    {
        state.push_notice(&format!("Failed saving checklist: {error}"), true);
    }
}

/// Asks the agent which riffs can be run by name, for /help, Tab and telling a riff from a typo.
async fn refresh_riffs(agent: &Agent, state: &mut AppState) {
    match agent.runnable_riffs().await {
        Ok(riffs) => state.set_riffs(
            riffs
                .into_iter()
                .map(|riff| (riff.name, riff.description, riff.from_project))
                .collect(),
        ),
        Err(err) => state.push_notice(&format!("Cannot list riffs: {err}"), true),
    }
}
