//! Route side questions separately from ordinary messages typed during a turn.
use super::AppState;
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
}

pub(super) fn side_command(text: &str) -> Option<super::UiAction> {
    let rest = text.strip_prefix("/side")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace))
        .then(|| super::UiAction::Side(rest.trim().to_owned()))
}
