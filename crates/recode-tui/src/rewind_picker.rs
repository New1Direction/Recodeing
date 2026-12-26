//! `/rewind`: choosing which of your messages to go back to, and what is said afterwards.

use crate::model_picker::LocalPicker;
use crate::sanitize::redact_and_sanitize;
use crate::state::{AppState, ModalPrompt, UiAction};
use recode_core::{Message, Question, QuestionKind};

/// Most messages listed. `/rewind <n>` reaches older ones.
pub const REWIND_POINTS_SHOWN: usize = 12;
/// Of what a person wrote. An entry of the list has to fit on one line of a small terminal.
const LONGEST_TEXT: usize = 36;
const USAGE: &str = "Usage: /rewind to choose, or /rewind <n> [chat] to go back to before your n-th message, counted from the last. With `chat` your files stay as they are.";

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

/// Which message to go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindTo {
    Message(String),
    /// Counted from the last one, which is 1.
    Back(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindRequest {
    pub to: RewindTo,
    /// Whether the project's files go back too.
    pub files: bool,
}

/// The first line of what a person wrote, cut to fit a list or a sentence.
pub(crate) fn short(text: &str) -> String {
    let clean = redact_and_sanitize(text);
    let line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cut: String = line.chars().take(LONGEST_TEXT).collect();
    if cut.len() < line.len() {
        cut.push('…');
    }
    cut
}

fn files_text(files: Option<usize>) -> String {
    match files {
        None => "files stay".into(),
        Some(0) => "no files".into(),
        Some(1) => "1 file".into(),
        Some(count) => format!("{count} files"),
    }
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
        let words: Vec<&str> = arg.split_whitespace().collect();
        let (number, files) = match words[..] {
            [] => return UiAction::OpenRewindPicker,
            [number] => (number, true),
            [number, "chat"] => (number, false),
            _ => ("", true),
        };
        let Some(back) = number.parse().ok().filter(|back| *back > 0) else {
            self.push_notice(USAGE, true);
            return UiAction::None;
        };
        UiAction::Rewind(RewindRequest {
            to: RewindTo::Back(back),
            files,
        })
    }

    /// Show the messages to choose from, newest first.
    pub fn open_rewind_picker(&mut self, mut points: Vec<TuiRewindPoint>) {
        if points.is_empty() {
            self.push_notice("There is no message of yours to go back to yet.", false);
            return;
        }
        let older = points.len().saturating_sub(REWIND_POINTS_SHOWN);
        points.truncate(REWIND_POINTS_SHOWN);
        let line = |point: &TuiRewindPoint| {
            let files = files_text(point.files);
            format!("{}  ({} · {files})", short(&point.text), point.age)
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
