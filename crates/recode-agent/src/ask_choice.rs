//! A bounded interactive question from the agent to the person running it.

use crate::recorder::Recorder;
use crate::{AgentError, ChoiceRequest, clean_text};
use recode_core::{
    Answer, CancellationToken, Effect, Question, QuestionKind, ToolCall, ToolOutput, ToolSpec,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;
use tokio::sync::{mpsc, oneshot};

const MAX_QUESTION_BYTES: usize = 400;
const MAX_OPTION_BYTES: usize = 80;
const MAX_ANSWER_BYTES: usize = 2048;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    question: String,
    options: Vec<String>,
    #[serde(default = "allow_other_by_default")]
    allow_other: bool,
}

fn allow_other_by_default() -> bool {
    true
}

pub(crate) fn spec() -> ToolSpec {
    ToolSpec::builtin(
        "ask_choice",
        "Ask the person one concise question with two to five distinct choices when an answer is needed to continue. The person may provide another answer unless allow_other is false. This requires an interactive session; when no answer is available the turn stops instead of guessing.",
        json!({"type":"object", "properties": {
            "question":{"type":"string", "minLength":1, "maxLength":400},
            "options":{"type":"array", "minItems":2, "maxItems":5,
                "items":{"type":"string", "minLength":1, "maxLength":80}},
            "allow_other":{"type":"boolean"}
        }, "required":["question","options"], "additionalProperties":false}),
        Effect::ReadOnly,
    )
}

fn safe_single_line(text: &str, limit: usize) -> bool {
    !text.is_empty()
        && text.len() <= limit
        && !text.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

/// Whether a choice reply is valid after trimming. This does not redact the value.
pub fn valid_choice_answer(question: &Question, value: &str) -> bool {
    let answer = value.trim();
    question.kind == QuestionKind::Choice
        && safe_single_line(answer, MAX_ANSWER_BYTES)
        && (question.allow_other || question.options.iter().any(|option| option == answer))
}

async fn ask_channel(
    sender: &mpsc::Sender<ChoiceRequest>,
    question: &Question,
    cancel: Option<&CancellationToken>,
) -> Answer {
    let cancel = cancel.cloned().unwrap_or_default();
    let (reply, response) = oneshot::channel();
    let request = ChoiceRequest {
        question: question.clone(),
        reply,
    };
    let sent = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Answer::Unavailable,
        result = sender.send(request) => result.is_ok(),
    };
    if !sent {
        return Answer::Unavailable;
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Answer::Unavailable,
        answer = response => answer.unwrap_or(Answer::Unavailable),
    }
}

fn needs_answer(question: &Question) -> ToolOutput {
    let mut text = format!("An answer is needed before continuing: {}", question.title);
    for (index, option) in question.options.iter().enumerate() {
        text.push_str(&format!("\n{}. {option}", index + 1));
    }
    ToolOutput::error(text).with_data(json!({"answer_required":true}))
}

/// The reply when the person closes the question without answering. The agent ends the turn on
/// this reply, with no further model call, so nothing is chosen for them; their next message says
/// what they want, and the model reads this then.
fn dismissed(question: &Question) -> ToolOutput {
    ToolOutput::ok(format!(
        "The person closed the question \"{}\" without answering. Their next message says what \
         they want: do not choose for them, and do not ask the same question again unless they \
         ask you to.",
        question.title
    ))
    .with_data(json!({"answer_dismissed":true}))
}

/// The reply when a question is asked in a run with nobody to answer it (a one-shot `-x` run,
/// for example). The turn goes on: the model is told to decide and to say what it decided, so
/// the choice is visible in the output instead of being made silently.
fn no_one_to_ask(question: &Question) -> ToolOutput {
    ToolOutput::error(format!(
        "No one is available to answer in this run, so \"{}\" cannot be asked. Do not ask again. \
         Choose the most reasonable option yourself, state in your answer which one you chose and \
         why, and continue the task.",
        question.title
    ))
    .with_data(json!({"answer_unavailable":true}))
}

pub(crate) async fn call(
    call: &ToolCall,
    can_ask: bool,
    ask: &mut impl FnMut(&Question) -> Answer,
    choices: Option<&mpsc::Sender<ChoiceRequest>>,
    cancel: Option<&CancellationToken>,
    recorder: Option<&Recorder>,
) -> Result<ToolOutput, AgentError> {
    let Ok(mut input) = serde_json::from_value::<Input>(call.input.clone()) else {
        return Ok(ToolOutput::error(
            "invalid ask_choice input; provide one question and two to five choices",
        ));
    };
    input.question = input.question.trim().to_owned();
    input.options = input
        .options
        .into_iter()
        .map(|option| option.trim().to_owned())
        .collect();
    let mut unique = HashSet::new();
    if !safe_single_line(&input.question, MAX_QUESTION_BYTES)
        || !(2..=5).contains(&input.options.len())
        || input.options.iter().any(|option| {
            !safe_single_line(option, MAX_OPTION_BYTES) || !unique.insert(option.to_lowercase())
        })
    {
        return Ok(ToolOutput::error(
            "invalid ask_choice input; the question and distinct choices must be short single lines",
        ));
    }
    let question = Question {
        kind: QuestionKind::Choice,
        title: input.question,
        detail: None,
        options: input.options,
        allow_other: input.allow_other,
    };
    if choices.is_none() && !can_ask {
        // Nobody is attached to this run at all. Stopping here would throw away a whole
        // one-shot task over a question. A person who is present and closes it ends the turn.
        return Ok(no_one_to_ask(&question));
    }
    if let Some(recorder) = recorder {
        recorder.asked(&call.id, &question.title);
    }
    let answer = match choices {
        Some(choices) => ask_channel(choices, &question, cancel).await,
        None => ask(&question),
    };
    if let Some(recorder) = recorder {
        let has_chosen = matches!(answer, Answer::Chose { .. });
        recorder.answered(&call.id, has_chosen, Some(&answer));
    }
    match answer {
        Answer::Chose { value } => {
            let answer = value.trim();
            if !valid_choice_answer(&question, answer) {
                return Ok(needs_answer(&question));
            }
            let clean = clean_text(answer)?;
            let redacted = clean != answer;
            Ok(ToolOutput::ok(clean).with_data(json!({"answer_redacted":redacted})))
        }
        Answer::Dismissed => Ok(dismissed(&question)),
        Answer::Unavailable => Ok(needs_answer(&question)),
    }
}
