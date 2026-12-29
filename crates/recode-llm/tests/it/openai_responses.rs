use crate::common::{Reply, TestServer};
use recode_core::config::ConnectionKind;
use recode_core::{
    Block, CancellationToken, Channel, Effect, Message, ModelRequest, Provider, StopReason,
    ToolSpec,
};
use recode_llm::{ConnectionSpec, HttpOptions, OpenAiResponsesProvider, drain};
use serde_json::json;

#[tokio::test]
async fn stateless_function_round_trip_preserves_reasoning_and_results() {
    let first = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"reasoning","id":"rs_1","encrypted_content":"encrypted"},
        {"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","arguments":"{\"path\":\"x.txt\"}","status":"completed"}
    ],"usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":40},"output_tokens":10,"output_tokens_details":{"reasoning_tokens":3}}});
    let second = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Finished."}]}
    ],"usage":{"input_tokens":120,"input_tokens_details":{"cached_tokens":100},"output_tokens":4}});
    let server = TestServer::start(vec![
        Reply::json(200, &first.to_string()),
        Reply::json(200, &second.to_string()),
    ])
    .await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();
    let mut request = ModelRequest::simple(
        "gpt-test",
        Channel::Main,
        "help",
        vec![Message::user("Read x")],
    );
    request.take = Some(recode_core::TakeId::new());
    request.tools.push(ToolSpec::builtin(
        "read_file",
        "Read a file",
        json!({"type":"object","properties":{"path":{"type":"string"}}}),
        Effect::ReadOnly,
    ));
    let reply = drain(
        provider
            .stream(request.clone(), CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(reply.stop, StopReason::ToolUse);
    assert_eq!(reply.usage.input, Some(60));
    assert_eq!(reply.usage.cache_read, Some(40));
    assert_eq!(reply.usage.reasoning, Some(3));
    assert_eq!(reply.message.tool_calls()[0].input, json!({"path":"x.txt"}));
    request.messages.push(reply.message);
    request
        .messages
        .push(Message::tool_results(vec![Block::tool_result_text(
            "call_1",
            "file contents",
            false,
        )]));
    request
        .messages
        .push(Message::user("also check y").with_kind(recode_core::MessageKind::PunchIn));
    let final_reply = drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(final_reply.stop, StopReason::EndTurn);
    assert_eq!(final_reply.message.text(), "Finished.");

    let sent = server.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].path, "/v1/responses");
    assert_eq!(sent[0].header("authorization"), Some("Bearer test-key"));
    let initial = sent[0].json();
    assert_eq!(initial["store"], false);
    assert_eq!(initial["include"][0], "reasoning.encrypted_content");
    assert_eq!(initial["tools"][0]["name"], "read_file");
    let follow_up = sent[1].json();
    assert_eq!(follow_up["input"][1]["type"], "reasoning");
    assert_eq!(follow_up["input"][1]["encrypted_content"], "encrypted");
    assert_eq!(follow_up["input"][2]["call_id"], "call_1");
    assert_eq!(follow_up["input"][3]["type"], "function_call_output");
    assert_eq!(follow_up["input"][3]["output"], "file contents");
    assert_eq!(follow_up["input"][4]["role"], "user");
    assert_eq!(follow_up["input"][4]["content"], "also check y");
}

#[tokio::test]
async fn incomplete_function_reply_cannot_be_treated_as_a_tool_turn() {
    let reply = json!({"status":"incomplete","model":"gpt-test","incomplete_details":{"reason":"max_output_tokens"},"output":[
        {"type":"function_call","call_id":"call_1","name":"write_file","arguments":"{}"}
    ]});
    let server = TestServer::start(vec![Reply::json(200, &reply.to_string())]).await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();
    let request =
        ModelRequest::simple("gpt-test", Channel::Main, "help", vec![Message::user("go")]);
    let reply = drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(reply.stop, StopReason::MaxTokens);
    assert!(recode_llm::check_tool_calls(&reply).run.is_empty());
}

#[tokio::test]
async fn reasoning_summary_and_brisk_tempo_and_web_search_are_sent() {
    use recode_core::{ServerTool, Tempo};

    let reply = json!({"status":"completed","model":"gpt-6-sol","output":[
        {"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"Checked docs."}]},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Ok"}]}
    ]});
    let server = TestServer::start(vec![Reply::json(200, &reply.to_string())]).await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();
    let mut request = ModelRequest::simple(
        "gpt-6-sol",
        Channel::Main,
        "help",
        vec![Message::user("go")],
    );
    request.show_thinking = true;
    request.tempo = Tempo::Brisk;
    request
        .server_tools
        .push(ServerTool::WebSearch { max_uses: None });
    let completion = drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(completion.message.text(), "Ok");
    let body = server.requests()[0].json();
    assert_eq!(body["stream"], true);
    assert_eq!(body["reasoning"]["summary"], "auto");
    assert_eq!(body["service_tier"], "priority");
    assert_eq!(body["tools"][0]["type"], "web_search");
}

#[tokio::test]
async fn sse_streams_incrementally_and_supports_multimodal_and_cross_provider_replay() {
    use futures_util::StreamExt;
    use recode_core::content::{MessageMeta, Origin};
    use recode_core::{ImageSource, MessageId, Part, Role, StreamEvent};

    let sse = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"status\":\"in_progress\",\"model\":\"gpt-6-sol\",\"output\":[]}}\n\n",
        "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"rs_1\",\"type\":\"reasoning\",\"summary\":[]}}\n\n",
        "event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":0,\"delta\":\"Think \"}\n\n",
        "event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":0,\"delta\":\"fast\"}\n\n",
        "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"rs_1\",\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Think fast\"}]}}\n\n",
        "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"id\":\"m_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[]}}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":1,\"delta\":\"Hello \"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":1,\"delta\":\"world\"}\n\n",
        "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"m_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Hello world\"}]}}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"status\":\"completed\",\"model\":\"gpt-6-sol\",\"output\":[{\"id\":\"rs_1\",\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Think fast\"}]},{\"id\":\"m_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Hello world\"}]}],\"usage\":{\"input_tokens\":50,\"input_tokens_details\":{\"cached_tokens\":10},\"output_tokens\":20,\"output_tokens_details\":{\"reasoning_tokens\":5}}}}\n\n",
    );
    let server = TestServer::start(vec![Reply::sse(sse.as_bytes(), 17)]).await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();

    let foreign_assistant = Message {
        id: MessageId::new(),
        role: Role::Assistant,
        blocks: vec![
            Block::Thinking {
                text: "anthropic secret thought".into(),
            },
            Block::Opaque {
                family: "anthropic".into(),
                raw: json!({"type": "redacted_thinking", "data": "secret_blob"}),
            },
            Block::text("Previous answer"),
        ],
        origin: Some(Origin {
            family: "anthropic".into(),
            model: "claude-sonnet-5-5".into(),
            wire: json!([{"type": "redacted_thinking", "data": "secret_blob"}]),
        }),
        meta: MessageMeta::default(),
    };
    let multimodal_user = Message::user_blocks(vec![
        Block::text("See image and pdf"),
        Block::Image {
            source: ImageSource::Base64 {
                media_type: "image/png".into(),
                data: "AQID".into(),
            },
        },
        Block::Document {
            media_type: "application/pdf".into(),
            data: "JVBERg==".into(),
            name: Some("doc.pdf".into()),
        },
    ]);
    let tool_res = Message::tool_results(vec![Block::ToolResult {
        call_id: "call_img".into(),
        is_error: false,
        parts: vec![
            Part::text("ok"),
            Part::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "AQID".into(),
                },
            },
        ],
    }]);

    let request = ModelRequest::simple(
        "gpt-6-sol",
        Channel::Main,
        "help",
        vec![foreign_assistant, multimodal_user, tool_res],
    );
    let mut stream = provider
        .stream(request, CancellationToken::new())
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.unwrap());
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::Thinking { delta, .. } if delta == "Think "))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::Text { delta, .. } if delta == "Hello "))
    );
    let done = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::Done { completion } => Some(completion),
            _ => None,
        })
        .unwrap();
    assert_eq!(done.message.text(), "Hello world");
    assert_eq!(done.usage.input, Some(40));
    assert_eq!(done.usage.cache_read, Some(10));

    let sent_raw = String::from_utf8(server.requests()[0].body.clone()).unwrap();
    assert!(!sent_raw.contains("secret_blob"));
    assert!(!sent_raw.contains("anthropic secret thought"));
    assert!(sent_raw.contains("Previous answer"));
    assert!(sent_raw.contains("input_image"));
    assert!(sent_raw.contains("input_file"));
}

#[tokio::test]
async fn web_searches_are_counted_and_capped_by_their_most_uses() {
    use recode_core::ServerTool;

    let reply = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"web_search_call","id":"ws_1","status":"completed","action":{"type":"search","query":"rust"}},
        {"type":"web_search_call","id":"ws_2","status":"completed","action":{"type":"search","query":"tokio"}},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Found it."}]}
    ],"usage":{"input_tokens":10,"output_tokens":4}});
    let plain = json!({"status":"completed","model":"gpt-test","output":[
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Ok"}]}
    ],"usage":{"input_tokens":10,"output_tokens":4}});
    let server = TestServer::start(vec![
        Reply::json(200, &reply.to_string()),
        Reply::json(200, &plain.to_string()),
    ])
    .await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();
    let ask = |tools: Vec<ServerTool>| {
        let mut request =
            ModelRequest::simple("gpt-test", Channel::Main, "help", vec![Message::user("go")]);
        request.server_tools = tools;
        request
    };

    let searched = drain(
        provider
            .stream(
                ask(vec![
                    ServerTool::WebSearch { max_uses: Some(3) },
                    ServerTool::WebFetch { max_uses: Some(2) },
                ]),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    // Each search is billed on top of the tokens, so the reply says how many ran.
    assert_eq!(searched.usage.web_searches, Some(2));
    // OpenAI caps built-in tool calls for the whole reply, not per tool.
    assert_eq!(server.requests()[0].json()["max_tool_calls"], 5);

    let unbounded = drain(
        provider
            .stream(
                ask(vec![ServerTool::WebSearch { max_uses: None }]),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    // No search ran: a known zero, not an unknown.
    assert_eq!(unbounded.usage.web_searches, Some(0));
    assert!(server.requests()[1].json().get("max_tool_calls").is_none());
}
