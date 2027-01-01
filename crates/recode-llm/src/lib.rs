//! Model providers for Recodeing: Anthropic, OpenAI, Gemini and compatible servers over raw HTTP,
//! plus routing and a scripted mock. No vendor SDKs.
//!
//! Everything here implements or serves [`recode_core::Provider`]. `INTERFACE.md` next to this
//! file is the one-page tour for people building on the crate.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | [`routing`] | [`Router`]: which connection and model each gain and channel uses, and why |
//! | [`anthropic`] | The Anthropic Messages adapter |
//! | [`openai_responses`] | The OpenAI Responses adapter (buffered text and function calls) |
//! | [`openai_chat`] | Live SSE streaming and buffered JSON fallback over Chat Completions |
//! | [`chatgpt`] | "Continue with ChatGPT": sign-in, token refresh and the `chatgpt` connection |
//! | [`claude_agent`] | "Claude plan": local `claude` CLI harness over `stream-json` |
//! | [`gemini`] | Google Gemini adapter (`streamGenerateContent?alt=sse`) |
//! | [`gemini_agent`] | "Gemini plan": local `gemini` CLI harness over `stream-json` |
//! | [`mock`] | [`MockProvider`]: a scripted provider for the whole product's tests |
//! | [`caps`] | The table of known models: limits, efforts, prices |
//! | [`offers`] | The models offered by name, and each connection's default |
//! | [`live_models`] | What each provider lists now, asked for with the person's own key, and the menus made of it |
//! | [`http`] | The shared client, the send-once rule, stream decoding |
//! | [`sse`] | Server-Sent-Events framing and repair |
//! | [`json`] | Tool-call input accumulation |
//! | [`conn`] | One resolved connection and its secret |
//!
//! # Limits
//!
//! - The OpenAI Responses adapter buffers replies and does not support images or server-side
//!   tools. Live providers have not been tested here.
//! - Nothing here logs or prints a key. Three parts write to disk, each a file for its owner only:
//!   [`chatgpt`] the ChatGPT sign-in, at the path its caller gives; [`claude_agent`] and
//!   [`gemini_agent`] what their program said about the plan; and [`live_models`] the lists of models.
//! - All async functions must run inside a tokio runtime.

pub mod anthropic;
mod call_ids;
pub mod caps;
mod caps_claude;
mod caps_deepseek;
mod caps_openai;
pub mod chatgpt;
pub mod claude_agent;
pub mod conn;
pub mod connect;
mod counts;
mod cut_reply;
pub mod gemini;
pub mod gemini_agent;
pub mod http;
pub mod json;
pub mod live_models;
pub mod mock;
pub mod offers;
pub mod openai_chat;
mod openai_chat_impl;
mod openai_persistent;
pub mod openai_responses;
mod openai_responses_impl;
mod openai_tools;
mod owner_file;
pub mod plan_list;
pub mod prefix_meter;
pub mod routing;
mod routing_tables;
mod sent_history;
pub mod sse;
pub mod worst_case;

pub use anthropic::{AnthropicOptions, AnthropicProvider, ThinkingConfig};
pub use chatgpt::{ChatGptAuth, ChatGptError, ChatGptProvider};
pub use claude_agent::{ClaudeAgentConfig, ClaudeAgentError, ClaudeAgentProvider};
pub use conn::{ConnectionSpec, Secret};
pub use gemini::GeminiProvider;
pub use gemini_agent::{GeminiAgentConfig, GeminiAgentError, GeminiAgentProvider};
pub use http::{HttpOptions, RetryPolicy};
pub use mock::{MockError, MockProvider, MockRule, MockScript, MockStep, MockToolCall};
pub use openai_chat::OpenAiChatProvider;
pub use openai_responses::OpenAiResponsesProvider;
pub use routing::{Resolved, RouteReport, Router};

use futures_util::StreamExt;
use recode_core::tool::ToolCall;
use recode_core::{
    Block, Completion, EventStream, ImageSource, LlmError, Message, ModelRequest, Part, StopReason,
    StreamEvent,
};
use serde_json::Value;

/// Read a stream to its end and return the finished reply.
///
/// Returns the first error the stream yields. A stream that ends without `Done` is
/// `LlmError::Incomplete`.
pub async fn drain(stream: EventStream) -> Result<Completion, LlmError> {
    drain_with(stream, |_| {}).await
}

/// Like [`drain`], and also hands every event (including the final `Done`) to `on_event` as it
/// arrives, for callers that show text while it streams.
pub async fn drain_with(
    mut stream: EventStream,
    mut on_event: impl FnMut(&StreamEvent),
) -> Result<Completion, LlmError> {
    while let Some(item) = stream.next().await {
        let event = item?;
        on_event(&event);
        if let StreamEvent::Done { completion } = event {
            return Ok(*completion);
        }
    }
    Err(LlmError::Incomplete)
}

/// The tool calls of one reply, sorted into those that may run and those that must not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCallCheck {
    /// Calls with a valid input, from a reply that ended by asking for tools.
    pub run: Vec<ToolCall>,
    /// Calls that must not run, each with the reason. They still need an answer in the next
    /// request (a tool result with `is_error`), or the provider rejects the conversation.
    pub refused: Vec<(ToolCall, String)>,
}

/// Decide which tool calls of a reply may run.
///
/// | Reply | Result |
/// | --- | --- |
/// | Ended with `ToolUse` | A call whose input is a JSON object may run. A call whose input is anything else did not parse and is refused |
/// | Ended with `MaxTokens` | Every call is refused: the input may be cut short and still parse |
/// | Ended with `Refusal` | Every call is refused |
/// | Ended any other way | Every call is refused: the model did not finish by asking for tools |
pub fn check_tool_calls(completion: &Completion) -> ToolCallCheck {
    let mut check = ToolCallCheck::default();
    for call in completion.message.tool_calls() {
        let reason = match &completion.stop {
            StopReason::ToolUse if call.input.is_object() => None,
            StopReason::ToolUse => Some("its input was not valid JSON"),
            StopReason::MaxTokens => {
                Some("the reply hit the output limit, so the call may be cut short")
            }
            StopReason::Refusal { .. } => Some("the provider declined the request"),
            _ => Some("the reply did not end by asking for tools"),
        };
        match reason {
            None => check.run.push(call),
            Some(reason) => check.refused.push((call, reason.to_string())),
        }
    }
    check
}

/// Tokens counted for an image, whatever its size. Providers bill images by pixel area, roughly
/// between a few hundred and five thousand tokens.
const IMAGE_TOKENS: u64 = 1_500;

/// The smallest context window to give a local model server: room for Recodeing's instructions
/// and tools (about 5,000 tokens) and a working conversation. Ollama's default can be as small as
/// 4,096, and a request that does not fit loses its start with no error.
pub const SUGGESTED_LOCAL_CONTEXT_TOKENS: u64 = 32_768;

/// A rough token count for a request, for use before any reply has reported real usage: the
/// bytes that will be sent, divided by four.
///
/// Counted: system text; message text; tool-call names and inputs; tool-result text; tool names,
/// descriptions and schemas. An assistant message that came from a provider is counted by its
/// wire content, since that is what is sent back. Each image counts as 1,500 tokens; a document
/// counts by its decoded size.
///
/// This can be off by half in either direction. Use the usage a provider reports as soon as
/// there is one.
pub fn estimate_tokens(request: &ModelRequest) -> u64 {
    let (bytes, images) = counted(request);
    bytes.div_ceil(4) + images * IMAGE_TOKENS
}

/// [`estimate_tokens`] without the allowance for images, which a server can count very
/// differently: what the request's text alone should cost.
pub(crate) fn estimate_text_tokens(request: &ModelRequest) -> u64 {
    counted(request).0.div_ceil(4)
}

/// The bytes [`estimate_tokens`] counts, and the number of images.
pub(crate) fn counted(request: &ModelRequest) -> (u64, u64) {
    let messages = request.messages.iter().map(counted_message);
    messages.fold((counted_frame(request), 0), |sum, own| {
        (sum.0 + own.0, sum.1 + own.1)
    })
}

/// The bytes of `request` without its messages: its instructions and its tools.
pub(crate) fn counted_frame(request: &ModelRequest) -> u64 {
    let mut bytes: u64 = 0;
    for part in &request.system {
        bytes += part.text.len() as u64;
    }
    for tool in &request.tools {
        if !tool.deferred {
            bytes += (tool.name.len() + tool.description.len()) as u64;
            bytes += json_len(&tool.input_schema);
        }
    }
    bytes
}

/// The bytes of one message, and the number of images in it.
pub(crate) fn counted_message(message: &Message) -> (u64, u64) {
    let (mut bytes, mut images) = (0, 0);
    match &message.origin {
        Some(origin) => bytes = json_len(&origin.wire),
        None => count_blocks(message, &mut bytes, &mut images),
    }
    (bytes, images)
}

struct ByteCounter(u64);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len() as u64);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_len(value: &Value) -> u64 {
    let mut counter = ByteCounter(0);
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        0
    }
}

fn count_blocks(message: &Message, bytes: &mut u64, images: &mut u64) {
    let mut image = |source: &ImageSource, bytes: &mut u64| match source {
        ImageSource::Base64 { .. } => *images += 1,
        ImageSource::Url { url } => {
            *images += 1;
            // A `data:` URL is the image itself, not text the model reads.
            if !url.starts_with("data:") {
                *bytes += url.len() as u64;
            }
        }
    };
    for block in &message.blocks {
        match block {
            Block::Text { text } | Block::Thinking { text } => *bytes += text.len() as u64,
            Block::ToolCall { id, name, input } => {
                *bytes += (id.len() + name.len()) as u64 + json_len(input);
            }
            Block::ToolResult { call_id, parts, .. } => {
                *bytes += call_id.len() as u64;
                for part in parts {
                    match part {
                        Part::Text { text } => *bytes += text.len() as u64,
                        Part::Image { source } => image(source, bytes),
                    }
                }
            }
            Block::Image { source } => image(source, bytes),
            // Base64 is four characters for every three bytes.
            Block::Document { data, .. } => *bytes += (data.len() as u64) * 3 / 4,
            Block::Opaque { raw, .. } => *bytes += json_len(raw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::content::{MessageMeta, Origin};
    use recode_core::tool::Effect;
    use recode_core::{Channel, MessageId, Role, SystemPart, ToolSpec, Usage};
    use serde_json::json;

    #[test]
    fn providers_and_the_router_can_cross_threads() {
        fn shareable<T: Send + Sync>() {}
        shareable::<Router>();
        shareable::<Resolved>();
        shareable::<MockProvider>();
        shareable::<AnthropicProvider>();
        shareable::<ChatGptProvider>();
        shareable::<ClaudeAgentProvider>();
        shareable::<OpenAiResponsesProvider>();
        shareable::<OpenAiChatProvider>();
        shareable::<GeminiProvider>();
        shareable::<GeminiAgentProvider>();
        shareable::<ConnectionSpec>();
    }

    fn completion(stop: StopReason, blocks: Vec<Block>) -> Completion {
        Completion {
            message: Message::assistant(blocks),
            stop,
            usage: Usage::default(),
            served_by: None,
        }
    }

    fn call(id: &str, input: Value) -> Block {
        Block::ToolCall {
            id: id.into(),
            name: "read_file".into(),
            input,
        }
    }

    fn stream_of(items: Vec<Result<StreamEvent, LlmError>>) -> EventStream {
        Box::pin(futures_util::stream::iter(items))
    }

    #[tokio::test]
    async fn drain_returns_the_completion_and_reports_events() {
        let done = completion(StopReason::EndTurn, vec![Block::text("hi")]);
        let items = vec![
            Ok(StreamEvent::Start { model: "m".into() }),
            Ok(StreamEvent::Text {
                index: 0,
                delta: "hi".into(),
            }),
            Ok(StreamEvent::Done {
                completion: Box::new(done.clone()),
            }),
        ];
        assert_eq!(drain(stream_of(items.clone())).await, Ok(done.clone()));
        let mut seen = Vec::new();
        let result = drain_with(stream_of(items), |event| {
            seen.push(match event {
                StreamEvent::Start { .. } => "start",
                StreamEvent::Text { .. } => "text",
                StreamEvent::Done { .. } => "done",
                _ => "other",
            });
        })
        .await;
        assert_eq!(result, Ok(done));
        assert_eq!(seen, vec!["start", "text", "done"]);
    }

    #[tokio::test]
    async fn drain_surfaces_errors_and_early_ends() {
        let failed = stream_of(vec![
            Ok(StreamEvent::Start { model: "m".into() }),
            Err(LlmError::Timeout {
                connection: "c".into(),
                idle_ms: 5,
            }),
        ]);
        assert_eq!(
            drain(failed).await,
            Err(LlmError::Timeout {
                connection: "c".into(),
                idle_ms: 5
            })
        );
        let cut = stream_of(vec![Ok(StreamEvent::Start { model: "m".into() })]);
        assert_eq!(drain(cut).await, Err(LlmError::Incomplete));
        assert_eq!(drain(stream_of(vec![])).await, Err(LlmError::Incomplete));
    }

    #[test]
    fn only_valid_calls_of_a_tool_use_reply_may_run() {
        let blocks = vec![
            Block::text("Reading."),
            call("ok", json!({"path": "a"})),
            call("empty", json!({})),
            call("cut", json!("{\"path\": \"b")),
        ];
        let check = check_tool_calls(&completion(StopReason::ToolUse, blocks.clone()));
        let ids = |calls: &[ToolCall]| calls.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&check.run), vec!["ok", "empty"]);
        assert_eq!(check.refused.len(), 1);
        assert_eq!(check.refused[0].0.id, "cut");
        assert_eq!(check.refused[0].1, "its input was not valid JSON");

        for stop in [
            StopReason::MaxTokens,
            StopReason::Refusal {
                category: None,
                explanation: None,
            },
            StopReason::EndTurn,
            StopReason::PauseTurn,
            StopReason::Cancelled,
            StopReason::Other {
                name: "stop_sequence".into(),
            },
        ] {
            let check = check_tool_calls(&completion(stop.clone(), blocks.clone()));
            assert!(check.run.is_empty(), "{stop:?}");
            assert_eq!(check.refused.len(), 3, "{stop:?}");
        }
        let none = check_tool_calls(&completion(StopReason::EndTurn, vec![Block::text("x")]));
        assert_eq!(none, ToolCallCheck::default());
    }

    #[test]
    fn estimate_counts_bytes_over_four() {
        let mut request = ModelRequest::simple(
            "m",
            Channel::Main,
            "12345678",
            vec![Message::user("abcdefgh")],
        );
        assert_eq!(estimate_tokens(&request), 4);
        request.system.push(SystemPart::volatile("x"));
        assert_eq!(estimate_tokens(&request), 5, "17 bytes round up");

        let schema = json!({"type": "object"});
        let schema_len = serde_json::to_string(&schema).unwrap().len() as u64;
        request.tools.push(ToolSpec::builtin(
            "ab",
            "cd",
            schema.clone(),
            Effect::ReadOnly,
        ));
        request.tools.push(ToolSpec {
            deferred: true,
            ..ToolSpec::builtin("hidden", "not sent", schema, Effect::ReadOnly)
        });
        assert_eq!(estimate_tokens(&request), (17 + 4 + schema_len).div_ceil(4));
    }

    #[test]
    fn estimate_counts_wire_content_images_and_documents() {
        let wire = json!([{"type": "thinking", "thinking": "", "signature": "s".repeat(400)}]);
        let wire_len = serde_json::to_string(&wire).unwrap().len() as u64;
        let assistant = Message {
            id: MessageId::new(),
            role: Role::Assistant,
            // The normalized blocks are tiny; the wire content is what goes back.
            blocks: vec![Block::Thinking {
                text: String::new(),
            }],
            origin: Some(Origin {
                family: "anthropic".into(),
                model: "m".into(),
                wire,
            }),
            meta: MessageMeta::default(),
        };
        let user = Message::user_blocks(vec![
            Block::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "A".repeat(100_000),
                },
            },
            Block::Document {
                media_type: "application/pdf".into(),
                data: "A".repeat(4_000),
                name: None,
            },
            Block::ToolResult {
                call_id: "id".into(),
                is_error: false,
                parts: vec![
                    Part::text("12345678"),
                    Part::Image {
                        source: ImageSource::Url {
                            url: "https://e.x/a.png".into(),
                        },
                    },
                ],
            },
        ]);
        let mut request = ModelRequest::simple("m", Channel::Main, "", vec![assistant, user]);
        request.system.clear();
        let bytes = wire_len + 3_000 + 2 + 8 + 17;
        assert_eq!(estimate_tokens(&request), bytes.div_ceil(4) + 2 * 1_500);
    }
}
