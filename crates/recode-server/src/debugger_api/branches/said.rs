//! What the agent of a branch says while it works, and what its end was.
//!
//! # Limits
//!
//! - Of its replies only the newest text is kept, and of what it prints as errors only the end.

use super::group::State;
use crate::program_lines::Lines;
use recode_line::{ContentBlock, OutMessage, Parsed, ResultLine, parse_out_line};
use serde_json::{Value, json};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::process::{ChildStderr, ChildStdout};
use tokio::sync::Notify;

/// How much is kept of its errors, in bytes.
const MOST_ERRORS: usize = 2_000;
/// The code of an agent whose next request could cost more than what is left of its limit.
const HELD_BACK: &str = "spend_limit";
const AT_ITS_LIMIT: &str = "It reached its limit: its next request could have cost more than what was left. Raise the limit to let it go on.";

/// Why an agent was made to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    Stopped,
    TimeIsUp,
    /// It had said its last word, and something kept it.
    SaidAll,
}

/// What an agent said.
#[derive(Default)]
pub(super) struct Heard {
    pub text: Option<String>,
    /// Its newest call, for when nothing is recorded.
    pub call: Option<Value>,
    pub result: Option<ResultLine>,
    errors: String,
}

/// How a branch ended, and why when that is not plain.
pub(super) type Ended = (State, Option<String>);

/// What an end was, by what the agent said and how it went.
pub(super) fn ended(
    heard: &Heard,
    why: Option<Why>,
    status: Option<i32>,
    longest: Duration,
) -> Ended {
    let minutes = longest.as_secs() / 60;
    match (why, &heard.result) {
        (Some(Why::Stopped), _) => (State::Stopped, None),
        (Some(Why::TimeIsUp), _) => {
            let why = format!("It was stopped after {minutes} minutes, the most for one branch.");
            (State::Stopped, Some(why))
        }
        (_, Some(result)) if !result.is_error => (State::Done, None),
        (_, Some(result)) if result.error_code.as_deref() == Some(HELD_BACK) => {
            (State::Stopped, Some(AT_ITS_LIMIT.to_owned()))
        }
        (_, Some(result)) => {
            let why = result.error.clone();
            let why = why.unwrap_or_else(|| "The agent failed and did not say why.".to_owned());
            (State::Failed, Some(why))
        }
        (_, None) => {
            let said = heard.errors.trim().lines().next_back().unwrap_or_default();
            let status = status.map_or_else(String::new, |status| format!(" with status {status}"));
            let why = format!("The agent ended{status} before it was done. {said}");
            (State::Failed, Some(why.trim().to_owned()))
        }
    }
}

/// Reads everything that it says until both of its outputs are closed.
pub(super) async fn listen(
    (stdout, stderr): (Option<ChildStdout>, Option<ChildStderr>),
    heard: &Mutex<Heard>,
    has_said_all: &Notify,
) {
    let heard = || heard.lock().unwrap_or_else(PoisonError::into_inner);
    let errors = async {
        let Some(pipe) = stderr else { return };
        let mut lines = Lines::new(pipe);
        while let Some(line) = lines.next().await {
            let mut heard = heard();
            let all = format!("{}{}\n", heard.errors, line.text);
            heard.errors = end_of(&all, MOST_ERRORS).to_owned();
        }
    };
    let work = async {
        let Some(pipe) = stdout else { return };
        let mut lines = Lines::new(pipe);
        let mut number = 0;
        while let Some(line) = lines.next().await {
            number += 1;
            let Ok(Parsed::Known(said)) = parse_out_line(&line.text, number) else {
                continue;
            };
            match *said {
                OutMessage::Result(result) => {
                    heard().result = Some(result);
                    has_said_all.notify_one();
                }
                OutMessage::Assistant(said) if said.parent_tool_use_id.is_none() => {
                    let mut heard = heard();
                    for block in said.message.content {
                        match block {
                            ContentBlock::Text { text } => heard.text = Some(text),
                            ContentBlock::ToolUse { name, .. } => {
                                let call = json!({ "kind": "tool", "name": name, "label": "" });
                                heard.call = Some(call);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    };
    tokio::join!(errors, work);
}

/// The last `most` bytes of `text`, or fewer: no letter is cut in two.
pub(super) fn end_of(text: &str, most: usize) -> &str {
    let from = text.len().saturating_sub(most);
    &text[text.ceil_char_boundary(from)..]
}
