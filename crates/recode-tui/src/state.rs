//! Pure headless TUI state machine: key handling, slash commands, transcript, and events.

use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use recode_core::checklist::{Checklist, ChecklistStatus};
use recode_core::{
    Answer, Block, Display, Message, Question, QuestionKind, ToolCall, ToolOutput, Usage,
    theme::{ThemePack, builtin_themes},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_DIFF_LINES: usize = 200;

mod helper_report;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Done,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffView {
    pub path: String,
    pub lines: Vec<String>,
    pub added: u32,
    pub removed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    User,
    Thinking,
    Assistant,
    ToolCall {
        name: String,
        status: ToolStatus,
        detail: Option<String>,
        diff: Option<DiffView>,
    },
    Notice {
        is_error: bool,
    },
    /// Unplugged mode's meter line after a step.
    Meter,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptEntry {
    pub kind: EntryKind,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModalPrompt {
    pub question: Question,
    pub selected: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusInfo {
    pub model: String,
    pub provider: String,
    pub mode: String,
    pub gate_mode: String,
    pub take_id: String,
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub running: bool,
    pub show_thinking: bool,
    pub spinner_tick: usize,
    /// The project folder as shown on screen, home written as `~`. `None` when not known.
    pub project: Option<String>,
    /// The command booth's mode (`off`, `auto` or `required`). `None` when not known.
    pub booth: Option<String>,
    /// What commands in the booth may reach, only when that is more than nothing:
    /// `allow` or `loopback`. `None` when the booth is off, the network is denied, or not known.
    pub network: Option<String>,
    /// Unplugged mode is on: one tool, a meter after each step, a context the model may edit.
    pub unplugged: bool,
}

/// A path as shown on screen: the home folder becomes `~`, anything else is left as it is.
pub(crate) fn display_path(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

pub const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxCommand {
    Status,
    Start {
        preset: Option<String>,
        network: bool,
    },
    Run(String),
    Reset,
    Stop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneFocus {
    #[default]
    Agent,
    Checklist,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    None,
    SubmitPrompt(String),
    Handoff(Option<String>),
    /// `/mcp` and what followed it.
    Mcp(String),
    Sandbox(SandboxCommand),
    InlineShell(String),
    LoadChecklist(PathBuf),
    SaveChecklist,
    Rewind,
    CancelTurn,
    AnswerModal(Answer),
    Quit,
}

const TUI_SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/help", "List commands & keybindings"),
    ("/clear", "Clear transcript (or Ctrl-L)"),
    ("/status", "Show session mode, model & tokens"),
    ("/cost", "Show session token usage"),
    ("/mode", "Switch quick, standard, thorough, or plan"),
    ("/pair", "Show SOTA pairing (opus+neon | neon+opus)"),
    ("/brief", "Run PR brief review of current diff"),
    ("/thinking", "Toggle thinking display"),
    ("/steps", "Show or fold the agent's steps (Ctrl-O)"),
    ("/diff", "Show git status & diff summary"),
    ("/shortcuts", "Show keyboard shortcuts"),
    ("/theme", "List or switch terminal theme"),
    ("/checklist", "Toggle, load, or update QA checklist"),
    ("/sandbox", "Control instant Linux sandbox"),
    ("/handoff", "Carry context into a new take"),
    ("/mcp", "List MCP servers; /mcp off|on <server>"),
    ("/ralph", "Autonomous loop until checks pass"),
    ("/critique", "Audit code/UI against DESIGN.md"),
    ("/graph", "Inspect local codebase dependency graph"),
    ("/update", "Check current version and update commands"),
    ("/rewind", "Rewind to last saved checkpoint"),
    ("/quit", "Exit Recode TUI"),
];

#[derive(Debug)]
pub struct AppState {
    pub entries: Vec<TranscriptEntry>,
    pub input: String,
    pub cursor: usize,
    pub scroll_from_bottom: u16,
    pub status: StatusInfo,
    pub modal: Option<ModalPrompt>,
    pub should_quit: bool,
    pub theme: ThemePack,
    pub available_themes: Vec<ThemePack>,
    pub workspace_files: Vec<String>,
    pub checklist: Option<Checklist>,
    pub checklist_selected: usize,
    pub focus: PaneFocus,
    pub show_checklist: bool,
    /// Every step the agent took, with its output. Off by default: finished steps fold into one
    /// line, and Ctrl-O or `/steps` shows them.
    pub show_steps: bool,
    active_thinking_idx: Option<usize>,
    active_text_idx: Option<usize>,
    active_tools: HashMap<String, usize>,
    pending_submit: Option<String>,
    /// Messages typed while the agent works, waiting to be handed to the running turn.
    steer_outbox: Vec<String>,
    input_history: Vec<String>,
    history_cursor: Option<usize>,
    history_draft: String,
    turn_started: Option<Instant>,
    riffs: crate::riff_menu::RiffMenu,
}

impl AppState {
    pub fn new(status: StatusInfo, startup_notices: Vec<String>) -> Self {
        Self::with_themes(
            status,
            startup_notices,
            ThemePack::builtin_default(),
            builtin_themes(),
        )
    }

    pub fn with_themes(
        status: StatusInfo,
        startup_notices: Vec<String>,
        theme: ThemePack,
        available_themes: Vec<ThemePack>,
    ) -> Self {
        let mut state = Self {
            entries: Vec::new(),
            input: String::new(),
            cursor: 0,
            scroll_from_bottom: 0,
            status,
            modal: None,
            should_quit: false,
            theme,
            available_themes,
            workspace_files: Vec::new(),
            checklist: None,
            checklist_selected: 0,
            focus: PaneFocus::Agent,
            show_checklist: false,
            show_steps: false,
            active_thinking_idx: None,
            active_text_idx: None,
            active_tools: HashMap::new(),
            pending_submit: None,
            steer_outbox: Vec::new(),
            input_history: Vec::new(),
            history_cursor: None,
            history_draft: String::new(),
            turn_started: None,
            riffs: Default::default(),
        };
        for notice in startup_notices {
            state.push_notice(&notice, false);
        }
        state
    }

    pub fn set_workspace_files(&mut self, files: Vec<String>) {
        self.workspace_files = files;
    }

    pub fn set_checklist(&mut self, checklist: Option<Checklist>) {
        let has = checklist.is_some();
        self.checklist = checklist;
        self.checklist_selected = 0;
        self.show_checklist = has;
        if !has {
            self.focus = PaneFocus::Agent;
        }
    }

    pub fn sync_checklist(&mut self, checklist: Checklist) {
        let count = checklist.items.len();
        self.checklist = Some(checklist);
        self.show_checklist = true;
        if count == 0 {
            self.checklist_selected = 0;
        } else if self.checklist_selected >= count {
            self.checklist_selected = count - 1;
        }
    }

    pub fn tick_spinner(&mut self) {
        self.status.spinner_tick = self.status.spinner_tick.wrapping_add(1);
    }

    pub fn spinner_frame(&self) -> &'static str {
        SPINNER_FRAMES[self.status.spinner_tick % SPINNER_FRAMES.len()]
    }

    pub fn push_shell_output(&mut self, cmd: &str, output: &str, ok: bool) {
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        let clean = redact_and_sanitize(output);
        self.entries.push(TranscriptEntry {
            kind: EntryKind::ToolCall {
                name: format!("!{cmd}"),
                status: if ok {
                    ToolStatus::Done
                } else {
                    ToolStatus::Error
                },
                detail: None,
                diff: None,
            },
            text: if clean.trim().is_empty() {
                "(no output)".to_owned()
            } else {
                clean
            },
        });
    }

    fn cycle_mode(&mut self) {
        self.status.mode = match self.status.mode.as_str() {
            "smart" => "deep",
            "deep" => "plan",
            "plan" => "rush",
            _ => "smart",
        }
        .to_owned();
        let label = crate::chrome::mode_label(&self.status.mode);
        self.push_notice(&format!("Mode switched to {label}."), false);
    }

    fn complete_at_mention(&mut self) -> bool {
        if self.cursor > self.input.len() || !self.input.is_char_boundary(self.cursor) {
            return false;
        }
        let before = &self.input[..self.cursor];
        let Some(at_offset) = before.rfind('@') else {
            return false;
        };
        if at_offset > 0
            && let Some(ch) = before[..at_offset].chars().next_back()
            && !ch.is_whitespace()
        {
            return false;
        }
        let prefix = &before[at_offset + 1..];
        if prefix.contains(char::is_whitespace) {
            return false;
        }
        let matches: Vec<&str> = self
            .workspace_files
            .iter()
            .map(String::as_str)
            .filter(|p| p.starts_with(prefix))
            .collect();
        let Some(first) = matches.first().copied() else {
            return false;
        };
        let replacement = if matches.len() == 1 {
            first.to_owned()
        } else {
            let mut lcp = first.to_owned();
            for candidate in &matches[1..] {
                while !candidate.starts_with(&lcp) {
                    lcp.pop();
                }
            }
            if lcp.len() > prefix.len() {
                lcp
            } else {
                let preview: Vec<&str> = matches.iter().copied().take(6).collect();
                self.push_notice(&format!("Files: {}", preview.join(", ")), false);
                return false;
            }
        };
        let after = self.input[self.cursor..].to_owned();
        let mut next = String::with_capacity(at_offset + 1 + replacement.len() + after.len() + 1);
        next.push_str(&self.input[..at_offset + 1]);
        next.push_str(&replacement);
        let mut new_cursor = next.len();
        if matches.len() == 1 && !after.starts_with(' ') {
            next.push(' ');
            new_cursor += 1;
        }
        next.push_str(&after);
        self.input = next;
        self.cursor = new_cursor;
        true
    }

    /// The riffs the agent can run by name: `(name, description, came with the project)`.
    pub fn set_riffs(&mut self, riffs: Vec<(String, String, bool)>) {
        self.riffs = crate::riff_menu::RiffMenu::new(riffs);
    }

    /// Commands, then riffs, that start with what is typed, then those that contain it.
    pub fn matching_slash_commands(&self) -> Vec<(String, String)> {
        if !self.input.starts_with('/') || self.input.chars().any(char::is_whitespace) {
            return Vec::new();
        }
        let needle = self.input.to_ascii_lowercase();
        let built_in = TUI_SLASH_COMMANDS
            .iter()
            .map(|&(cmd, desc)| (cmd.to_owned(), desc.to_owned()));
        let riffs = self
            .riffs
            .entries()
            .iter()
            .filter(|(cmd, _)| !TUI_SLASH_COMMANDS.iter().any(|(own, _)| own == cmd))
            .cloned();
        let (mut starts, contains): (Vec<_>, Vec<_>) = built_in
            .chain(riffs)
            .filter(|(cmd, _)| cmd.contains(needle.trim_start_matches('/')))
            .partition(|(cmd, _)| cmd.starts_with(&needle));
        starts.extend(contains);
        starts
    }

    fn complete_slash_command(&mut self) -> bool {
        let matches = self.matching_slash_commands();
        let Some((cmd, _)) = matches.into_iter().next() else {
            return false;
        };
        let needs_space = self.riffs.has(&cmd)
            || matches!(
                cmd.as_str(),
                "/mode"
                    | "/theme"
                    | "/checklist"
                    | "/sandbox"
                    | "/handoff"
                    | "/ralph"
                    | "/critique"
                    | "/graph"
            );
        self.input = if needs_space { format!("{cmd} ") } else { cmd };
        self.cursor = self.input.len();
        true
    }

    fn record_input_history(&mut self, trimmed: &str) {
        if trimmed.is_empty() {
            return;
        }
        if self.input_history.last().map(String::as_str) != Some(trimmed) {
            self.input_history.push(trimmed.to_owned());
            if self.input_history.len() > 100 {
                let drop_count = self.input_history.len() - 100;
                self.input_history.drain(..drop_count);
            }
        }
        self.history_cursor = None;
        self.history_draft.clear();
    }

    fn history_up(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let next_idx = match self.history_cursor {
            None => {
                self.history_draft = self.input.clone();
                self.input_history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_cursor = Some(next_idx);
        self.input = self.input_history[next_idx].clone();
        self.cursor = self.input.len();
    }

    fn history_down(&mut self) {
        let Some(cur) = self.history_cursor else {
            return;
        };
        if cur + 1 < self.input_history.len() {
            let next_idx = cur + 1;
            self.history_cursor = Some(next_idx);
            self.input = self.input_history[next_idx].clone();
        } else {
            self.history_cursor = None;
            self.input = std::mem::take(&mut self.history_draft);
        }
        self.cursor = self.input.len();
    }

    /// Unplugged mode's meter line after a step, shown as the model reads it without its
    /// `[meter]` tag.
    pub fn push_meter(&mut self, line: &str) {
        let clean = redact_and_sanitize(line.strip_prefix("[meter]").unwrap_or(line).trim());
        if clean.is_empty() {
            return;
        }
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        self.entries.push(TranscriptEntry {
            kind: EntryKind::Meter,
            text: clean,
        });
    }

    pub fn push_notice(&mut self, text: &str, is_error: bool) {
        let clean = redact_and_sanitize(text);
        if clean.trim().is_empty() {
            return;
        }
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        self.entries.push(TranscriptEntry {
            kind: EntryKind::Notice { is_error },
            text: clean,
        });
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> UiAction {
        if key.kind != KeyEventKind::Press {
            return UiAction::None;
        }
        if self.modal.is_some() {
            return self.handle_modal_key(key);
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift_or_alt = key.modifiers.contains(KeyModifiers::SHIFT)
            || key.modifiers.contains(KeyModifiers::ALT);

        if ctrl {
            match key.code {
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    if self.status.running {
                        return UiAction::CancelTurn;
                    }
                    if !self.input.is_empty() {
                        self.input.clear();
                        self.cursor = 0;
                    } else {
                        self.push_notice("Enter /quit or press Ctrl-D to exit.", false);
                    }
                    return UiAction::None;
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if !self.status.running && self.input.is_empty() {
                        self.should_quit = true;
                        return UiAction::Quit;
                    }
                    return UiAction::None;
                }
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    self.input.clear();
                    self.cursor = 0;
                    return UiAction::None;
                }
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    self.show_steps = !self.show_steps;
                    return UiAction::None;
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.cursor = 0;
                    return UiAction::None;
                }
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    self.cursor = self.input.len();
                    return UiAction::None;
                }
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    self.entries.clear();
                    self.scroll_from_bottom = 0;
                    self.active_thinking_idx = None;
                    self.active_text_idx = None;
                    self.active_tools.clear();
                    return UiAction::None;
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    if self.checklist.is_some() {
                        if !self.show_checklist {
                            self.show_checklist = true;
                            self.focus = PaneFocus::Checklist;
                        } else {
                            self.focus = match self.focus {
                                PaneFocus::Agent => PaneFocus::Checklist,
                                PaneFocus::Checklist => PaneFocus::Agent,
                            };
                        }
                    } else {
                        self.push_notice(
                            "No QA checklist loaded. Run `/checklist load <FILE>` or pass `--checklist <FILE>`.",
                            false,
                        );
                    }
                    return UiAction::None;
                }
                _ => {}
            }
        }

        if self.focus == PaneFocus::Checklist && self.show_checklist && self.checklist.is_some() {
            return self.handle_checklist_key(key);
        }

        match key.code {
            KeyCode::PageUp => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(5);
                UiAction::None
            }
            KeyCode::PageDown => {
                self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(5);
                UiAction::None
            }
            KeyCode::Up => {
                if !self.status.running {
                    self.history_up();
                }
                UiAction::None
            }
            KeyCode::Down => {
                if !self.status.running {
                    self.history_down();
                }
                UiAction::None
            }
            KeyCode::Enter if shift_or_alt => {
                self.insert_char('\n');
                UiAction::None
            }
            KeyCode::Enter => {
                let raw = std::mem::take(&mut self.input);
                self.cursor = 0;
                if self.status.running {
                    let trimmed = raw.trim();
                    if trimmed == "/quit" {
                        self.should_quit = true;
                        return UiAction::Quit;
                    }
                    if trimmed.is_empty() {
                        return UiAction::None;
                    }
                    // A command waits for the turn to end; a message steers the running turn
                    // at its next step, and shows now where it was sent.
                    if trimmed.starts_with('/') || trimmed.starts_with('!') {
                        self.pending_submit = Some(raw);
                    } else {
                        self.record_input_history(trimmed);
                        self.entries.push(TranscriptEntry {
                            kind: EntryKind::User,
                            text: redact_and_sanitize(trimmed),
                        });
                        self.steer_outbox.push(trimmed.to_owned());
                        self.scroll_from_bottom = 0;
                    }
                    UiAction::None
                } else {
                    self.submit_text(raw)
                }
            }
            KeyCode::Backspace => {
                self.backspace();
                UiAction::None
            }
            KeyCode::Delete => {
                self.delete_at_cursor();
                UiAction::None
            }
            KeyCode::Left => {
                self.move_left();
                UiAction::None
            }
            KeyCode::Right => {
                self.move_right();
                UiAction::None
            }
            KeyCode::Home => {
                self.cursor = 0;
                UiAction::None
            }
            KeyCode::End => {
                self.cursor = self.input.len();
                UiAction::None
            }
            KeyCode::BackTab => {
                if !self.status.running {
                    self.cycle_mode();
                }
                UiAction::None
            }
            KeyCode::Tab => {
                if !self.status.running
                    && !self.complete_slash_command()
                    && !self.complete_at_mention()
                    && self.input.is_empty()
                    && self.show_checklist
                    && self.checklist.is_some()
                {
                    self.focus = PaneFocus::Checklist;
                }
                UiAction::None
            }
            KeyCode::Char(c) => {
                if !ctrl && !c.is_control() {
                    self.insert_char(c);
                }
                UiAction::None
            }
            _ => UiAction::None,
        }
    }

    fn handle_checklist_key(&mut self, key: KeyEvent) -> UiAction {
        let Some(cl) = &mut self.checklist else {
            self.focus = PaneFocus::Agent;
            return UiAction::None;
        };
        let len = cl.items.len();
        if self.checklist_selected >= len && len > 0 {
            self.checklist_selected = len - 1;
        }

        let set_selected_status =
            |cl: &mut Checklist, sel: usize, status: ChecklistStatus| -> UiAction {
                if let Some(id) = cl.items.get(sel).map(|it| it.id.clone())
                    && cl.set_status(&id, status, None).is_ok()
                {
                    return UiAction::SaveChecklist;
                }
                UiAction::None
            };

        match key.code {
            KeyCode::Esc | KeyCode::Tab => {
                self.focus = PaneFocus::Agent;
                UiAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if len > 0 {
                    self.checklist_selected = self.checklist_selected.saturating_sub(1);
                }
                UiAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 && self.checklist_selected + 1 < len {
                    self.checklist_selected += 1;
                }
                UiAction::None
            }
            KeyCode::Char(' ') => {
                let next = cl
                    .items
                    .get(self.checklist_selected)
                    .map(|it| it.status.cycle_next());
                if let Some(st) = next {
                    set_selected_status(cl, self.checklist_selected, st)
                } else {
                    UiAction::None
                }
            }
            KeyCode::Char('p') | KeyCode::Char('x') => {
                set_selected_status(cl, self.checklist_selected, ChecklistStatus::Pass)
            }
            KeyCode::Char('f') | KeyCode::Char('!') => {
                set_selected_status(cl, self.checklist_selected, ChecklistStatus::Fail)
            }
            KeyCode::Char('r') => {
                set_selected_status(cl, self.checklist_selected, ChecklistStatus::Running)
            }
            KeyCode::Char('-') => {
                set_selected_status(cl, self.checklist_selected, ChecklistStatus::Skip)
            }
            KeyCode::Char('0') => {
                set_selected_status(cl, self.checklist_selected, ChecklistStatus::Pending)
            }
            KeyCode::Enter => {
                let Some(item) = cl.items.get(self.checklist_selected).cloned() else {
                    return UiAction::None;
                };
                self.focus = PaneFocus::Agent;
                if self.status.running {
                    self.push_notice(
                        "Agent is currently busy; wait or press Ctrl-C before dispatching an item.",
                        false,
                    );
                    return UiAction::None;
                }
                let prompt = format!(
                    "Verify checklist item #{} ({}) using tools, then call `checklist_update` with the resulting status (`pass`, `fail`, or `skip`) and concise evidence.",
                    item.id, item.title
                );
                self.entries.push(TranscriptEntry {
                    kind: EntryKind::User,
                    text: redact_and_sanitize(&format!("[checklist #{}] {}", item.id, item.title)),
                });
                UiAction::SubmitPrompt(prompt)
            }
            _ => UiAction::None,
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) -> UiAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            self.modal = None;
            return UiAction::CancelTurn;
        }
        let Some(modal) = &mut self.modal else {
            return UiAction::None;
        };
        let len = modal.question.options.len();
        match key.code {
            KeyCode::Esc => {
                self.modal = None;
                UiAction::AnswerModal(Answer::Dismissed)
            }
            KeyCode::Up | KeyCode::Left | KeyCode::BackTab => {
                if len > 0 {
                    modal.selected = if modal.selected == 0 {
                        len - 1
                    } else {
                        modal.selected - 1
                    };
                }
                UiAction::None
            }
            KeyCode::Down | KeyCode::Right | KeyCode::Tab => {
                if len > 0 {
                    modal.selected = (modal.selected + 1) % len;
                }
                UiAction::None
            }
            KeyCode::Enter => {
                let value = modal
                    .question
                    .options
                    .get(modal.selected)
                    .cloned()
                    .unwrap_or_default();
                self.modal = None;
                if value.is_empty() {
                    UiAction::AnswerModal(Answer::Dismissed)
                } else {
                    UiAction::AnswerModal(Answer::Chose { value })
                }
            }
            KeyCode::Char(c) if modal.question.kind == QuestionKind::Permission => {
                let wanted = match c {
                    'y' | 'Y' => Some("allow"),
                    'n' | 'N' => Some("deny"),
                    _ => None,
                };
                if let Some(needle) = wanted
                    && let Some(choice) = modal
                        .question
                        .options
                        .iter()
                        .find(|o| o.to_ascii_lowercase().contains(needle))
                        .cloned()
                {
                    self.modal = None;
                    return UiAction::AnswerModal(Answer::Chose { value: choice });
                }
                if let Some(digit) = c.to_digit(10)
                    && let Some(idx) = digit.checked_sub(1)
                    && let Some(choice) = modal.question.options.get(idx as usize).cloned()
                {
                    self.modal = None;
                    return UiAction::AnswerModal(Answer::Chose { value: choice });
                }
                UiAction::None
            }
            KeyCode::Char(c) => {
                if let Some(digit) = c.to_digit(10)
                    && let Some(idx) = digit.checked_sub(1)
                    && let Some(choice) = modal.question.options.get(idx as usize).cloned()
                {
                    self.modal = None;
                    return UiAction::AnswerModal(Answer::Chose { value: choice });
                }
                UiAction::None
            }
            _ => UiAction::None,
        }
    }

    pub fn submit_text(&mut self, raw: String) -> UiAction {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return UiAction::None;
        }
        self.record_input_history(trimmed);
        if trimmed == "/quit" {
            self.should_quit = true;
            return UiAction::Quit;
        }
        if trimmed == "/help" {
            let mut help = String::from(
                "Commands: /help, /clear, /status, /cost, /mode [name], /pair, /brief, /thinking, /diff, /shortcuts, /theme [name], /checklist, /sandbox [start|run|stop], /sb <cmd>, /handoff [goal], /mcp [off|on <server>], /update, /rewind, !<cmd>, /quit | Keys: Enter send, Shift+Tab mode, Up/Down history, Tab complete, Ctrl-L clear, Ctrl-C cancel",
            );
            if let Some(riffs) = self.riffs.help_line() {
                help.push_str(" | ");
                help.push_str(&riffs);
            }
            self.push_notice(&help, false);
            return UiAction::None;
        }
        if trimmed == "/mcp" {
            return UiAction::Mcp(String::new());
        }
        if let Some(args) = trimmed.strip_prefix("/mcp ") {
            return UiAction::Mcp(args.trim().to_owned());
        }
        if trimmed == "/pair" || trimmed.starts_with("/pair ") {
            let arg = trimmed.strip_prefix("/pair").unwrap_or("").trim();
            let note = if arg.is_empty() {
                format!(
                    "Active model: {} (mode={}). Launch cross-provider SOTA pairing with `recode --pair opus+neon` (Opus 5.5 + Gemini 4 Neon) or `recode --pair neon+opus`.",
                    self.status.model, self.status.mode
                )
            } else {
                format!(
                    "SOTA pairing preset `{}` applies at launch: restart with `recode --pair {}` (or run `/pair` inside the Dashboard).",
                    sanitize_terminal_text(arg),
                    sanitize_terminal_text(arg)
                )
            };
            self.push_notice(&note, false);
            return UiAction::None;
        }
        if trimmed == "/brief" || trimmed.starts_with("/brief ") {
            let focus = trimmed.strip_prefix("/brief").unwrap_or("").trim();
            let scope_note = if focus.is_empty() {
                "the current working-tree diff".to_string()
            } else {
                focus.to_owned()
            };
            let prompt = format!(
                "Return a concise one-screen PR brief (`pr-brief` contract) for {scope_note}:\n1. `Verdict: READY | CHANGES REQUIRED | INSUFFICIENT EVIDENCE`\n2. `Scope`, `Confidence`, and `Risk` (with concrete reasons)\n3. `Findings:` prioritizing blocking bugs, security risks, or broken contracts with `file:line` references\n4. `Merge recommendation`"
            );
            self.entries.push(TranscriptEntry {
                kind: EntryKind::User,
                text: redact_and_sanitize(trimmed),
            });
            return UiAction::SubmitPrompt(prompt);
        }
        if trimmed == "/update" {
            self.push_notice(
                &format!(
                    "Installed: v{}. Check with `recode update --check`; install latest via `recode update` (or `brew upgrade recode`); mute a notice with `recode update --dismiss`.",
                    env!("CARGO_PKG_VERSION")
                ),
                false,
            );
            return UiAction::None;
        }
        if trimmed == "/clear" {
            self.entries.clear();
            self.scroll_from_bottom = 0;
            self.active_thinking_idx = None;
            self.active_text_idx = None;
            self.active_tools.clear();
            self.push_notice("Transcript cleared.", false);
            return UiAction::None;
        }
        if trimmed == "/status" || trimmed == "/cost" {
            let ctx = match (self.status.context_used, self.status.context_window) {
                (Some(used), Some(win)) => format!("{used}/{win} ctx"),
                _ => format!(
                    "in:{} out:{} tokens",
                    self.status.total_input_tokens, self.status.total_output_tokens
                ),
            };
            let take = if self.status.take_id.is_empty() {
                "unsaved".to_owned()
            } else {
                sanitize_terminal_text(&self.status.take_id)
            };
            self.push_notice(
                &format!(
                    "Session: mode={} | model={} | gate={} | {} | take={}",
                    self.status.mode, self.status.model, self.status.gate_mode, ctx, take
                ),
                false,
            );
            return UiAction::None;
        }
        if trimmed == "/mode" {
            self.push_notice(
                &format!(
                    "Active mode: {} (available: quick, standard, thorough, plan · cycle with Shift+Tab)",
                    crate::chrome::mode_label(&self.status.mode)
                ),
                false,
            );
            return UiAction::None;
        }
        if let Some(rest) = trimmed.strip_prefix("/mode ") {
            let wanted = rest.trim().to_ascii_lowercase();
            // Plain names map onto the stored ids; the old ids still work.
            let id = match wanted.as_str() {
                "quick" | "rush" => Some("rush"),
                "standard" | "smart" => Some("smart"),
                "thorough" | "deep" => Some("deep"),
                "plan" => Some("plan"),
                _ => None,
            };
            match id {
                Some(id) => {
                    self.status.mode = id.to_owned();
                    let label = crate::chrome::mode_label(id);
                    self.push_notice(&format!("Mode switched to {label}."), false);
                }
                None => {
                    self.push_notice(
                        &format!(
                            "Unknown mode `{}`. Choose quick, standard, thorough, or plan.",
                            sanitize_terminal_text(&wanted)
                        ),
                        true,
                    );
                }
            }
            return UiAction::None;
        }
        if trimmed == "/thinking" {
            self.status.show_thinking = !self.status.show_thinking;
            self.push_notice(
                if self.status.show_thinking {
                    "Thinking display enabled."
                } else {
                    "Thinking display hidden."
                },
                false,
            );
            return UiAction::None;
        }
        if trimmed == "/steps" {
            self.show_steps = !self.show_steps;
            return UiAction::None;
        }
        if trimmed == "/diff" {
            return UiAction::InlineShell("git status -sb && git diff --stat".to_owned());
        }
        if trimmed == "/shortcuts" {
            self.push_notice(
                "Shortcuts: Enter send · Shift+Enter newline · Up/Down history · Tab complete /cmd or @file · Shift+Tab cycle mode · !<cmd> shell · Ctrl-O show or fold steps · Ctrl-L clear · Ctrl-C cancel · Ctrl-D or /quit exit",
                false,
            );
            return UiAction::None;
        }
        if let Some(shell) = trimmed.strip_prefix('!') {
            let cmd = shell.trim();
            if cmd.is_empty() {
                self.push_notice(
                    "Usage: !<command> — runs a local shell command without contacting the model.",
                    true,
                );
                return UiAction::None;
            }
            return UiAction::InlineShell(cmd.to_owned());
        }
        if trimmed == "/rewind" {
            return UiAction::Rewind;
        }
        if trimmed == "/sandbox" {
            return UiAction::Sandbox(SandboxCommand::Status);
        }
        if trimmed == "/sandbox stop" || trimmed == "/sb stop" {
            return UiAction::Sandbox(SandboxCommand::Stop);
        }
        if trimmed == "/sandbox reset" || trimmed == "/sb reset" {
            return UiAction::Sandbox(SandboxCommand::Reset);
        }
        if trimmed == "/sandbox start" {
            return UiAction::Sandbox(SandboxCommand::Start {
                preset: None,
                network: false,
            });
        }
        if let Some(rest) = trimmed.strip_prefix("/sandbox start ") {
            let mut network = false;
            let mut preset = None;
            for tok in rest.split_whitespace() {
                if tok == "--net" || tok == "--network" {
                    network = true;
                } else if preset.is_none() {
                    preset = Some(tok.to_ascii_lowercase());
                }
            }
            return UiAction::Sandbox(SandboxCommand::Start { preset, network });
        }
        if let Some(cmd) = trimmed
            .strip_prefix("/sandbox run ")
            .or_else(|| trimmed.strip_prefix("/sb "))
        {
            let clean = cmd.trim();
            if clean.is_empty() {
                self.push_notice("Usage: /sb <command>", true);
                return UiAction::None;
            }
            return UiAction::Sandbox(SandboxCommand::Run(clean.to_owned()));
        }
        if trimmed == "/theme" || trimmed == "/themes" {
            let names: Vec<String> = self
                .available_themes
                .iter()
                .map(|t| {
                    if t.id == self.theme.id {
                        format!("*{}", t.id)
                    } else {
                        t.id.clone()
                    }
                })
                .collect();
            self.push_notice(
                &format!(
                    "Themes (* active): {} | Drop custom JSONs in ~/.config/recode/themes/ or .recode/themes/",
                    names.join(", ")
                ),
                false,
            );
            return UiAction::None;
        }
        if let Some(rest) = trimmed.strip_prefix("/theme ") {
            let wanted = rest.trim().to_ascii_lowercase();
            if let Some(found) = self
                .available_themes
                .iter()
                .find(|t| t.id == wanted)
                .cloned()
            {
                let name = found.name.clone();
                let id = found.id.clone();
                self.theme = found;
                self.push_notice(&format!("Switched theme to {name} ({id})."), false);
            } else {
                let ids: Vec<&str> = self
                    .available_themes
                    .iter()
                    .map(|t| t.id.as_str())
                    .collect();
                self.push_notice(
                    &format!(
                        "Unknown theme `{}`. Available: {}",
                        sanitize_terminal_text(&wanted),
                        ids.join(", ")
                    ),
                    true,
                );
            }
            return UiAction::None;
        }
        if trimmed == "/checklist" {
            if self.checklist.is_some() {
                self.show_checklist = !self.show_checklist;
                if !self.show_checklist {
                    self.focus = PaneFocus::Agent;
                }
                self.push_notice(
                    if self.show_checklist {
                        "Checklist pane shown (Ctrl-B focuses pane)."
                    } else {
                        "Checklist pane hidden."
                    },
                    false,
                );
            } else {
                self.push_notice(
                    "Usage: /checklist load <FILE> | /checklist pass|fail|run|skip|reset <ID> [evidence]",
                    false,
                );
            }
            return UiAction::None;
        }
        if let Some(rest) = trimmed.strip_prefix("/checklist ") {
            let arg = rest.trim();
            if let Some(path_str) = arg.strip_prefix("load ") {
                let p = path_str.trim();
                if p.is_empty() {
                    self.push_notice("Usage: /checklist load <FILE>", true);
                    return UiAction::None;
                }
                return UiAction::LoadChecklist(PathBuf::from(p));
            }
            let mut parts = arg.splitn(3, char::is_whitespace);
            if let (Some(verb), Some(id)) = (parts.next(), parts.next())
                && let Some(status) = ChecklistStatus::from_str_lossy(verb)
            {
                let evidence = parts
                    .next()
                    .map(redact_and_sanitize)
                    .filter(|s| !s.is_empty());
                if let Some(cl) = &mut self.checklist {
                    match cl.set_status(id, status, evidence) {
                        Ok(item) => {
                            if let Some(pos) = cl.items.iter().position(|it| it.id == item.id) {
                                self.checklist_selected = pos;
                            }
                            self.show_checklist = true;
                            self.push_notice(
                                &format!(
                                    "Checklist #{} -> {} ({})",
                                    item.id,
                                    item.status.as_str(),
                                    item.title
                                ),
                                false,
                            );
                            return UiAction::SaveChecklist;
                        }
                        Err(err) => {
                            self.push_notice(&err, true);
                            return UiAction::None;
                        }
                    }
                }
                self.push_notice(
                    "No QA checklist loaded. Run `/checklist load <FILE>` first.",
                    true,
                );
                return UiAction::None;
            }
            self.push_notice(
                "Usage: /checklist | /checklist load <FILE> | /checklist pass|fail|run|skip|reset <ID> [evidence]",
                true,
            );
            return UiAction::None;
        }
        if trimmed == "/handoff" {
            return UiAction::Handoff(None);
        }
        if let Some(rest) = trimmed.strip_prefix("/handoff ") {
            let goal = rest.trim();
            return UiAction::Handoff((!goal.is_empty()).then(|| goal.to_owned()));
        }
        if trimmed == "/ralph" {
            self.push_notice(
                "Usage: /ralph <goal> — drives iterative verification until checks pass.",
                true,
            );
            return UiAction::None;
        }
        if let Some(rest) = trimmed.strip_prefix("/ralph ") {
            let goal = rest.trim();
            if goal.is_empty() {
                self.push_notice("Usage: /ralph <goal>", true);
                return UiAction::None;
            }
            let prompt = format!(
                "Run an autonomous Ralph verification loop for this goal until all relevant builds, lints, and tests pass:\n{goal}\n\nIterate systematically: inspect, implement cleanly, run checks, fix every failure, and summarize verified results."
            );
            self.entries.push(TranscriptEntry {
                kind: EntryKind::User,
                text: redact_and_sanitize(trimmed),
            });
            return UiAction::SubmitPrompt(prompt);
        }
        if trimmed == "/critique" || trimmed.starts_with("/critique ") {
            let focus = trimmed.strip_prefix("/critique").unwrap_or("").trim();
            let focus_note = if focus.is_empty() {
                "the current UI and workspace".to_string()
            } else {
                focus.to_owned()
            };
            let prompt = format!(
                "Read DESIGN.md if present and critique {focus_note} for visual slop, hierarchy flaws, weak contrast, clutter, or fragile UX. Fix real defects cleanly and verify with checks."
            );
            self.entries.push(TranscriptEntry {
                kind: EntryKind::User,
                text: redact_and_sanitize(trimmed),
            });
            return UiAction::SubmitPrompt(prompt);
        }
        if trimmed == "/graph" || trimmed.starts_with("/graph ") {
            let q = trimmed.strip_prefix("/graph").unwrap_or("").trim();
            let prompt = if q.is_empty() {
                "Run the `code_graph` tool on the workspace and summarize key architectural hubs and dependencies concisely.".to_owned()
            } else {
                format!(
                    "Run `code_graph` with query `{q}` and summarize relevant modules and dependencies cleanly."
                )
            };
            self.entries.push(TranscriptEntry {
                kind: EntryKind::User,
                text: redact_and_sanitize(trimmed),
            });
            return UiAction::SubmitPrompt(prompt);
        }
        if let Some(word) = trimmed.strip_prefix('/')
            && !word.is_empty()
            && word.bytes().all(|b| b.is_ascii_alphabetic())
            && !self.riffs.has(trimmed)
        {
            self.push_notice(
                &format!(
                    "Unknown command `{}`. Enter /help for available commands.",
                    sanitize_terminal_text(trimmed)
                ),
                true,
            );
            return UiAction::None;
        }

        self.active_thinking_idx = None;
        self.active_text_idx = None;
        self.scroll_from_bottom = 0;
        self.entries.push(TranscriptEntry {
            kind: EntryKind::User,
            text: redact_and_sanitize(trimmed),
        });
        UiAction::SubmitPrompt(trimmed.to_owned())
    }

    pub fn on_thinking_delta(&mut self, delta: &str) {
        let clean = redact_and_sanitize(delta);
        if clean.is_empty() {
            return;
        }
        self.active_text_idx = None;
        if let Some(idx) = self.active_thinking_idx
            && let Some(entry) = self.entries.get_mut(idx)
        {
            entry.text.push_str(&clean);
            return;
        }
        self.entries.push(TranscriptEntry {
            kind: EntryKind::Thinking,
            text: clean,
        });
        self.active_thinking_idx = Some(self.entries.len() - 1);
    }

    pub fn on_text_delta(&mut self, delta: &str) {
        let clean = redact_and_sanitize(delta);
        if clean.is_empty() {
            return;
        }
        self.active_thinking_idx = None;
        if let Some(idx) = self.active_text_idx
            && let Some(entry) = self.entries.get_mut(idx)
        {
            entry.text.push_str(&clean);
            return;
        }
        self.entries.push(TranscriptEntry {
            kind: EntryKind::Assistant,
            text: clean,
        });
        self.active_text_idx = Some(self.entries.len() - 1);
    }

    pub fn on_assistant_message(&mut self, message: &Message) {
        let had_streamed = self.active_thinking_idx.is_some() || self.active_text_idx.is_some();
        if !had_streamed {
            for block in &message.blocks {
                match block {
                    Block::Thinking { text } => self.on_thinking_delta(text),
                    Block::Text { text } => self.on_text_delta(text),
                    _ => {}
                }
            }
        }
        self.active_thinking_idx = None;
        self.active_text_idx = None;
    }

    pub fn on_tool_started(&mut self, call: &ToolCall) {
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        let name = sanitize_terminal_text(&call.name);
        let detail = tool_detail(call);
        let idx = self.entries.len();
        self.entries.push(TranscriptEntry {
            kind: EntryKind::ToolCall {
                name,
                status: ToolStatus::Running,
                detail,
                diff: None,
            },
            text: String::new(),
        });
        self.active_tools.insert(call.id.clone(), idx);
    }

    pub fn on_tool_finished(&mut self, call: &ToolCall, output: &ToolOutput, duration_ms: u64) {
        let new_status = if output.is_error {
            ToolStatus::Error
        } else {
            ToolStatus::Done
        };
        let diff = match &output.display {
            Some(Display::Diff {
                path,
                unified,
                added,
                removed,
            }) => {
                let mut lines: Vec<String> = unified
                    .lines()
                    .take(MAX_DIFF_LINES)
                    .map(redact_and_sanitize)
                    .collect();
                if unified.lines().count() > MAX_DIFF_LINES {
                    lines.push("[diff truncated]".to_owned());
                }
                Some(DiffView {
                    path: redact_and_sanitize(path),
                    lines,
                    added: *added,
                    removed: *removed,
                })
            }
            _ => None,
        };
        let summary = redact_and_sanitize(output.text().trim());
        let first_line = summary.lines().next().unwrap_or("").to_owned();
        let summary_line = match &output.display {
            Some(Display::Command {
                exit_code,
                timed_out,
                ..
            }) => command_summary(&summary, *exit_code, *timed_out),
            _ if first_line.is_empty() => format!("{duration_ms}ms"),
            _ => first_line,
        };

        if let Some(&idx) = self.active_tools.get(&call.id)
            && let Some(entry) = self.entries.get_mut(idx)
        {
            if let EntryKind::ToolCall {
                status,
                diff: slot_diff,
                ..
            } = &mut entry.kind
            {
                *status = new_status;
                *slot_diff = diff;
            }
            entry.text = summary_line;
            return;
        }

        let name = sanitize_terminal_text(&call.name);
        self.entries.push(TranscriptEntry {
            kind: EntryKind::ToolCall {
                name,
                status: new_status,
                detail: tool_detail(call),
                diff,
            },
            text: summary_line,
        });
    }

    pub fn on_model_completed(&mut self, usage: Usage, context_window: Option<u64>) {
        if let Some(input) = usage.input {
            self.status.total_input_tokens = self.status.total_input_tokens.saturating_add(input);
        }
        if let Some(output) = usage.output {
            self.status.total_output_tokens =
                self.status.total_output_tokens.saturating_add(output);
        }
        let mut observed = false;
        let mut used = 0u64;
        for v in [usage.input, usage.cache_read, usage.cache_write]
            .into_iter()
            .flatten()
        {
            observed = true;
            used = used.saturating_add(v);
        }
        if observed {
            self.status.context_used = Some(used);
        }
        if let Some(win) = context_window.filter(|w| *w > 0) {
            self.status.context_window = Some(win);
        }
    }

    pub fn on_bounced(&mut self, before: Option<u64>, after: Option<u64>) {
        let msg = match (before, after) {
            (Some(b), Some(a)) => {
                format!("Context compacted automatically ({b} -> {a} tokens).")
            }
            _ => "Context compacted automatically.".to_owned(),
        };
        self.push_notice(&msg, false);
    }

    pub fn open_modal(&mut self, question: Question) {
        self.modal = Some(ModalPrompt {
            question,
            selected: 0,
        });
    }

    /// Mark a turn as running and start its clock.
    pub fn begin_turn(&mut self) {
        self.status.running = true;
        self.turn_started = Some(Instant::now());
    }

    /// How long the running turn has taken so far; `None` when no turn is running.
    pub fn turn_elapsed(&self) -> Option<Duration> {
        self.turn_started.map(|started| started.elapsed())
    }

    /// Whether anything besides notices is in the transcript yet.
    pub fn has_conversation(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| !matches!(entry.kind, EntryKind::Notice { .. }))
    }

    /// Messages typed during the turn that the agent has not taken yet.
    pub fn take_steering(&mut self) -> Vec<String> {
        std::mem::take(&mut self.steer_outbox)
    }

    /// Put back messages the turn ended without taking, ahead of any typed since.
    pub fn return_steering(&mut self, mut undelivered: Vec<String>) {
        undelivered.append(&mut self.steer_outbox);
        self.steer_outbox = undelivered;
    }

    pub fn finish_turn(&mut self) -> Option<UiAction> {
        self.status.running = false;
        self.turn_started = None;
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        // Messages the turn ended before taking start the next turn. They are on screen already.
        let undelivered = self.take_steering();
        if !undelivered.is_empty() {
            if let Some(command) = self.pending_submit.take() {
                self.push_notice(
                    &format!(
                        "Not run, because a message was still waiting: {}",
                        redact_and_sanitize(command.trim())
                    ),
                    false,
                );
            }
            return Some(UiAction::SubmitPrompt(undelivered.join("\n\n")));
        }
        self.pending_submit
            .take()
            .map(|pending| self.submit_text(pending))
            .filter(|action| !matches!(action, UiAction::None))
    }

    fn insert_char(&mut self, ch: char) {
        if self.cursor > self.input.len() || !self.input.is_char_boundary(self.cursor) {
            self.cursor = self.input.len();
        }
        self.input.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    fn backspace(&mut self) {
        if self.cursor == 0 || self.input.is_empty() {
            return;
        }
        let mut prev = self.cursor.saturating_sub(1);
        while prev > 0 && !self.input.is_char_boundary(prev) {
            prev -= 1;
        }
        self.input.drain(prev..self.cursor);
        self.cursor = prev;
    }

    fn delete_at_cursor(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let mut next = self.cursor + 1;
        while next < self.input.len() && !self.input.is_char_boundary(next) {
            next += 1;
        }
        self.input.drain(self.cursor..next);
    }

    fn move_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut prev = self.cursor.saturating_sub(1);
        while prev > 0 && !self.input.is_char_boundary(prev) {
            prev -= 1;
        }
        self.cursor = prev;
    }

    fn move_right(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let mut next = self.cursor + 1;
        while next < self.input.len() && !self.input.is_char_boundary(next) {
            next += 1;
        }
        self.cursor = next;
    }
}

fn tool_detail(call: &ToolCall) -> Option<String> {
    if call.name == "execute_command" || call.name == "vm_exec" {
        return call
            .input
            .get("command")
            .and_then(|v| v.as_str())
            .map(redact_and_sanitize)
            .map(|s| s.chars().take(80).collect());
    }
    if let Some(path) = call.input.get("path").and_then(|v| v.as_str()) {
        return Some(redact_and_sanitize(path));
    }
    if let Some(from) = call.input.get("from").and_then(|v| v.as_str())
        && let Some(to) = call.input.get("to").and_then(|v| v.as_str())
    {
        return Some(redact_and_sanitize(&format!("{from} -> {to}")));
    }
    None
}

/// A finished command in one line: how it ended, then the last line it printed. The exit code
/// comes from the tool, never from the text; one that was not observed is said to be unknown.
fn command_summary(text: &str, exit_code: Option<i32>, timed_out: bool) -> String {
    let status = match (exit_code, timed_out) {
        (_, true) => "timed out".to_owned(),
        (Some(code), false) => format!("exit {code}"),
        (None, false) => "exit code unknown".to_owned(),
    };
    match last_stdout_line(text) {
        Some(line) => format!("{status} · {line}"),
        None => status,
    }
}

/// The last non-empty line between the command output's `--- stdout ---` and `--- stderr ---`.
fn last_stdout_line(text: &str) -> Option<&str> {
    let (_, after) = text.split_once("--- stdout ---")?;
    let stdout = after
        .split_once("--- stderr ---")
        .map_or(after, |(out, _)| out);
    stdout.lines().map(str::trim).rfind(|line| !line.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_status() -> StatusInfo {
        StatusInfo {
            model: "claude-sonnet-5-5".into(),
            provider: "anthropic".into(),
            mode: "smart".into(),
            gate_mode: "ask".into(),
            take_id: "tk_01".into(),
            context_used: None,
            context_window: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            running: false,
            show_thinking: false,
            spinner_tick: 0,
            project: None,
            booth: None,
            network: None,
            unplugged: false,
        }
    }

    #[test]
    fn startup_notices_are_not_a_conversation() {
        let state = AppState::new(test_status(), vec!["[saved conversation: tk_01]".into()]);
        assert!(!state.has_conversation());
    }

    #[test]
    fn a_submitted_prompt_starts_the_conversation() {
        let mut state = AppState::new(test_status(), vec!["[notice]".into()]);
        let _ = state.submit_text("hello".into());
        assert!(state.has_conversation());
    }

    fn type_and_enter(state: &mut AppState, text: &str) {
        for ch in text.chars() {
            state.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    #[test]
    fn a_message_typed_while_the_agent_works_steers_it_and_shows_at_once() {
        let mut state = AppState::new(test_status(), Vec::new());
        state.begin_turn();
        type_and_enter(&mut state, "use tabs, not spaces");
        assert_eq!(state.input, "");
        assert!(matches!(
            state.entries.last(),
            Some(TranscriptEntry { kind: EntryKind::User, text }) if text == "use tabs, not spaces"
        ));
        assert_eq!(
            state.take_steering(),
            vec!["use tabs, not spaces".to_owned()]
        );
        assert!(state.take_steering().is_empty());
        // Taken by the turn: nothing is left for the next one.
        assert_eq!(state.finish_turn(), None);
    }

    #[test]
    fn a_message_the_turn_did_not_take_starts_the_next_turn_without_showing_twice() {
        let mut state = AppState::new(test_status(), Vec::new());
        state.begin_turn();
        type_and_enter(&mut state, "first");
        let typed = state.take_steering();
        type_and_enter(&mut state, "second");
        state.return_steering(typed);
        let shown = state.entries.len();
        assert_eq!(
            state.finish_turn(),
            Some(UiAction::SubmitPrompt("first\n\nsecond".into()))
        );
        assert_eq!(state.entries.len(), shown);
    }

    #[test]
    fn a_command_typed_while_the_agent_works_waits_for_the_turn_to_end() {
        let mut state = AppState::new(test_status(), Vec::new());
        state.begin_turn();
        type_and_enter(&mut state, "/diff");
        assert!(state.take_steering().is_empty());
        assert_eq!(
            state.finish_turn(),
            Some(UiAction::InlineShell(
                "git status -sb && git diff --stat".into()
            ))
        );
    }

    #[test]
    fn begin_turn_starts_the_clock_and_finish_turn_stops_it() {
        let mut state = AppState::new(test_status(), Vec::new());
        state.begin_turn();
        assert!(state.status.running);
        assert!(state.turn_elapsed().is_some());
        let _ = state.finish_turn();
        assert!(state.turn_elapsed().is_none());
    }

    #[test]
    fn display_path_shortens_only_the_home_folder() {
        use std::path::Path;
        let home = Some(Path::new("/Users/a"));
        assert_eq!(display_path(Path::new("/Users/a/x"), home), "~/x");
        assert_eq!(display_path(Path::new("/Users/a"), home), "~");
        assert_eq!(display_path(Path::new("/Users/ab"), home), "/Users/ab");
        assert_eq!(display_path(Path::new("/opt/x"), home), "/opt/x");
        assert_eq!(display_path(Path::new("/opt/x"), None), "/opt/x");
    }

    #[test]
    fn theme_slash_command_lists_and_switches_active_theme() {
        let mut state = AppState::new(test_status(), Vec::new());
        assert_eq!(state.theme.id, "prism");

        assert_eq!(state.submit_text("/themes".into()), UiAction::None);
        assert!(state.entries.last().unwrap().text.contains("*prism"));

        assert_eq!(state.submit_text("/theme amber-crt".into()), UiAction::None);
        assert_eq!(state.theme.id, "amber-crt");
        assert!(state.entries.last().unwrap().text.contains("Amber CRT"));

        assert_eq!(state.submit_text("/theme missing".into()), UiAction::None);
        assert_eq!(state.theme.id, "amber-crt");
    }

    #[test]
    fn sandbox_slash_commands_parse_start_run_reset_stop() {
        let mut state = AppState::new(test_status(), Vec::new());
        assert_eq!(
            state.submit_text("/sandbox".into()),
            UiAction::Sandbox(SandboxCommand::Status)
        );
        assert_eq!(
            state.submit_text("/sandbox start full --net".into()),
            UiAction::Sandbox(SandboxCommand::Start {
                preset: Some("full".into()),
                network: true
            })
        );
        assert_eq!(
            state.submit_text("/sb ls -la".into()),
            UiAction::Sandbox(SandboxCommand::Run("ls -la".into()))
        );
        assert_eq!(
            state.submit_text("/sandbox reset".into()),
            UiAction::Sandbox(SandboxCommand::Reset)
        );
        assert_eq!(
            state.submit_text("/sandbox stop".into()),
            UiAction::Sandbox(SandboxCommand::Stop)
        );
    }

    #[test]
    fn shift_tab_tab_bang_and_rewind_parity() {
        let mut state = AppState::new(test_status(), Vec::new());
        state.set_workspace_files(vec![
            "src/main.rs".into(),
            "src/lib.rs".into(),
            "Cargo.toml".into(),
        ]);

        assert_eq!(state.status.mode, "smart");
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
            UiAction::None
        );
        assert_eq!(state.status.mode, "deep");
        state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(state.status.mode, "plan");
        state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(state.status.mode, "rush");
        state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(state.status.mode, "smart");

        state.input = "Inspect @Cargo".into();
        state.cursor = state.input.len();
        state.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(state.input, "Inspect @Cargo.toml ");

        assert_eq!(
            state.submit_text("!git status -s".into()),
            UiAction::InlineShell("git status -s".into())
        );
        assert_eq!(state.submit_text("/rewind".into()), UiAction::Rewind);
    }

    #[test]
    fn prompt_history_slash_commands_and_ctrl_l_work() {
        let mut state = AppState::new(test_status(), Vec::new());

        // History navigation preserves unsent draft
        assert_eq!(
            state.submit_text("Explain crate layout".into()),
            UiAction::SubmitPrompt("Explain crate layout".into())
        );
        assert_eq!(
            state.submit_text("Fix flaky test".into()),
            UiAction::SubmitPrompt("Fix flaky test".into())
        );
        state.input = "draft".into();
        state.cursor = state.input.len();
        state.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(state.input, "Fix flaky test");
        state.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(state.input, "Explain crate layout");
        state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(state.input, "Fix flaky test");
        state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(state.input, "draft");

        // Slash command Tab completion
        state.input = "/shor".into();
        state.cursor = state.input.len();
        state.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(state.input, "/shortcuts");

        // New everyday slash commands
        assert_eq!(state.submit_text("/status".into()), UiAction::None);
        assert!(state.entries.last().unwrap().text.contains("mode=smart"));
        assert_eq!(state.submit_text("/mode plan".into()), UiAction::None);
        assert_eq!(state.status.mode, "plan");
        // Plain mode names map onto the stored ids; the old ids still work.
        assert_eq!(state.submit_text("/mode thorough".into()), UiAction::None);
        assert_eq!(state.status.mode, "deep");
        assert!(
            state
                .entries
                .last()
                .unwrap()
                .text
                .contains("Mode switched to Thorough.")
        );
        assert_eq!(state.submit_text("/mode rush".into()), UiAction::None);
        assert_eq!(state.status.mode, "rush");
        assert!(state.entries.last().unwrap().text.contains("Quick"));
        assert_eq!(state.submit_text("/mode plan".into()), UiAction::None);
        assert!(!state.status.show_thinking);
        assert_eq!(state.submit_text("/thinking".into()), UiAction::None);
        assert!(state.status.show_thinking);
        assert_eq!(
            state.submit_text("/diff".into()),
            UiAction::InlineShell("git status -sb && git diff --stat".into())
        );

        // Ctrl-L & /clear empty transcript cleanly
        assert!(!state.entries.is_empty());
        state.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL));
        assert!(state.entries.is_empty());
        state.push_notice("hello", false);
        assert_eq!(state.submit_text("/clear".into()), UiAction::None);
        assert_eq!(state.entries.last().unwrap().text, "Transcript cleared.");

        // Unicode spinner cycling and /ralph, /critique, /graph commands
        assert_eq!(state.spinner_frame(), "⠋");
        state.tick_spinner();
        assert_eq!(state.spinner_frame(), "⠙");
        assert!(
            matches!(state.submit_text("/ralph fix warnings".into()), UiAction::SubmitPrompt(p) if p.contains("Ralph verification loop"))
        );
        assert!(
            matches!(state.submit_text("/critique header".into()), UiAction::SubmitPrompt(p) if p.contains("DESIGN.md"))
        );
        assert!(
            matches!(state.submit_text("/graph auth".into()), UiAction::SubmitPrompt(p) if p.contains("code_graph"))
        );
        assert_eq!(state.submit_text("/pair".into()), UiAction::None);
        assert!(
            state
                .entries
                .last()
                .unwrap()
                .text
                .contains("recode --pair opus+neon")
        );
        assert!(
            matches!(state.submit_text("/brief src/lib.rs".into()), UiAction::SubmitPrompt(p) if p.contains("Verdict: READY"))
        );
        assert_eq!(state.submit_text("/update".into()), UiAction::None);
        assert!(
            state
                .entries
                .last()
                .unwrap()
                .text
                .contains("recode update --check")
        );
    }
}
