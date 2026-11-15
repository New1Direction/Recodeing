//! A bounded interactive question from the agent to the person running it.

use crate::{AgentError, clean_text};
use recode_core::{Answer, Effect, Question, QuestionKind, ToolCall, ToolOutput, ToolSpec};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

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

fn needs_answer(question: &Question) -> ToolOutput {
    let mut text = format!("An answer is needed before continuing: {}", question.title);
    for (index, option) in question.options.iter().enumerate() {
        text.push_str(&format!("\n{}. {option}", index + 1));
    }
    ToolOutput::error(text).with_data(json!({"answer_required":true}))
}

pub(crate) fn call(
    call: &ToolCall,
    can_ask: bool,
    ask: &mut impl FnMut(&Question) -> Answer,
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
    if !can_ask {
        return Ok(needs_answer(&question));
    }
    match ask(&question) {
        Answer::Chose { value } => {
            let answer = value.trim();
            if !safe_single_line(answer, MAX_ANSWER_BYTES)
                || (!question.allow_other
                    && !question.options.iter().any(|option| option == answer))
            {
                return Ok(needs_answer(&question));
            }
            let clean = clean_text(answer)?;
            let redacted = clean != answer;
            Ok(ToolOutput::ok(clean).with_data(json!({"answer_redacted":redacted})))
        }
        Answer::Dismissed | Answer::Unavailable => Ok(needs_answer(&question)),
    }
}
