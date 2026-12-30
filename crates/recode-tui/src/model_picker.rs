//! Interactive `/model`, `/resume`, `/effort`, `/until`, `/web`, and built-in slash prompt
//! templates for `AppState`.

use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crate::state::{AppState, EntryKind, ModalPrompt, PaneFocus, TranscriptEntry, UiAction};
use crate::{RewindRequest, RewindTo, TuiModelOption, TuiRewindPoint, TuiTakeOption, TuiUntilSpec};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use recode_agent::turn_undo::HoldError;
use recode_core::{Block, Effort, Message, Question, QuestionKind, Role};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LocalPicker {
    Model,
    Effort,
    Resume(Vec<TuiTakeOption>),
    Rewind(Vec<TuiRewindPoint>),
}

pub(crate) const TUI_SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/help", "List commands & keybindings"),
    ("/model", "Pick or switch active model & provider (Ctrl-P)"),
    ("/models", "Pick or switch active model & provider (Ctrl-P)"),
    (
        "/copy",
        "Copy latest code block or reply (/copy [code|reply], Ctrl-Y)",
    ),
    ("/resume", "Pick or resume a saved project conversation"),
    ("/effort", "Pick or set reasoning effort (auto|low..max)"),
    (
        "/access",
        "What the agent may do without asking (ask | project | full | network on|off)",
    ),
    ("/perm", "The same as /access"),
    (
        "/until",
        "Keep rolling until check passes (/until <cmd> | off)",
    ),
    (
        "/web",
        "Open active conversation live in Web / Desktop Studio",
    ),
    (
        "/undo",
        "Revert latest turn's file & App DB changes (/undo [list])",
    ),
    ("/redo", "Re-apply most recently undone turn"),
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
    ("/rewind", "Go back to before one of your messages"),
    ("/quit", "Exit Recode TUI"),
];

const EFFORT_CHOICES: &[(Option<Effort>, &str)] = &[
    (None, "auto — use connection default"),
    (Some(Effort::None), "none — disable extended thinking"),
    (Some(Effort::Minimal), "minimal — minimal reasoning budget"),
    (Some(Effort::Low), "low — fastest responses"),
    (Some(Effort::Medium), "medium — balanced everyday coding"),
    (Some(Effort::High), "high — deeper multi-file reasoning"),
    (
        Some(Effort::Xhigh),
        "xhigh — thorough architectural reasoning",
    ),
    (Some(Effort::Max), "max — maximum reasoning budget"),
];

pub(crate) fn effort_label(effort: Option<Effort>) -> &'static str {
    match effort {
        None => "auto",
        Some(Effort::None) => "none",
        Some(Effort::Minimal) => "minimal",
        Some(Effort::Low) => "low",
        Some(Effort::Medium) => "medium",
        Some(Effort::High) => "high",
        Some(Effort::Xhigh) => "xhigh",
        Some(Effort::Max) => "max",
    }
}

fn parse_effort_arg(raw: &str) -> Result<Option<Effort>, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" | "default" => Ok(None),
        "none" | "off" => Ok(Some(Effort::None)),
        "min" | "minimal" => Ok(Some(Effort::Minimal)),
        "low" => Ok(Some(Effort::Low)),
        "med" | "medium" => Ok(Some(Effort::Medium)),
        "high" => Ok(Some(Effort::High)),
        "xhigh" | "extra-high" | "extra_high" => Ok(Some(Effort::Xhigh)),
        "max" => Ok(Some(Effort::Max)),
        other => Err(format!(
            "Unknown effort `{other}` — choose auto, none, minimal, low, medium, high, xhigh, or max."
        )),
    }
}

fn parse_until_arg(raw: &str) -> Result<Option<TuiUntilSpec>, String> {
    let trimmed = raw.trim();
    if matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "off" | "stop" | "none" | "clear"
    ) {
        return Ok(None);
    }
    let mut lock_tests = false;
    let mut sandboxed = false;
    let mut minutes = 120u64;
    let mut cmd_tokens = Vec::new();
    let mut iter = trimmed.split_whitespace();
    while let Some(tok) = iter.next() {
        match tok {
            "--lock-tests" => lock_tests = true,
            "--sandboxed" | "--until-sandboxed" => sandboxed = true,
            "--minutes" | "--until-minutes" => {
                let Some(val) = iter.next() else {
                    return Err(
                        "`--minutes` expects a positive integer (e.g. `--minutes 45`)".into(),
                    );
                };
                let parsed: u64 = val
                    .parse()
                    .map_err(|_| format!("invalid `--minutes` value `{val}`"))?;
                if parsed == 0 || parsed > 1440 {
                    return Err("`--minutes` must be between 1 and 1440".into());
                }
                minutes = parsed;
            }
            _ => cmd_tokens.push(tok),
        }
    }
    let command = cmd_tokens.join(" ");
    if command.is_empty() {
        return Err(
            "Usage: `/until <check-command> [--lock-tests] [--sandboxed] [--minutes N]` or `/until off`"
                .into(),
        );
    }
    Ok(Some(TuiUntilSpec {
        command,
        minutes,
        lock_tests,
        sandboxed,
    }))
}

impl AppState {
    pub fn set_available_models(&mut self, models: Vec<TuiModelOption>) {
        self.available_models = models;
    }

    pub fn is_model_picker_open(&self) -> bool {
        matches!(self.local_picker, Some(LocalPicker::Model)) && self.modal.is_some()
    }

    pub(crate) fn local_picker_title(&self) -> Option<&'static str> {
        self.modal.as_ref()?;
        match self.local_picker {
            Some(LocalPicker::Model) => Some(" Switch model "),
            Some(LocalPicker::Effort) => Some(" Reasoning effort "),
            Some(LocalPicker::Resume(_)) => Some(" Resume conversation "),
            Some(LocalPicker::Rewind(_)) => Some(" Go back "),
            None => None,
        }
    }

    pub fn apply_switched_model(&mut self, provider: &str, model: &str) {
        self.status.provider = provider.to_owned();
        self.status.model = model.to_owned();
        if !self
            .available_models
            .iter()
            .any(|m| m.provider == provider && m.model == model)
        {
            self.available_models.push(TuiModelOption {
                provider: provider.to_owned(),
                model: model.to_owned(),
                label: format!("{provider} / {model}"),
            });
        }
        self.push_notice(
            &format!(
                "Switched active model to {} / {}.",
                sanitize_terminal_text(provider),
                sanitize_terminal_text(model)
            ),
            false,
        );
    }

    pub fn apply_effort(&mut self, effort: Option<Effort>) {
        self.current_effort = effort;
        self.push_notice(
            &format!("Reasoning effort set to {}.", effort_label(effort)),
            false,
        );
    }

    pub fn apply_until(&mut self, spec: Option<TuiUntilSpec>) {
        self.current_until = spec.clone();
        match spec {
            Some(s) => {
                let mut guards = Vec::new();
                if s.lock_tests {
                    guards.push("lock-tests");
                }
                if s.sandboxed {
                    guards.push("sandboxed");
                }
                let guard_note = if guards.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", guards.join(", "))
                };
                self.push_notice(
                    &format!(
                        "Keep rolling enabled: `{}` ({}m limit){guard_note}. Disable anytime with `/until off`.",
                        sanitize_terminal_text(&s.command),
                        s.minutes
                    ),
                    false,
                );
            }
            None => {
                self.push_notice("Keep rolling disabled.", false);
            }
        }
    }

    pub fn open_resume_picker(&mut self, takes: Vec<TuiTakeOption>) {
        if takes.is_empty() {
            self.push_notice("No saved conversations found for this project yet.", false);
            return;
        }
        let mut selected = 0usize;
        let options: Vec<String> = takes
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let active = t.id == self.status.take_id;
                if active {
                    selected = idx;
                }
                let tag = if active { " · active" } else { "" };
                format!(
                    "{}  ({} msgs · {} · {}){tag}",
                    t.title, t.message_count, t.model, t.id
                )
            })
            .collect();
        self.modal = Some(ModalPrompt {
            question: Question {
                kind: QuestionKind::Choice,
                title: "Resume saved project conversation".to_owned(),
                detail: Some(
                    "Use Up/Down (or 1-9) and Enter to load a conversation, or Esc to cancel."
                        .to_owned(),
                ),
                options,
                allow_other: false,
            },
            selected,
        });
        self.local_picker = Some(LocalPicker::Resume(takes));
    }

    pub fn apply_resumed_take(&mut self, take_id: &str, messages: &[Message]) {
        let rendered = self.show_conversation(take_id, messages);
        self.push_notice(
            &format!(
                "Resumed conversation {} ({rendered} messages loaded).",
                sanitize_terminal_text(take_id)
            ),
            false,
        );
    }

    /// Replace the transcript with a saved conversation. Returns how many messages it shows.
    pub(crate) fn show_conversation(&mut self, take_id: &str, messages: &[Message]) -> usize {
        self.entries.clear();
        self.scroll_from_bottom = 0;
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        self.status.take_id = take_id.to_owned();
        let mut rendered = 0usize;
        for msg in messages {
            if !msg.meta.kind.is_written_by_person() && msg.role == Role::User {
                continue;
            }
            let mut buf = String::new();
            for block in &msg.blocks {
                if let Block::Text { text } = block
                    && !text.trim().is_empty()
                {
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(text);
                }
            }
            if buf.trim().is_empty() {
                continue;
            }
            let kind = match msg.role {
                Role::User => EntryKind::User,
                Role::Assistant => EntryKind::Assistant,
                Role::System => EntryKind::Notice { is_error: false },
            };
            self.entries.push(TranscriptEntry {
                kind,
                text: redact_and_sanitize(&buf),
            });
            rendered += 1;
        }
        rendered
    }

    pub(crate) fn handle_local_picker_modal_key(&mut self, key: KeyEvent) -> UiAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if (ctrl
            && matches!(
                key.code,
                KeyCode::Char('c') | KeyCode::Char('C') | KeyCode::Char('p') | KeyCode::Char('P')
            ))
            || matches!(key.code, KeyCode::Esc)
        {
            self.modal = None;
            self.local_picker = None;
            return UiAction::None;
        }
        let Some(modal) = &mut self.modal else {
            self.local_picker = None;
            return UiAction::None;
        };
        let len = modal.question.options.len();
        match key.code {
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
                let idx = modal.selected;
                self.finish_local_picker_choice(idx)
            }
            KeyCode::Char('c' | 'C')
                if matches!(self.local_picker, Some(LocalPicker::Rewind(_))) =>
            {
                let idx = modal.selected;
                match self.finish_local_picker_choice(idx) {
                    UiAction::Rewind(both) => UiAction::Rewind(RewindRequest {
                        files: false,
                        ..both
                    }),
                    other => other,
                }
            }
            KeyCode::Char(c) => {
                if let Some(digit) = c.to_digit(10)
                    && let Some(idx) = digit.checked_sub(1)
                    && (idx as usize) < len
                {
                    return self.finish_local_picker_choice(idx as usize);
                }
                UiAction::None
            }
            _ => UiAction::None,
        }
    }

    fn finish_local_picker_choice(&mut self, idx: usize) -> UiAction {
        self.modal = None;
        let Some(kind) = self.local_picker.take() else {
            return UiAction::None;
        };
        match kind {
            LocalPicker::Model => self
                .available_models
                .get(idx)
                .map(|opt| UiAction::SwitchModel(format!("{}/{}", opt.provider, opt.model)))
                .unwrap_or(UiAction::None),
            LocalPicker::Effort => EFFORT_CHOICES
                .get(idx)
                .map(|(eff, _)| UiAction::SetEffort(*eff))
                .unwrap_or(UiAction::None),
            LocalPicker::Resume(takes) => takes
                .get(idx)
                .map(|t| UiAction::ResumeTake(t.id.clone()))
                .unwrap_or(UiAction::None),
            LocalPicker::Rewind(points) => points
                .get(idx)
                .map(|point| {
                    UiAction::Rewind(RewindRequest {
                        to: RewindTo::Message(point.message.clone()),
                        files: true,
                    })
                })
                .unwrap_or(UiAction::None),
        }
    }

    pub(crate) fn try_handle_model_or_template_slash(&mut self, trimmed: &str) -> Option<UiAction> {
        for prefix in ["/models", "/model", "/provider"] {
            if trimmed == prefix
                || trimmed
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
            {
                let arg = trimmed.strip_prefix(prefix).unwrap_or("").trim();
                return Some(self.handle_model_slash(arg));
            }
        }

        if trimmed == "/resume" || trimmed.starts_with("/resume ") {
            if self.status.running {
                self.push_notice(
                    "Wait for the active turn to finish before switching conversations.",
                    true,
                );
                return Some(UiAction::None);
            }
            let arg = trimmed.strip_prefix("/resume").unwrap_or("").trim();
            return Some(if arg.is_empty() {
                UiAction::OpenResumePicker
            } else {
                UiAction::ResumeTake(arg.to_owned())
            });
        }

        if trimmed == "/rewind" || trimmed.starts_with("/rewind ") {
            return Some(self.rewind_slash(&trimmed["/rewind".len()..]));
        }

        for name in ["/access", "/perm"] {
            if let Some(rest) = trimmed.strip_prefix(name)
                && (rest.is_empty() || rest.starts_with(' '))
            {
                return Some(self.access_slash(rest));
            }
        }

        if trimmed == "/effort" || trimmed.starts_with("/effort ") {
            if self.status.running {
                self.push_notice(
                    "Wait for the active turn to finish before changing effort.",
                    true,
                );
                return Some(UiAction::None);
            }
            let arg = trimmed.strip_prefix("/effort").unwrap_or("").trim();
            if arg.is_empty() {
                return Some(self.open_effort_picker());
            }
            return Some(match parse_effort_arg(arg) {
                Ok(eff) => UiAction::SetEffort(eff),
                Err(msg) => {
                    self.push_notice(&sanitize_terminal_text(&msg), true);
                    UiAction::None
                }
            });
        }

        if trimmed == "/until" || trimmed.starts_with("/until ") {
            if self.status.running {
                self.push_notice(
                    "Wait for the active turn to finish before changing Keep Rolling.",
                    true,
                );
                return Some(UiAction::None);
            }
            let arg = trimmed.strip_prefix("/until").unwrap_or("").trim();
            if arg.is_empty() {
                match &self.current_until {
                    Some(s) => self.push_notice(
                        &format!(
                            "Keep rolling active: `{}` ({}m, lock_tests={}, sandboxed={}). Disable with `/until off`.",
                            sanitize_terminal_text(&s.command),
                            s.minutes,
                            s.lock_tests,
                            s.sandboxed
                        ),
                        false,
                    ),
                    None => self.push_notice(
                        "Keep rolling is off. Enable with `/until <check-cmd> [--lock-tests] [--sandboxed] [--minutes N]`.",
                        false,
                    ),
                }
                return Some(UiAction::None);
            }
            return Some(match parse_until_arg(arg) {
                Ok(spec) => UiAction::SetUntil(spec),
                Err(msg) => {
                    self.push_notice(&sanitize_terminal_text(&msg), true);
                    UiAction::None
                }
            });
        }

        if matches!(trimmed, "/web" | "/studio") {
            if self.status.running {
                self.push_notice(
                    "Wait for the active turn to finish before teleporting to Studio.",
                    true,
                );
                return Some(UiAction::None);
            }
            return Some(UiAction::TeleportWeb);
        }

        if trimmed == "/undo" || trimmed.starts_with("/undo ") {
            if self.status.running {
                self.push_notice(&HoldError::TurnRunning("undoing").to_string(), true);
                return Some(UiAction::None);
            }
            let arg = trimmed.strip_prefix("/undo").unwrap_or("").trim();
            return Some(UiAction::UndoTurn(
                (!arg.is_empty()).then(|| arg.to_owned()),
            ));
        }

        if trimmed == "/redo" {
            if self.status.running {
                self.push_notice(&HoldError::TurnRunning("redoing").to_string(), true);
                return Some(UiAction::None);
            }
            return Some(UiAction::RedoTurn);
        }

        if trimmed == "/pair" || trimmed.starts_with("/pair ") {
            let arg = trimmed.strip_prefix("/pair").unwrap_or("").trim();
            let note = if arg.is_empty() {
                format!(
                    "Active model: {} / {} (mode={}). Launch cross-provider SOTA pairing with `recode --pair opus+neon` or `recode --pair neon+opus`.",
                    self.status.provider, self.status.model, self.status.mode
                )
            } else {
                let arg = sanitize_terminal_text(arg);
                let elsewhere = if self.has_dashboard {
                    " (or run `/pair` inside the Dashboard)"
                } else {
                    ""
                };
                format!(
                    "SOTA pairing preset `{arg}` applies at launch: restart with `recode --pair {arg}`{elsewhere}."
                )
            };
            self.push_notice(&note, false);
            return Some(UiAction::None);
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
            return Some(UiAction::SubmitPrompt(prompt));
        }

        if trimmed == "/ralph" {
            self.push_notice(
                "Usage: /ralph <goal> — drives iterative verification until checks pass.",
                true,
            );
            return Some(UiAction::None);
        }
        if let Some(rest) = trimmed.strip_prefix("/ralph ") {
            let goal = rest.trim();
            if goal.is_empty() {
                self.push_notice("Usage: /ralph <goal>", true);
                return Some(UiAction::None);
            }
            let prompt = format!(
                "Run an autonomous Ralph verification loop for this goal until all relevant builds, lints, and tests pass:\n{goal}\n\nIterate systematically: inspect, implement cleanly, run checks, fix every failure, and summarize verified results."
            );
            self.entries.push(TranscriptEntry {
                kind: EntryKind::User,
                text: redact_and_sanitize(trimmed),
            });
            return Some(UiAction::SubmitPrompt(prompt));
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
            return Some(UiAction::SubmitPrompt(prompt));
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
            return Some(UiAction::SubmitPrompt(prompt));
        }

        None
    }

    fn open_effort_picker(&mut self) -> UiAction {
        let mut selected = 0usize;
        let options: Vec<String> = EFFORT_CHOICES
            .iter()
            .enumerate()
            .map(|(idx, (eff, desc))| {
                let active = *eff == self.current_effort;
                if active {
                    selected = idx;
                }
                format!("{desc}{}", if active { " · active" } else { "" })
            })
            .collect();
        self.modal = Some(ModalPrompt {
            question: Question {
                kind: QuestionKind::Choice,
                title: format!(
                    "Reasoning effort (active: {})",
                    effort_label(self.current_effort)
                ),
                detail: Some(
                    "Use Up/Down (or 1-6) and Enter to apply, or Esc to cancel.".to_owned(),
                ),
                options,
                allow_other: false,
            },
            selected,
        });
        self.local_picker = Some(LocalPicker::Effort);
        UiAction::None
    }

    pub(crate) fn open_model_picker(&mut self) -> UiAction {
        self.handle_model_slash("")
    }

    pub(crate) fn clear_transcript_key(&mut self) -> UiAction {
        self.entries.clear();
        self.scroll_from_bottom = 0;
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        self.active_tools.clear();
        UiAction::None
    }

    pub(crate) fn toggle_checklist_key(&mut self) -> UiAction {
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
        UiAction::None
    }

    fn handle_model_slash(&mut self, arg: &str) -> UiAction {
        if self.status.running {
            self.push_notice(
                "Wait for the active turn to finish (or press Ctrl-C) before switching models.",
                true,
            );
            return UiAction::None;
        }
        if !arg.is_empty() {
            return UiAction::SwitchModel(arg.to_owned());
        }
        if self.available_models.is_empty() {
            self.push_notice(
                &format!(
                    "Active model: {} / {}. Switch directly with `/model <provider>/<model>` (e.g. `/model claude-agent/opus`, `/model gemini-agent/gemini-2.5-pro`, or `/model chatgpt/gpt-5.4`).",
                    sanitize_terminal_text(&self.status.provider),
                    sanitize_terminal_text(&self.status.model),
                ),
                false,
            );
            return UiAction::None;
        }

        let mut selected = 0usize;
        let options: Vec<String> = self
            .available_models
            .iter()
            .enumerate()
            .map(|(idx, opt)| {
                let is_active =
                    opt.provider == self.status.provider && opt.model == self.status.model;
                if is_active {
                    selected = idx;
                }
                let active_tag = if is_active { " · active" } else { "" };
                if opt.label.is_empty()
                    || opt.label == opt.model
                    || opt.label == format!("{} / {}", opt.provider, opt.model)
                {
                    format!("{} / {}{active_tag}", opt.provider, opt.model)
                } else {
                    format!(
                        "{}  ({} / {}){active_tag}",
                        opt.label, opt.provider, opt.model
                    )
                }
            })
            .collect();

        self.modal = Some(ModalPrompt {
            question: Question {
                kind: QuestionKind::Choice,
                title: format!(
                    "Switch model (active: {} / {})",
                    self.status.provider, self.status.model
                ),
                detail: Some(
                    "Use Up/Down (or 1-9) and Enter to switch, Esc to cancel, or type `/model <provider>/<model>`."
                        .to_owned(),
                ),
                options,
                allow_other: false,
            },
            selected,
        });
        self.local_picker = Some(LocalPicker::Model);
        UiAction::None
    }
}
