//! Ids for the calls in a reply. A conversation, its journal and the next request tell calls apart by them, so two calls of
//! one conversation never share one. Not every service sees to that: Gemini can leave them out, and some that speak like
//! OpenAI count from one again in every reply.

use crate::http::{Flow, FrameDecoder};
use crate::sse::{SseFrame, SsePayload};
use recode_core::{Block, LlmError, ModelRequest, StreamEvent};
use serde_json::Value;
use std::collections::HashSet;

/// An id that no call has yet.
pub(crate) fn new(kind: &str) -> String {
    format!("{kind}_{}", recode_core::ids::fresh_ulid())
}

/// The ids that the calls of a conversation have so far.
pub(crate) struct Taken(HashSet<String>);

impl Taken {
    pub fn by(request: &ModelRequest) -> Self {
        let blocks = request.messages.iter().flat_map(|message| &message.blocks);
        let ids = blocks.filter_map(|block| match block {
            Block::ToolCall { id, .. } => Some(id.clone()),
            _ => None,
        });
        Self(ids.collect())
    }

    /// `id` as the service gave it, or with a number behind it when an earlier call has that one.
    fn own(&self, id: &str) -> String {
        let (mut own, mut count) = (id.to_owned(), 1_u64);
        while self.0.contains(&own) {
            count += 1;
            own = format!("{id}_{count}");
        }
        own
    }

    /// Gives the calls in a reply that is like OpenAI's, or in a piece of one, ids of their own. What is sent back later
    /// has the same ones.
    pub fn see_to(&self, reply: &mut Value) {
        let choices = reply.get_mut("choices").and_then(Value::as_array_mut);
        for choice in choices.into_iter().flatten() {
            for part in ["message", "delta"] {
                let calls = choice
                    .get_mut(part)
                    .and_then(|said| said.get_mut("tool_calls"))
                    .and_then(Value::as_array_mut);
                for call in calls.into_iter().flatten() {
                    if let Some(Value::String(id)) = call.get_mut("id") {
                        *id = self.own(id);
                    }
                }
            }
        }
    }
}

/// A decoder that gets every call with an id of its own.
pub(crate) struct WithOwnIds<D> {
    pub decoder: D,
    pub taken: Taken,
}

impl<D: FrameDecoder> FrameDecoder for WithOwnIds<D> {
    fn frame(&mut self, mut frame: SseFrame, out: &mut Vec<StreamEvent>) -> Result<Flow, LlmError> {
        if let SsePayload::Json(piece) = &mut frame.payload {
            self.taken.see_to(piece);
        }
        self.decoder.frame(frame, out)
    }

    fn eof(&mut self, out: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        self.decoder.eof(out)
    }
}
