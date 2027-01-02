//! What goes back to a provider of a reply that it cut off while the model was still thinking.
//!
//! Such a reply ends with its reasoning, or holds nothing else. The providers are reported to refuse every later request
//! that has one in its conversation, so a single reply at its output limit would be the end of the conversation. What is
//! left out here is not in the answer: nothing that the model said or called came after it. The saved conversation keeps
//! it.
//!
//! # Limits
//!
//! - That they refuse it comes from reports of people who use them, not from their documentation. It was not tried with a
//!   real provider.
//! - Reasoning that text or a call follows goes back as it is.
//! - In persistent mode OpenAI tells the model the time in between. That is no answer either, so what was told it after
//!   the reasoning that is left out is left out too.

use recode_core::Message;
use serde_json::Value;

/// The `items` of `message`, one of `messages`, up to the last thing that the model said or called. The last message of a
/// request goes back whole: a provider that paused a reply goes on from there.
pub(crate) fn finished_part(
    mut items: Vec<Value>,
    message: &Message,
    messages: &[Message],
) -> Vec<Value> {
    let is_last = messages
        .last()
        .is_some_and(|last| std::ptr::eq(last, message));
    let is_reasoning = |item: &Value| {
        let kind = item["type"].as_str();
        matches!(kind, Some("thinking" | "redacted_thinking" | "reasoning"))
    };
    // With a ChatGPT plan the time is told in a message of its own.
    let is_time =
        |item: &Value| item["type"] == "current_time_reminder" || item["role"] == "developer";
    let is_answer = |item: &Value| !is_reasoning(item) && !is_time(item);
    let answered = items.iter().rposition(is_answer).map_or(0, |last| last + 1);
    let unanswered = items[answered..].iter().position(is_reasoning);
    if let Some(at) = unanswered.filter(|_| !is_last) {
        items.truncate(answered + at);
    }
    items
}

/// Whether a reply of a chat server has more in it than what the model thought.
pub(crate) fn has_an_answer(reply: &Value) -> bool {
    let is_empty = |value: &Value| match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    };
    let is_answer = |(key, value): (&String, &Value)| {
        key != "role" && !key.starts_with("reasoning") && !is_empty(value)
    };
    reply
        .as_object()
        .is_none_or(|fields| fields.iter().any(is_answer))
}

/// The same of a reply of Gemini.
pub(crate) fn has_parts(reply: &Value) -> bool {
    let parts = reply["parts"].as_array();
    parts.is_some_and(|parts| parts.iter().any(|part| part["thought"] != true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_reply_that_was_paused_goes_back_whole() {
        let items = vec![json!({"type": "text"}), json!({"type": "thinking"})];
        let messages = [Message::user("go"), Message::assistant(Vec::new())];
        let back = finished_part(items.clone(), &messages[1], &messages);
        assert_eq!(back, items);
        let more = [messages[0].clone(), messages[1].clone(), Message::user("x")];
        let back = finished_part(items.clone(), &more[1], &more);
        assert_eq!(back, items[..1]);
    }

    /// What OpenAI tells the model about the time is part of its reply. What came after reasoning that is left out
    /// has nothing to stand behind any more.
    #[test]
    fn a_time_goes_with_the_reasoning_that_it_came_after() {
        let messages = [
            Message::user("go"),
            Message::assistant(Vec::new()),
            Message::user("x"),
        ];
        let deadline = json!({"type": "reasoning_deadline", "id": "rd_1"});
        let time = json!({"type": "current_time_reminder", "id": "ctr_1"});
        let thought = json!({"type": "reasoning", "id": "rs_1"});
        let call = json!({"type": "function_call", "call_id": "1"});
        let back = |items: &[Value]| finished_part(items.to_vec(), &messages[1], &messages);

        let cut = [
            deadline.clone(),
            time.clone(),
            thought.clone(),
            time.clone(),
        ];
        assert_eq!(back(&cut), cut[..2]);
        let whole = [deadline, thought.clone(), time, call.clone()];
        assert_eq!(back(&whole), whole);

        // With a ChatGPT plan both are told in messages.
        let told = json!({"type": "message", "role": "developer", "content": []});
        let cut = [told.clone(), thought.clone(), told.clone()];
        assert_eq!(back(&cut), cut[..1]);
        let whole = [told.clone(), thought, told, call];
        assert_eq!(back(&whole), whole);
    }

    #[test]
    fn only_a_reply_without_an_answer_is_left_out() {
        for (reply, wanted) in [
            (json!({"role": "assistant", "content": null}), false),
            (
                json!({"role": "assistant", "content": "", "tool_calls": [], "reasoning_content": "x"}),
                false,
            ),
            (json!({"role": "assistant", "content": "Yes."}), true),
            (
                json!({"role": "assistant", "content": [{"type": "text"}]}),
                true,
            ),
            (
                json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1"}]}),
                true,
            ),
            (
                json!({"role": "assistant", "content": null, "refusal": "No."}),
                true,
            ),
        ] {
            assert_eq!(has_an_answer(&reply), wanted, "{reply}");
        }
        assert!(has_parts(
            &json!({"parts": [{"thought": true}, {"text": "x"}]})
        ));
        assert!(has_parts(&json!({"parts": [{"functionCall": {}}]})));
        assert!(!has_parts(&json!({"parts": [{"thought": true}]})));
    }
}
