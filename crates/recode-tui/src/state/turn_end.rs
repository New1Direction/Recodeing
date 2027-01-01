//! What is done with what the person typed while the agent worked, when the turn ends.

use super::{AppState, UiAction};
use crate::sanitize::redact_and_sanitize;

impl AppState {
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

    /// Ends a turn that failed. What was waiting for the agent comes back into the input box, ahead of what is there: it
    /// was written for a turn that went on. A command of the terminal's own still runs.
    pub fn finish_failed_turn(&mut self) -> Option<UiAction> {
        let mut unsent = self.take_steering();
        let command = self.pending_submit.clone();
        let shown = self.entries.len();
        let mut action = self.finish_turn();
        if matches!(action, Some(UiAction::SubmitPrompt(_))) {
            // It was shown as sent.
            self.entries.truncate(shown);
            unsent.extend(command);
            action = None;
        }
        if unsent.is_empty() {
            return action;
        }
        let mut text = unsent.join("\n\n");
        if !self.input.is_empty() {
            text.push_str("\n\n");
        }
        self.input.insert_str(0, &text);
        self.cursor += text.len();
        self.push_notice(
            "What you typed meanwhile was not sent, because the turn failed. It is in the input box again.",
            false,
        );
        action
    }
}
