//! Showing a saved conversation to the client again, for `session/load`. Nothing here does I/O.

use crate::mapping::ToolCalls;
use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, MessageId, SessionUpdate};
use recode_agent::TurnObservation;
use recode_core::{Block, Effect, Message, Role, ToolCall, ToolOutput};
use serde_json::Value;
use std::path::Path;

/// Said of a call whose result is not in the conversation.
const NO_RESULT: &str = "No result of this call was saved.";

/// The updates that show `messages` in their order: the person's text and the model's as message
/// chunks, and each tool call as a live one ends up, with its result. `calls` then knows the
/// calls, as it would after the turns themselves.
pub(crate) fn updates(
    messages: &[Message],
    calls: &mut ToolCalls,
    root: &Path,
) -> Vec<SessionUpdate> {
    let mut out = Vec::new();
    let mut open: Vec<ToolCall> = Vec::new();
    for message in messages {
        for block in &message.blocks {
            match block {
                Block::ToolCall { id, name, input } => {
                    let call = ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    };
                    let started = TurnObservation::ToolStarted {
                        call: &call,
                        effect: Effect::ReadOnly, // Not shown to the client.
                    };
                    out.extend(calls.updates(&started, root));
                    open.push(call);
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } => {
                    let Some(at) = open.iter().position(|call| call.id == *call_id) else {
                        continue;
                    };
                    let output = ToolOutput {
                        parts: parts.clone(),
                        is_error: *is_error,
                        display: None,
                        data: Value::Null,
                    };
                    out.extend(finished(&open.remove(at), &output, calls, root));
                }
                block => out.extend(words(message, block)),
            }
        }
    }
    for call in &open {
        out.extend(finished(call, &ToolOutput::error(NO_RESULT), calls, root));
    }
    out
}

fn finished(
    call: &ToolCall,
    output: &ToolOutput,
    calls: &mut ToolCalls,
    root: &Path,
) -> Vec<SessionUpdate> {
    let finished = TurnObservation::ToolFinished {
        call,
        output,
        duration_ms: 0, // Not shown to the client.
    };
    calls.updates(&finished, root)
}

/// One piece of what somebody wrote. What a client did not ask for (an image, a file) is named.
fn words(message: &Message, block: &Block) -> Option<SessionUpdate> {
    let text = match block {
        Block::Text { text } | Block::Thinking { text } => text.clone(),
        Block::Image { .. } => "[image]".into(),
        Block::Document { name, .. } => match name {
            Some(name) => format!("[document: {name}]"),
            None => "[document]".into(),
        },
        Block::ToolCall { .. } | Block::ToolResult { .. } | Block::Opaque { .. } => return None,
    };
    if text.is_empty() {
        return None;
    }
    let chunk = ContentChunk::new(ContentBlock::from(text));
    let chunk = chunk.message_id(MessageId::new(message.id.as_str()));
    Some(match (message.role, block) {
        (_, Block::Thinking { .. }) => SessionUpdate::AgentThoughtChunk(chunk),
        (Role::User, _) => SessionUpdate::UserMessageChunk(chunk),
        _ => SessionUpdate::AgentMessageChunk(chunk),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::ToolCallStatus;
    use serde_json::json;

    fn assistant(blocks: Vec<Block>) -> Message {
        Message {
            role: Role::Assistant,
            blocks,
            ..Message::user("")
        }
    }

    fn call(id: &str) -> Block {
        Block::ToolCall {
            id: id.into(),
            name: "read_file".into(),
            input: json!({"path": "a"}),
        }
    }

    fn told(update: &SessionUpdate) -> String {
        let text = |chunk: &ContentChunk| match &chunk.content {
            ContentBlock::Text(text) => text.text.clone(),
            other => panic!("{other:?}"),
        };
        match update {
            SessionUpdate::UserMessageChunk(chunk) => format!("person: {}", text(chunk)),
            SessionUpdate::AgentMessageChunk(chunk) => format!("model: {}", text(chunk)),
            SessionUpdate::AgentThoughtChunk(chunk) => format!("thought: {}", text(chunk)),
            SessionUpdate::ToolCall(call) => format!("call {}: {}", call.tool_call_id, call.title),
            SessionUpdate::ToolCallUpdate(update) => {
                format!("{:?} {}", update.fields.status, update.tool_call_id)
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_conversation_is_told_in_its_order_and_every_call_ends() {
        let messages = [
            Message::user("Read a"),
            assistant(vec![
                Block::Thinking { text: "hm".into() },
                Block::Thinking { text: "".into() },
                Block::text("Reading."),
                call("c1"),
                call("c2"),
            ]),
            Message::tool_results(vec![Block::tool_result_text("c1", "content", false)]),
            assistant(vec![Block::text("It says content.")]),
        ];
        let mut calls = ToolCalls::default();
        let updates = updates(&messages, &mut calls, Path::new("/project"));
        let told: Vec<String> = updates.iter().map(told).collect();
        assert_eq!(
            told,
            [
                "person: Read a",
                "thought: hm",
                "model: Reading.",
                "call c1: read_file a",
                "call c2: read_file a",
                "Some(Completed) c1",
                "model: It says content.",
                "Some(Failed) c2",
            ]
        );
        let Some(SessionUpdate::ToolCallUpdate(last)) = updates.last() else {
            panic!("{updates:?}");
        };
        assert_eq!(last.fields.status, Some(ToolCallStatus::Failed));
        assert!(format!("{:?}", last.fields.content).contains(NO_RESULT));
        // A call of the next turn with a new id is still announced; a known one is not twice.
        assert!(calls.announce("c1", "read_file").is_none());
        assert!(calls.announce("c3", "read_file").is_some());
    }

    #[test]
    fn what_a_client_cannot_be_sent_is_named() {
        let document = Block::Document {
            media_type: "application/pdf".into(),
            data: "AAAA".into(),
            name: Some("plan.pdf".into()),
        };
        let mut message = Message::user("See this");
        message.blocks.push(document);
        let updates = updates(&[message], &mut ToolCalls::default(), Path::new("/project"));
        let told: Vec<String> = updates.iter().map(told).collect();
        assert_eq!(told, ["person: See this", "person: [document: plan.pdf]"]);
    }
}
