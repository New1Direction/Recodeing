//! Cancellable, narrowly scoped approval requests for asynchronous front ends.

use crate::{ApprovalRequest, require_clean};
use recode_core::{Answer, CancellationToken, Question, QuestionKind, ToolCall};
use recode_gate::{
    OPTION_ALLOW_NETWORK, OPTION_ALLOW_ONCE, OPTION_DENY, outside_sandbox_option_program,
};
use tokio::sync::{mpsc, oneshot};

/// Maximum serialized size of a live approval question, including its complete call input.
pub const MAX_APPROVAL_REVIEW_BYTES: usize = 16 * 1024;

/// Whether an approval is one of the explicit answers offered by the live interface: once, no,
/// or, for a command that asks to leave the sandbox, "allow the network in this folder" and
/// "always allow this program outside it".
pub fn valid_approval_answer(question: &Question, value: &str) -> bool {
    let value = value.trim();
    question.kind == QuestionKind::Permission
        && (matches!(value, OPTION_ALLOW_ONCE | OPTION_DENY) || is_lasting(value))
        && question.options.iter().any(|option| option == value)
}

/// The lasting answers whose scope their own text states.
fn is_lasting(option: &str) -> bool {
    option == OPTION_ALLOW_NETWORK || outside_sandbox_option_program(option).is_some()
}

fn safe_review_text(text: &str) -> bool {
    !text.chars().any(|ch| {
        (ch.is_control() && !matches!(ch, '\n' | '\t'))
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn review_question(original: &Question, call: &ToolCall) -> Option<Question> {
    if original.kind != QuestionKind::Permission
        || !original
            .options
            .iter()
            .any(|option| option == OPTION_ALLOW_ONCE)
        || !original.options.iter().any(|option| option == OPTION_DENY)
        || !safe_review_text(&original.title)
        || original
            .detail
            .as_deref()
            .is_some_and(|detail| !safe_review_text(detail))
    {
        return None;
    }
    let invocation = serde_json::to_string_pretty(&serde_json::json!({
        "call_id": call.id,
        "tool": call.name,
        "input": call.input,
    }))
    .ok()?;
    if !safe_review_text(&invocation) {
        return None;
    }
    let longest_run = invocation
        .split(|ch| ch != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    if longest_run > 64 {
        return None;
    }
    let fence = "`".repeat(longest_run.max(2) + 1);
    let detail = format!(
        "{}\n\nExact proposed tool call:\n{fence}json\n{invocation}\n{fence}",
        original.detail.as_deref().unwrap_or("")
    );
    // The answers a live front end may give: once, no, and the lasting ones.
    let lasting = original.options.iter().filter(|option| is_lasting(option));
    let options = std::iter::once(OPTION_ALLOW_ONCE.to_string())
        .chain(lasting.cloned())
        .chain(std::iter::once(OPTION_DENY.to_string()))
        .collect();
    let question = Question {
        kind: QuestionKind::Permission,
        title: original.title.clone(),
        detail: Some(detail),
        options,
        allow_other: false,
    };
    let value = serde_json::to_value(&question).ok()?;
    if serde_json::to_vec(&value).ok()?.len() > MAX_APPROVAL_REVIEW_BYTES
        || require_clean(&value).is_err()
    {
        return None;
    }
    Some(question)
}

pub(crate) async fn ask(
    sender: &mpsc::Sender<ApprovalRequest>,
    question: &Question,
    call: &ToolCall,
    cancel: Option<&CancellationToken>,
) -> Result<Answer, ()> {
    let Some(question) = review_question(question, call) else {
        return Err(());
    };
    let cancel = cancel.cloned().unwrap_or_default();
    let (reply, response) = oneshot::channel();
    let request = ApprovalRequest {
        question: question.clone(),
        call_id: call.id.clone(),
        tool: call.name.clone(),
        reply,
    };
    let sent = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(Answer::Unavailable),
        result = sender.send(request) => result.is_ok(),
    };
    if !sent {
        return Ok(Answer::Unavailable);
    }
    let answer = tokio::select! {
        biased;
        _ = cancel.cancelled() => Answer::Unavailable,
        answer = response => answer.unwrap_or(Answer::Unavailable),
    };
    Ok(match answer {
        Answer::Chose { value } if valid_approval_answer(&question, &value) => Answer::Chose {
            value: value.trim().to_owned(),
        },
        Answer::Dismissed => Answer::Dismissed,
        _ => Answer::Unavailable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn question() -> Question {
        Question {
            kind: QuestionKind::Permission,
            title: "Allow writing?".into(),
            detail: Some("It would write a file.".into()),
            options: vec![
                OPTION_ALLOW_ONCE.into(),
                "Allow the tool for the take".into(),
                OPTION_DENY.into(),
            ],
            allow_other: true,
        }
    }

    fn call(input: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "call_1".into(),
            name: "write_file".into(),
            input,
        }
    }

    #[test]
    fn review_includes_full_call_and_only_single_use_answers() {
        let call = call(json!({"path":"target", "content":"text with ``` fences"}));
        let review = review_question(&question(), &call).unwrap();
        assert_eq!(review.options, [OPTION_ALLOW_ONCE, OPTION_DENY]);
        assert!(!review.allow_other);
        let detail = review.detail.unwrap();
        assert!(detail.contains("call_1"));
        assert!(detail.contains("text with ``` fences"));
        assert!(detail.contains("````json"));
    }

    #[test]
    fn a_command_leaving_the_sandbox_keeps_its_always_answer_and_no_other() {
        let mut leaving = question();
        leaving.options = vec![
            OPTION_ALLOW_ONCE.into(),
            "Allow this exact command for the rest of the take".into(),
            "Always allow gh outside the sandbox".into(),
            OPTION_DENY.into(),
        ];

        let review = review_question(&leaving, &call(json!({"command":"gh repo list"}))).unwrap();

        assert_eq!(
            review.options,
            [
                OPTION_ALLOW_ONCE,
                "Always allow gh outside the sandbox",
                OPTION_DENY
            ]
        );
        assert!(valid_approval_answer(
            &review,
            "Always allow gh outside the sandbox"
        ));
        // Not offered for this call, or not an answer a live front end may give.
        assert!(!valid_approval_answer(
            &review,
            "Always allow curl outside the sandbox"
        ));
        assert!(!valid_approval_answer(
            &review,
            "Allow this exact command for the rest of the take"
        ));
    }

    #[test]
    fn unsafe_secret_or_oversized_review_details_are_not_offered() {
        let mut unsafe_question = question();
        unsafe_question.detail = Some("\u{202e}misleading".into());
        assert!(review_question(&unsafe_question, &call(json!({}))).is_none());
        unsafe_question.detail = Some("unsafe\u{1b}control".into());
        assert!(review_question(&unsafe_question, &call(json!({}))).is_none());
        let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
        assert!(review_question(&question(), &call(json!({"content":secret}))).is_none());
        assert!(
            review_question(
                &question(),
                &call(json!({"content":"x".repeat(MAX_APPROVAL_REVIEW_BYTES)}))
            )
            .is_none()
        );
    }
}
