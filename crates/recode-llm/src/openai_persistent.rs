//! Persistent mode of GPT-6.3 Astra: the model decides itself how long it works on a task, for up to 24 hours.
//!
//! As OpenAI describes it (developers.openai.com/api/docs/guides/persistent-reasoning, read on 2027-01-01), a request
//! names a deadline in place of an effort and has OpenAI's clock among its tools. The reply says when the time is over,
//! what time it is and what the model read off the clock. All of that is kept with the reply and goes back with it.
//!
//! The 24 hours begin with the person's message. OpenAI begins them again by itself when a message follows a finished
//! answer. When the turn before it did not finish - it was stopped, or cut off, or its time was over - OpenAI takes the
//! message for a word in between and goes on counting, and it refuses the request once the time is over. Such a message
//! gets an item before it that sets the time anew. Whether it needs one is read from the conversation alone, so every
//! later request has the item at the same place and the beginning of the conversation stays the same.
//!
//! # Limits
//!
//! - It is a beta: "The API may change."
//! - Only with an API key. A ChatGPT plan refuses the clock, and the mode without it. There the mode goes through the
//!   Codex program: see [`crate::chatgpt::codex`].
//! - OpenAI takes no other deadline than 24 hours from the request that asks for it. So [`ModelRequest::until_ms`] is not
//!   sent, and after a conversation was made shorter the model may be told of a later end than the agent keeps.
//! - When the person turns the mode off, those items are no longer sent, because they would turn it on again. OpenAI then
//!   reads the conversation anew from the first of them on.

use crate::http::Transport;
use recode_core::{
    Effort, LlmError, Message, MessageKind, ModelCaps, ModelRequest, Role, StopReason,
};
use serde_json::{Map, Value, json};
use std::borrow::Cow;

fn is_on(request: &ModelRequest) -> bool {
    request.effort == Some(Effort::Persistent)
}

/// What `request` is sent with. A long run stands still between two requests while its tools work, and the network can go
/// in that time. With a connection of its own, a request finds that out before anything is sent.
pub(crate) fn line<'a>(
    request: &ModelRequest,
    transport: &'a Transport,
) -> Result<Cow<'a, Transport>, LlmError> {
    Ok(match is_on(request) {
        true => Cow::Owned(transport.anew()?),
        false => Cow::Borrowed(transport),
    })
}

/// The mode, as a request and an item in its conversation ask for it.
fn setting() -> Value {
    json!({"persistent": {"deadline": "24h"}})
}

/// How long and how hard the model is to think, and whether it says what about.
pub(crate) fn reasoning(request: &ModelRequest, caps: &ModelCaps) -> Map<String, Value> {
    let mut reasoning = Map::new();
    if is_on(request) {
        reasoning.insert("experimental".into(), setting());
    } else if let Some(effort) = request.effort {
        // An empty list means that nobody knows what the model takes, so the provider may judge.
        let chosen = crate::caps::clamp_effort(effort, &caps.efforts).unwrap_or(effort);
        reasoning.insert("effort".into(), json!(chosen.as_str()));
    }
    if request.show_thinking {
        reasoning.insert("summary".into(), json!("auto"));
    }
    reasoning
}

/// Sets the time anew in `input`, what is sent of the messages in `earlier`, when `message` comes next and begins a turn
/// after one that did not finish.
pub(crate) fn renew(
    input: &mut Vec<Value>,
    request: &ModelRequest,
    earlier: &[Message],
    message: &Message,
) {
    let begins_a_turn = matches!(message.meta.kind, MessageKind::Normal | MessageKind::LineUp);
    if !is_on(request) || !begins_a_turn {
        return;
    }
    let mut replies = earlier.iter().rev().filter(|m| m.role == Role::Assistant);
    let is_finished = |reply: &Message| reply.meta.stop == Some(StopReason::EndTurn);
    let has_a_deadline = |item: &Value| item["type"] == "reasoning_deadline";
    if replies.next().is_some_and(is_finished) || !input.iter().any(has_a_deadline) {
        return;
    }
    // After the last result and before everything that was said since.
    let is_said = |item: &Value| matches!(item["role"].as_str(), Some("user" | "developer"));
    let last = input.iter().rposition(|item| !is_said(item));
    let at = last.map_or(0, |last| last + 1);
    let item = json!({
        "type": "configuration_update",
        "reasoning": {"experimental": setting()},
    });
    if at == 0 || input[at - 1] != item {
        input.insert(at, item);
    }
}
