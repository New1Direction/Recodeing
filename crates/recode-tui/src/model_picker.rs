//! Interactive `/model` (`/models`, `/provider`) picker and built-in slash prompt templates for
//! `AppState`.

use crate::TuiModelOption;
use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use crate::state::{AppState, EntryKind, ModalPrompt, TranscriptEntry, UiAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use recode_core::{Question, QuestionKind};

impl AppState {
    pub fn set_available_models(&mut self, models: Vec<TuiModelOption>) {
        self.available_models = models;
    }

    pub fn is_model_picker_open(&self) -> bool {
        self.model_picker_open && self.modal.is_some()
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

    pub(crate) fn handle_model_picker_modal_key(&mut self, key: KeyEvent) -> UiAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if (ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')))
            || matches!(key.code, KeyCode::Esc)
        {
            self.modal = None;
            self.model_picker_open = false;
            return UiAction::None;
        }
        let len = self.available_models.len();
        let Some(modal) = &mut self.modal else {
            self.model_picker_open = false;
            return UiAction::None;
        };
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
                self.modal = None;
                self.model_picker_open = false;
                if let Some(opt) = self.available_models.get(idx) {
                    UiAction::SwitchModel(format!("{}/{}", opt.provider, opt.model))
                } else {
                    UiAction::None
                }
            }
            KeyCode::Char(c) => {
                if let Some(digit) = c.to_digit(10)
                    && let Some(idx) = digit.checked_sub(1)
                    && let Some(opt) = self.available_models.get(idx as usize).cloned()
                {
                    self.modal = None;
                    self.model_picker_open = false;
                    return UiAction::SwitchModel(format!("{}/{}", opt.provider, opt.model));
                }
                UiAction::None
            }
            _ => UiAction::None,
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

        if trimmed == "/pair" || trimmed.starts_with("/pair ") {
            let arg = trimmed.strip_prefix("/pair").unwrap_or("").trim();
            let note = if arg.is_empty() {
                format!(
                    "Active model: {} / {} (mode={}). Launch cross-provider SOTA pairing with `recode --pair opus+neon` or `recode --pair neon+opus`.",
                    self.status.provider, self.status.model, self.status.mode
                )
            } else {
                format!(
                    "SOTA pairing preset `{}` applies at launch: restart with `recode --pair {}` (or run `/pair` inside the Dashboard).",
                    sanitize_terminal_text(arg),
                    sanitize_terminal_text(arg)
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
        self.model_picker_open = true;
        UiAction::None
    }
}
