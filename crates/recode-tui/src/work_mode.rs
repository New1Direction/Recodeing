//! `/mode` and Shift+Tab: which mode the conversation is in.
//!
//! Plan asks before every change. The other modes work alike in the terminal, and it says so.

use crate::sanitize::sanitize_terminal_text;
use crate::state::{AppState, StatusInfo};
use recode_core::work_mode::WorkMode;

/// The modes of the terminal, in the order of Shift+Tab.
const CYCLE: [WorkMode; 4] = [
    WorkMode::Standard,
    WorkMode::Thorough,
    WorkMode::Plan,
    WorkMode::Quick,
];

impl StatusInfo {
    /// Whether the agent has to ask before every change, because of the mode.
    pub(crate) fn asks_first(&self) -> bool {
        WorkMode::from_name(&self.mode).is_some_and(WorkMode::asks_first)
    }

    /// The permission level that holds: the one chosen at the start, or `ask` in Plan.
    pub(crate) fn gate_in_force(&self) -> &str {
        if self.asks_first() {
            "ask"
        } else {
            &self.gate_mode
        }
    }
}

impl AppState {
    pub(crate) fn cycle_mode(&mut self) {
        let now = WorkMode::from_name(&self.status.mode);
        let at = CYCLE.iter().position(|mode| Some(*mode) == now);
        self.switch_mode(CYCLE[at.map_or(0, |at| (at + 1) % CYCLE.len())]);
    }

    /// `/mode`, with what was written after it.
    pub(crate) fn choose_mode(&mut self, wanted: &str) {
        if wanted.is_empty() {
            let text = format!(
                "Active mode: {} (available: quick, standard, thorough, plan · cycle with Shift+Tab). Plan asks before every change; the others work alike in the terminal. `/effort` sets how hard the model thinks.",
                crate::chrome::mode_label(&self.status.mode)
            );
            self.push_notice(&text, false);
            return;
        }
        match WorkMode::from_name(wanted).filter(|mode| CYCLE.contains(mode)) {
            Some(mode) => self.switch_mode(mode),
            None => self.push_notice(
                &format!(
                    "Unknown mode `{}`. Choose quick, standard, thorough, or plan.",
                    sanitize_terminal_text(wanted)
                ),
                true,
            ),
        }
    }

    fn switch_mode(&mut self, mode: WorkMode) {
        let asked_first = self.status.asks_first();
        self.status.mode = mode.id().to_owned();
        let from = if self.status.running {
            "From your next message on"
        } else {
            "From now on"
        };
        let effect = match (asked_first, mode.asks_first()) {
            (_, true) => format!(" {from}, every change is asked about first."),
            (true, false) => format!(" {from}, your own permission level holds again."),
            (false, false) => String::new(),
        };
        self.push_notice(
            &format!("Mode switched to {}.{effect}", mode.label()),
            false,
        );
    }
}
