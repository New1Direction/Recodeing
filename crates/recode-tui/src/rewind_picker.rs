//! `/rewind`: choosing which of your messages to go back to, and what is said afterwards.

use crate::model_picker::LocalPicker;
use crate::sanitize::redact_and_sanitize;
use crate::state::{AppState, ModalPrompt, UiAction};
use recode_agent::recovery::{
    NOTHING_TO_GO_BACK_TO, REWIND_USAGE, RewindCommand, point_line, rewind_command,
};
use recode_core::{Message, Question, QuestionKind};

pub use recode_agent::recovery::{REWIND_POINTS_SHOWN, RewindRequest, RewindTo};

/// One of the person's messages, as the picker shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TuiRewindPoint {
    /// Its id.
    pub message: String,
    pub text: String,
    /// How long ago it was sent.
    pub age: String,
    /// How many files changed since. `None` when they cannot go back.
    pub files: Option<usize>,
}

impl AppState {
    pub(crate) fn rewind_slash(&mut self, arg: &str) -> UiAction {
        if self.status.running {
            self.push_notice(
                "Wait for the active turn to finish, or stop it with Ctrl-C, before going back.",
                true,
            );
            return UiAction::None;
        }
        match rewind_command(arg) {
            Some(RewindCommand::List) => UiAction::OpenRewindPicker,
            Some(RewindCommand::Go(request)) => UiAction::Rewind(request),
            None => {
                self.push_notice(REWIND_USAGE, true);
                UiAction::None
            }
        }
    }

    /// Show the messages to choose from, newest first.
    pub fn open_rewind_picker(&mut self, mut points: Vec<TuiRewindPoint>) {
        if points.is_empty() {
            self.push_notice(NOTHING_TO_GO_BACK_TO, false);
            return;
        }
        let older = points.len().saturating_sub(REWIND_POINTS_SHOWN);
        points.truncate(REWIND_POINTS_SHOWN);
        let line = |point: &TuiRewindPoint| {
            let text = redact_and_sanitize(&point.text);
            point_line(&text, &point.age, point.files)
        };
        let mut detail = String::from("Enter also takes back the files changed since.");
        if older > 0 {
            detail.push_str(&format!(" {older} older: /rewind <n>."));
        }
        self.modal = Some(ModalPrompt {
            question: Question {
                kind: QuestionKind::Choice,
                // A long list leaves no room for the detail. The title is always there.
                title: "Go back to before which message? C: leave files as they are".to_owned(),
                detail: Some(detail),
                options: points.iter().map(line).collect(),
                allow_other: false,
            },
            selected: 0,
        });
        self.local_picker = Some(LocalPicker::Rewind(points));
    }

    /// Show the conversation the agent is in after going back, and put the chosen message in the
    /// input box unless something is there.
    pub fn apply_rewind(&mut self, take: &str, messages: &[Message], text: &str, notice: &str) {
        self.show_conversation(take, messages);
        self.push_notice(notice, false);
        if self.input.trim().is_empty() {
            self.input = redact_and_sanitize(text);
            self.cursor = self.input.len();
        }
    }
}
