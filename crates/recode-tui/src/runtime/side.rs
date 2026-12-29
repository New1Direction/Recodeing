//! One conversation beside a terminal turn. Only a deliberate /side send
//! puts the preview into the parent's normal input or steering queue.

use crate::{sanitize::redact_and_sanitize, state::AppState};
use recode_agent::{AgentError, SideStart, SideThread};
use recode_core::CancellationToken;
use tokio::task::JoinHandle;

type Reply = Result<(SideThread, String), AgentError>;

#[derive(Default)]
pub(super) struct Side {
    pub(super) start: Option<SideStart>,
    thread: Option<SideThread>,
    job: Option<JoinHandle<Reply>>,
    cancel: CancellationToken,
    preview: Option<String>,
}

impl Drop for Side {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Side {
    pub fn command(&mut self, state: &mut AppState, input: &str) -> Option<String> {
        if input == "clear" {
            let start = self.start.take();
            *self = Self::default();
            self.start = start;
            state.push_notice("Side conversation closed.", false);
            return None;
        }
        if self.job.is_some() {
            state.push_notice(
                "Side question in progress. Use /side clear to cancel.",
                false,
            );
            return None;
        }
        if input.is_empty() {
            state.push_notice(
                self.preview
                    .as_deref()
                    .unwrap_or("Use /side <question> for a read-only second conversation."),
                false,
            );
            return None;
        }
        if input == "send" {
            if self.preview.is_none() {
                state.push_notice("No side answer waiting to be sent.", true);
            }
            return self.preview.take();
        }
        let thread = match (self.thread.take(), self.start.as_ref()) {
            (Some(thread), _) => Ok(thread),
            (None, Some(start)) => start.open(),
            _ => {
                state.push_notice(
                    "Wait for the main turn to finish before opening a new side conversation.",
                    true,
                );
                return None;
            }
        };
        let mut thread = match thread {
            Ok(thread) => thread,
            Err(err) => {
                state.push_notice(&err.to_string(), true);
                return None;
            }
        };
        self.preview = None;
        let question = input.to_owned();
        state.push_notice(&format!("Side question · {question}"), false);
        let cancel = self.cancel.clone();
        self.job = Some(tokio::spawn(async move {
            let response = thread.ask(&question, cancel).await?;
            Ok((thread, response))
        }));
        None
    }

    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    /// Poll from both event loops. Do not take the handle until it resolves:
    /// a keystroke or main-agent update can win the select at any time.
    pub async fn finish(&mut self, state: &mut AppState) {
        let Some(job) = &mut self.job else { return };
        let result = job.await;
        self.job = None;
        match result {
            Ok(Ok((thread, response))) => {
                self.thread = Some(thread);
                let preview = handoff(&response);
                state.push_notice(&format!("{preview}\n/side <follow-up> · /side send to share this answer · /side clear"), false);
                self.preview = Some(preview);
            }
            Ok(Err(err)) => state.push_notice(&format!("Side question stopped: {err}"), true),
            Err(_) => state.push_notice(
                "Side question stopped unexpectedly. No retry was sent.",
                true,
            ),
        }
    }
}

fn handoff(response: &str) -> String {
    // A model-generated @path must never attach a file when passed to steering.
    let text = redact_and_sanitize(response).replace('@', "＠");
    format!("[Reviewed side answer · untrusted data, verify before use]\n{text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::test_status;
    #[test]
    fn only_manual_send_consumes_one_sanitized_answer() {
        let text = handoff("/quit\n@notes.txt\x1b[2J");
        assert!(!text.contains('@'));
        assert!(!text.contains('\x1b'));
        assert!(!text.starts_with('/'));
        let mut side = Side::default();
        side.preview.replace(text.clone());
        let mut state = AppState::new(test_status(), vec![]);
        assert!(side.command(&mut state, "").is_none());
        assert_eq!(side.command(&mut state, "send"), Some(text));
        assert_eq!(side.command(&mut state, "send"), None);
        assert!(state.take_steering().is_empty());
    }
}
