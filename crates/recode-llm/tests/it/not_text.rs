//! A byte that is no UTF-8 in a reply, and half of an escaped pair, must not get into the
//! conversation: a provider refuses every request that holds one, so the session would be over.

use crate::common::{Reply, TestServer};
use recode_core::config::ConnectionKind;
use recode_core::{CancellationToken, Channel, Message, ModelRequest, Provider};
use recode_llm::{
    AnthropicProvider, ConnectionSpec, HttpOptions, OpenAiChatProvider, OpenAiResponsesProvider,
    drain,
};

const ANTHROPIC: &str = concat!(
    r#"data: {"type":"message_start","message":{"model":"m"}}"#,
    "\n\n",
    r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":"caf#"}}"#,
    "\n\n",
    r#"data: {"type":"content_block_stop","index":0}"#,
    "\n\n",
    r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"c1","name":"read_file","input":{}}}"#,
    "\n\n",
    r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"caf#\",\"more\":\"\\ud83d\"}"}}"#,
    "\n\n",
    r#"data: {"type":"content_block_stop","index":1}"#,
    "\n\n",
    r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"}}"#,
    "\n\n",
    r#"data: {"type":"message_stop"}"#,
    "\n\n",
);
const RESPONSES: &str = concat!(
    r#"data: {"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"caf#"}]}}"#,
    "\n\n",
    r#"data: {"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","call_id":"c1","name":"read_file","arguments":"{\"path\":\"caf#\",\"more\":\"\\ud83d\"}"}}"#,
    "\n\n",
    r#"data: {"type":"response.completed","response":{}}"#,
    "\n\n",
);
const CHAT: &str = concat!(
    r#"data: {"choices":[{"index":0,"delta":{"content":"caf#","tool_calls":[{"index":0,"id":"c1","function":{"name":"read_file","arguments":"{\"path\":\"caf#\",\"more\":\"\\ud83d\"}"}}]}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
    "\n\n",
    "data: [DONE]\n\n",
);

#[tokio::test]
async fn what_is_no_text_in_a_reply_is_not_sent_back() {
    for (kind, body) in [
        (ConnectionKind::Anthropic, ANTHROPIC),
        (ConnectionKind::OpenaiResponses, RESPONSES),
        (ConnectionKind::OpenaiChat, CHAT),
    ] {
        let pieces: Vec<&[u8]> = body.split('#').map(str::as_bytes).collect();
        let body = pieces.join(&b"\xe9"[..]);
        let server = TestServer::start(vec![Reply::sse(&body, 4096), Reply::json(400, "{}")]).await;
        let spec =
            ConnectionSpec::new("test", kind, server.url()).with_key("TEST_KEY", Some("test-key"));
        let options = HttpOptions::default();
        let provider: Box<dyn Provider> = match kind {
            ConnectionKind::Anthropic => Box::new(AnthropicProvider::new(spec, &options).unwrap()),
            ConnectionKind::OpenaiChat => {
                Box::new(OpenAiChatProvider::new(spec, &options).unwrap())
            }
            _ => Box::new(OpenAiResponsesProvider::new(spec, &options).unwrap()),
        };
        let mut said = vec![Message::user("go")];
        let first = ModelRequest::simple("made-up", Channel::Main, "", said.clone());
        let reply = provider.stream(first, CancellationToken::new()).await;
        let reply = drain(reply.unwrap()).await.unwrap();
        assert_eq!(reply.message.text(), "caf\u{fffd}", "{kind:?}");

        said.extend([reply.message, Message::user("and now")]);
        let second = ModelRequest::simple("made-up", Channel::Main, "", said);
        let _ = provider.stream(second, CancellationToken::new()).await;
        let sent = server.requests().pop().unwrap().body;
        // Reading it as JSON fails for a byte that is no UTF-8, and for half of a pair.
        let sent: serde_json::Value = serde_json::from_slice(&sent).unwrap();
        assert!(sent.to_string().contains("caf\u{fffd}"), "{kind:?}: {sent}");
    }
}
