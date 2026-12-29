//! The JSON body the Anthropic adapter sends for a multi-turn conversation, compared with a
//! hand-written fixture: `tests/fixtures/anthropic/request_multi_turn.json`.

use crate::common::{Reply, TestServer};
use recode_core::config::ConnectionKind;
use recode_core::content::{MessageMeta, Origin};
use recode_core::tool::Effect;
use recode_core::{
    Block, CancellationToken, Channel, Effort, ImageSource, Message, MessageId, ModelRequest, Part,
    Provider, Role, ServerTool, SystemPart, Tempo, ToolSpec,
};
use recode_llm::http::HttpOptions;
use recode_llm::{AnthropicProvider, ConnectionSpec, drain};
use serde_json::{Value, json};

fn read(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/tests/fixtures/anthropic/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// An assistant message as the store would hold it: normalized blocks for the product, and the
/// provider's own content under `origin`.
fn from_provider(family: &str, model: &str, wire: Value, blocks: Vec<Block>) -> Message {
    Message {
        id: MessageId::new(),
        role: Role::Assistant,
        blocks,
        origin: Some(Origin {
            family: family.to_string(),
            model: model.to_string(),
            wire,
        }),
        meta: MessageMeta::default(),
    }
}

fn conversation(expected: &Value) -> ModelRequest {
    // The two Anthropic turns are stored exactly as the fixture says they arrived. Their
    // normalized blocks deliberately say something else, to prove the wire copy is what is sent.
    let first_wire = expected["messages"][1]["content"].clone();
    let second_wire = expected["messages"][4]["content"].clone();
    let decoy = |text: &str| vec![Block::text(format!("NORMALIZED-ONLY {text}"))];

    let messages = vec![
        Message::user("Fix the failing test."),
        from_provider("anthropic", "claude-opus-5-5", first_wire, decoy("one")),
        Message::tool_results(vec![
            Block::tool_result_text(
                "toolu_01D7FLrfh4GYq7yT1ULFeyMV",
                "1\tfn test_auth() { assert!(login(\"a\", \"b\")); }",
                false,
            ),
            Block::tool_result_text(
                "toolu_02",
                "error[E0425]: cannot find function `login` in this scope",
                true,
            ),
        ]),
        Message::harness(
            "The user sent the following message while you were working: also update the changelog before you finish.",
        ),
        // A different Anthropic model wrote this turn. Its content is still replayed untouched.
        from_provider("anthropic", "claude-fable-5-2", second_wire, decoy("two")),
        Message::user("Thanks. Now run the whole suite."),
        Message::user_blocks(vec![
            Block::text("Here is the CI screenshot."),
            Block::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                },
            },
        ]),
        // Another provider family wrote this turn: it is rebuilt from blocks, reasoning left out.
        from_provider(
            "openai-responses",
            "gpt-6-sol",
            json!([{"type": "reasoning", "encrypted_content": "gAAAAAB-not-ours"}]),
            vec![
                Block::Thinking {
                    text: "private reasoning from another provider".into(),
                },
                Block::text("Running the suite."),
                Block::Opaque {
                    family: "openai-responses".into(),
                    raw: json!({"type": "reasoning", "encrypted_content": "gAAAAAB-not-ours"}),
                },
                Block::ToolCall {
                    id: "call_abc|1".into(),
                    name: "execute_command".into(),
                    input: json!({"command": "cargo test"}),
                },
            ],
        ),
        // A harness note that arrived before the results is still sent after the user content.
        Message::harness("Reminder: do not push."),
        Message::user("and be quick"),
        Message::tool_results(vec![Block::ToolResult {
            call_id: "call_abc|1".into(),
            is_error: false,
            parts: vec![
                Part::text("42 passed"),
                Part::Image {
                    source: ImageSource::Base64 {
                        media_type: "image/jpeg".into(),
                        data: "/9j/4AAQ".into(),
                    },
                },
            ],
        }]),
    ];

    ModelRequest {
        model: "claude-opus-5-5".into(),
        system: vec![
            SystemPart::stable("You are Recodeing, a coding agent."),
            SystemPart::stable("Project guidance:\nRun cargo test before finishing."),
            SystemPart::volatile("Working directory: /w/app"),
        ],
        messages,
        tools: vec![
            ToolSpec::builtin(
                "read_file",
                "Read a file from the workspace, with line numbers.",
                json!({
                    "type": "object",
                    "properties": {"path": {"type": "string", "description": "Workspace-relative path"}},
                    "required": ["path"],
                    "additionalProperties": false
                }),
                Effect::ReadOnly,
            ),
            ToolSpec::builtin(
                "execute_command",
                "Run a shell command.",
                json!({
                    "type": "object",
                    "properties": {"command": {"type": "string"}, "timeout_ms": {"type": "integer"}},
                    "required": ["command"]
                }),
                Effect::NonIdempotentEffect,
            ),
            ToolSpec {
                deferred: true,
                ..ToolSpec::builtin(
                    "rarely_used",
                    "Found through find_tools, not sent up front.",
                    json!({"type": "object"}),
                    Effect::ReadOnly,
                )
            },
        ],
        server_tools: vec![ServerTool::WebSearch { max_uses: Some(5) }],
        effort: Some(Effort::High),
        max_output_tokens: 64_000,
        tempo: Tempo::Brisk,
        show_thinking: true,
        channel: Channel::Main,
        take: None,
        system_is_whole: false,
    }
}

async fn send(server: &TestServer, request: ModelRequest) {
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-test"));
    let provider = AnthropicProvider::new(spec, &HttpOptions::default()).unwrap();
    let stream = match provider.stream(request, CancellationToken::new()).await {
        Ok(stream) => stream,
        Err(error) => panic!("{error}"),
    };
    drain(stream).await.unwrap();
}

#[tokio::test]
async fn multi_turn_body_matches_the_fixture() {
    let expected: Value = serde_json::from_slice(&read("request_multi_turn.json")).unwrap();
    let reply = read("text_only.sse");
    let server = TestServer::start(vec![Reply::sse(&reply, 256), Reply::sse(&reply, 256)]).await;
    let request = conversation(&expected);
    send(&server, request.clone()).await;

    let sent = &server.requests()[0];
    let body = sent.json();
    // Compare piece by piece first, so a mismatch names the part that differs.
    for key in [
        "model",
        "max_tokens",
        "stream",
        "cache_control",
        "system",
        "tools",
        "thinking",
        "output_config",
        "speed",
    ] {
        assert_eq!(body[key], expected[key], "`{key}` differs");
    }
    let (got, want) = (
        body["messages"].as_array().unwrap(),
        expected["messages"].as_array().unwrap(),
    );
    for (index, (got, want)) in got.iter().zip(want).enumerate() {
        assert_eq!(got, want, "message {index} differs");
    }
    assert_eq!(got.len(), want.len());
    assert_eq!(body, expected, "the body has a field the fixture does not");

    // Verbatim replay, down to the bytes: each stored content array appears in the body exactly
    // as it serializes, with its original key order, its nulls and its unknown block.
    let raw = String::from_utf8(sent.body.clone()).unwrap();
    for index in [1, 4] {
        let wire = serde_json::to_string(&expected["messages"][index]["content"]).unwrap();
        assert!(
            raw.contains(&wire),
            "turn {index} was not replayed verbatim"
        );
    }
    assert!(raw.contains(r#"{"caller":{"type":"direct"},"input":{"timeout_ms":60000,"command":"cargo test auth"},"name":"execute_command","id":"toolu_02","type":"tool_use"}"#));
    assert!(raw.contains(r#""citations":null"#));
    assert!(raw.contains(r#"{"type":"hologram","frames":[1,2,3],"note":null}"#));
    // Nothing from the normalized copies, the other provider's reasoning, or a deferred tool.
    for absent in [
        "NORMALIZED-ONLY",
        "private reasoning",
        "gAAAAAB-not-ours",
        "rarely_used",
        "temperature",
        "top_p",
        "tool_choice",
    ] {
        assert!(!raw.contains(absent), "`{absent}` must not be sent");
    }
    // The key order of the body is fixed, so the same request always gives the same bytes.
    let keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        vec![
            "model",
            "max_tokens",
            "stream",
            "cache_control",
            "system",
            "tools",
            "thinking",
            "output_config",
            "speed",
            "messages"
        ]
    );

    // History is append-only on the wire too: with one more user message, everything up to the
    // last assistant turn is sent again unchanged, and only the open user turn grows.
    let mut longer = request;
    longer.messages.push(Message::user("one more thing"));
    send(&server, longer).await;
    let second = server.requests()[1].json();
    let again = second["messages"].as_array().unwrap();
    assert_eq!(again.len(), got.len());
    assert_eq!(again[..7], got[..7]);
    assert_eq!(
        again[7]["content"],
        json!([
            got[7]["content"][0].clone(),
            {"type": "text", "text": "and be quick"},
            {"type": "text", "text": "one more thing"},
        ])
    );
    assert_eq!(again[8], got[8]);
    for key in [
        "system",
        "tools",
        "cache_control",
        "thinking",
        "output_config",
    ] {
        assert_eq!(second[key], body[key], "`{key}` changed between requests");
    }
}

/// Replay actual fixture streams through the transport on the same connection. Each captured
/// HTTP body must match an independent full encode, including the order of signed content.
#[tokio::test]
async fn cached_requests_replay_the_same_bytes_as_full_requests() {
    let fixtures = ["parallel_tools.sse", "thinking.sse", "text_only.sse"];
    let server = TestServer::start(
        fixtures
            .iter()
            .map(|name| Reply::sse(&read(name), 47))
            .collect(),
    )
    .await;
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("sk-ant-api03-test"));
    let provider = AnthropicProvider::new(spec, &HttpOptions::default()).unwrap();
    let mut request =
        conversation(&serde_json::from_slice(&read("request_multi_turn.json")).unwrap());
    request.take = Some(recode_core::TakeId::new());
    for (index, fixture) in fixtures.iter().enumerate() {
        let expected = recode_llm::anthropic::build_request(&request, provider.options());
        let stream = provider
            .stream(request.clone(), CancellationToken::new())
            .await
            .unwrap();
        let reply = drain(stream).await.unwrap();
        assert_eq!(
            server.requests()[index].body,
            serde_json::to_vec(&expected.body).unwrap(),
            "{fixture}"
        );
        let calls = reply.message.tool_calls();
        request.messages.push(reply.message);
        if calls.is_empty() {
            request.messages.push(Message::user("Continue"));
        } else {
            request.messages.push(Message::tool_results(
                calls
                    .into_iter()
                    .map(|call| Block::tool_result_text(call.id, "fixture output", false))
                    .collect(),
            ));
        }
    }
}
