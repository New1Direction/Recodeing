//! Messages and the blocks inside them.
//!
//! A take is an append-only list of [`Message`]s. Nothing here is ever edited after it is stored:
//! several providers sign their reasoning blocks against the whole earlier conversation and reject
//! a request whose history changed. An assistant message therefore keeps [`Origin::wire`], the
//! provider's own content exactly as it arrived, and adapters send that back unchanged when the
//! next request goes to the same provider family.

use crate::ids::MessageId;
use crate::model::{StopReason, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Who is speaking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// An instruction from the harness added mid-conversation. Never the top-level system prompt.
    System,
    User,
    Assistant,
}

/// Where image or document bytes come from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageSource {
    /// Standard base64, no line breaks.
    Base64 {
        media_type: String,
        data: String,
    },
    Url {
        url: String,
    },
}

/// One piece of a tool result or of user input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text { text: String },
    Image { source: ImageSource },
}

impl Part {
    pub fn text(text: impl Into<String>) -> Self {
        Part::Text { text: text.into() }
    }
}

/// One block of a message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    /// Model reasoning. `text` is empty when the provider hides it.
    Thinking {
        text: String,
    },
    /// The model asks for a tool.
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    /// The answer to a tool call. Always in a user message.
    ToolResult {
        call_id: String,
        #[serde(default)]
        is_error: bool,
        parts: Vec<Part>,
    },
    Image {
        source: ImageSource,
    },
    /// A PDF or other document the user attached.
    Document {
        media_type: String,
        /// Standard base64.
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// A block this build does not model (a server-tool result, a provider-specific item). It is
    /// kept so the conversation stays complete and is only ever sent back through [`Origin::wire`].
    Opaque {
        family: String,
        raw: Value,
    },
}

impl Block {
    pub fn text(text: impl Into<String>) -> Self {
        Block::Text { text: text.into() }
    }

    pub fn tool_result_text(
        call_id: impl Into<String>,
        text: impl Into<String>,
        is_error: bool,
    ) -> Self {
        Block::ToolResult {
            call_id: call_id.into(),
            is_error,
            parts: vec![Part::text(text)],
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Block::Text { text } => Some(text),
            _ => None,
        }
    }
}

/// The provider's own record of an assistant message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    /// Wire family that produced the message: `anthropic`, `openai-responses`, `openai-chat`,
    /// `gemini`, `mock`. Wire content is only replayed to the same family.
    pub family: String,
    /// The model id that answered, as the provider reported it.
    pub model: String,
    /// The message content exactly as the provider returned it (for Anthropic, the `content`
    /// array; for OpenAI Responses, the `output` items; for Gemini, the `parts`). Replayed
    /// byte-for-byte in meaning: adapters must not reorder, drop or rewrite anything in it.
    pub wire: Value,
}

/// Why a message exists. Front ends use this to render. What a model is sent does not depend on it, except that
/// OpenAI's persistent mode begins a new time limit with a message that the person wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// A normal prompt, or a normal reply.
    #[default]
    Normal,
    /// A user message that arrived mid-turn and was delivered after the current step.
    PunchIn,
    /// A user message that waited for the turn to end.
    LineUp,
    /// A user-role message that only carries tool results.
    ToolResults,
    /// The summary that replaces earlier history after a bounce.
    BounceSummary,
    /// A harness instruction (guidance reload, reminder, effort change).
    Harness,
    /// Synthetic content written by a pedal.
    Pedal,
    /// The report of a helper that ran in the background, or a note that it was stopped. User-role
    /// so the model reads it, but the person did not write it.
    HelperReport,
}

impl MessageKind {
    /// Whether a user-role message of this kind holds the person's own words. Tool results,
    /// summaries, harness guidance, pedal output and helper reports are user-role too, but the
    /// person did not write them.
    pub fn is_written_by_person(self) -> bool {
        matches!(self, Self::Normal | Self::PunchIn | Self::LineUp)
    }
}

/// Bookkeeping for a message. None of it is sent to a model.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageMeta {
    /// Milliseconds since the Unix epoch when the message was stored. `0` means not stamped yet.
    #[serde(default)]
    pub created_ms: u64,
    #[serde(default)]
    pub kind: MessageKind,
    /// Token usage of the request that produced an assistant message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Why an assistant message ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<StopReason>,
}

/// One message in a take.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub role: Role,
    pub blocks: Vec<Block>,
    /// Set on assistant messages that came from a provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub meta: MessageMeta,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            id: MessageId::new(),
            role: Role::User,
            blocks: vec![Block::text(text)],
            origin: None,
            meta: MessageMeta::default(),
        }
    }

    pub fn user_blocks(blocks: Vec<Block>) -> Self {
        Self {
            id: MessageId::new(),
            role: Role::User,
            blocks,
            origin: None,
            meta: MessageMeta::default(),
        }
    }

    pub fn assistant(blocks: Vec<Block>) -> Self {
        Self {
            id: MessageId::new(),
            role: Role::Assistant,
            blocks,
            origin: None,
            meta: MessageMeta::default(),
        }
    }

    /// A harness instruction placed in the conversation rather than in the top-level system prompt.
    pub fn harness(text: impl Into<String>) -> Self {
        Self {
            id: MessageId::new(),
            role: Role::System,
            blocks: vec![Block::text(text)],
            origin: None,
            meta: MessageMeta {
                kind: MessageKind::Harness,
                ..MessageMeta::default()
            },
        }
    }

    /// One user message carrying every result of one assistant turn, in the order given.
    pub fn tool_results(results: Vec<Block>) -> Self {
        Self {
            id: MessageId::new(),
            role: Role::User,
            blocks: results,
            origin: None,
            meta: MessageMeta {
                kind: MessageKind::ToolResults,
                ..MessageMeta::default()
            },
        }
    }

    pub fn with_kind(mut self, kind: MessageKind) -> Self {
        self.meta.kind = kind;
        self
    }

    /// All text blocks joined with newlines. Reasoning and tool traffic are left out.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for block in &self.blocks {
            if let Block::Text { text } = block {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    /// The tool calls in this message, in order.
    pub fn tool_calls(&self) -> Vec<crate::tool::ToolCall> {
        self.blocks
            .iter()
            .filter_map(|block| match block {
                Block::ToolCall { id, name, input } => Some(crate::tool::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                }),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_joins_only_text_blocks() {
        let message = Message::assistant(vec![
            Block::Thinking {
                text: "hidden".into(),
            },
            Block::text("one"),
            Block::ToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                input: json!({"path": "a"}),
            },
            Block::text("two"),
        ]);
        assert_eq!(message.text(), "one\ntwo");
        assert_eq!(message.tool_calls().len(), 1);
        assert_eq!(message.tool_calls()[0].name, "read_file");
    }

    #[test]
    fn blocks_serialize_with_a_type_tag() {
        let block = Block::tool_result_text("c1", "ok", false);
        let value = serde_json::to_value(&block).unwrap();
        assert_eq!(value["type"], "tool_result");
        assert_eq!(value["call_id"], "c1");
        assert_eq!(value["parts"][0]["type"], "text");
        let back: Block = serde_json::from_value(value).unwrap();
        assert_eq!(back, block);
    }

    #[test]
    fn origin_wire_survives_a_round_trip_unchanged() {
        let wire = json!([{"type": "thinking", "thinking": "", "signature": "abc"}, {"type": "text", "text": "hi"}]);
        let mut message = Message::assistant(vec![Block::text("hi")]);
        message.origin = Some(Origin {
            family: "anthropic".into(),
            model: "claude-opus-5-5".into(),
            wire: wire.clone(),
        });
        let json = serde_json::to_string(&message).unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back.origin.unwrap().wire, wire);
    }

    #[test]
    fn tool_results_message_is_marked() {
        let message = Message::tool_results(vec![Block::tool_result_text("c1", "done", false)]);
        assert_eq!(message.role, Role::User);
        assert_eq!(message.meta.kind, MessageKind::ToolResults);
    }

    #[test]
    fn only_prompts_count_as_written_by_the_person() {
        assert!(MessageKind::Normal.is_written_by_person());
        assert!(MessageKind::PunchIn.is_written_by_person());
        assert!(MessageKind::LineUp.is_written_by_person());
        for kind in [
            MessageKind::ToolResults,
            MessageKind::BounceSummary,
            MessageKind::Harness,
            MessageKind::Pedal,
            MessageKind::HelperReport,
        ] {
            assert!(!kind.is_written_by_person(), "{kind:?}");
        }
        assert_eq!(
            serde_json::to_value(MessageKind::HelperReport).unwrap(),
            "helper_report"
        );
    }
}
