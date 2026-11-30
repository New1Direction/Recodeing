use crate::common::{Reply, TestServer};
use recode_core::config::ConnectionKind;
use recode_core::{
    Block, CancellationToken, Channel, Effect, Message, ModelRequest, Provider, StopReason,
    ToolSpec,
};
use recode_llm::{ConnectionSpec, HttpOptions, OpenAiChatProvider, drain};
use serde_json::json;

#[tokio::test]
async fn keyless_chat_round_trip_replays_the_original_assistant_and_tool_result() {
    let assistant = json!({"role":"assistant", "content":null, "tool_calls":[
        {"id":"call_1", "type":"function", "function":{"name":"read_file", "arguments":"{\"path\":\"x.txt\"}"}}
    ], "vendor_extension":{"opaque":"kept"}});
    let first = json!({"model":"fixture-model", "choices":[{"index":0, "finish_reason":"tool_calls", "message":assistant}],
        "usage":{"prompt_tokens":100,"prompt_tokens_details":{"cached_tokens":40},"completion_tokens":10}});
    let second = json!({"model":"fixture-model", "choices":[{"index":0,"finish_reason":"stop",
        "message":{"role":"assistant","content":"Finished."}}]});
    let server = TestServer::start(vec![
        Reply::json(200, &first.to_string()),
        Reply::json(200, &second.to_string()),
    ])
    .await;
    let spec = ConnectionSpec::new(
        "local",
        ConnectionKind::OpenaiChat,
        format!("{}/v1", server.url()),
    );
    let provider = OpenAiChatProvider::new(spec, &HttpOptions::default()).unwrap();
    let mut request = ModelRequest::simple(
        "fixture-model",
        Channel::Main,
        "help",
        vec![Message::user("Read x")],
    );
    request.tools.push(ToolSpec::builtin(
        "read_file",
        "Read a file",
        json!({"type":"object"}),
        Effect::ReadOnly,
    ));
    let response = drain(
        provider
            .stream(request.clone(), CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(response.stop, StopReason::ToolUse);
    assert_eq!(response.usage.input, Some(60));
    assert_eq!(response.usage.cache_read, Some(40));
    assert_eq!(
        response.message.tool_calls()[0].input,
        json!({"path":"x.txt"})
    );
    request.messages.push(response.message);
    request
        .messages
        .push(Message::tool_results(vec![Block::tool_result_text(
            "call_1",
            "file contents",
            false,
        )]));
    request.messages.push(Message::user("also check y"));
    let response = drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(response.stop, StopReason::EndTurn);
    assert_eq!(response.message.text(), "Finished.");
    assert_eq!(response.usage.input, None);
    let sent = server.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].path, "/v1/chat/completions");
    assert_eq!(sent[0].header("authorization"), None);
    let initial = sent[0].json();
    assert_eq!(initial["stream"], true);
    assert_eq!(initial["stream_options"]["include_usage"], true);
    assert_eq!(initial["tools"][0]["function"]["name"], "read_file");
    let follow_up = sent[1].json();
    assert_eq!(follow_up["messages"][2], assistant);
    assert_eq!(follow_up["messages"][3]["role"], "tool");
    assert_eq!(follow_up["messages"][3]["tool_call_id"], "call_1");
    assert_eq!(follow_up["messages"][3]["content"], "file contents");
    assert_eq!(follow_up["messages"][4]["content"], "also check y");
}

#[tokio::test]
async fn truncated_or_malformed_tool_input_is_never_offered_to_run() {
    for (reason, arguments) in [("length", "{}"), ("tool_calls", "{bad")] {
        let reply = json!({"model":"fixture-model", "choices":[{"index":0,"finish_reason":reason,
        "message":{"role":"assistant","content":null,"tool_calls":[
            {"id":"call_1","type":"function","function":{"name":"write_file","arguments":arguments}}
        ]}}]});
        let server = TestServer::start(vec![Reply::json(200, &reply.to_string())]).await;
        let spec = ConnectionSpec::new("local", ConnectionKind::OpenaiChat, server.url());
        let provider = OpenAiChatProvider::new(spec, &HttpOptions::default()).unwrap();
        let request = ModelRequest::simple(
            "fixture-model",
            Channel::Main,
            "help",
            vec![Message::user("go")],
        );
        let response = drain(
            provider
                .stream(request, CancellationToken::new())
                .await
                .unwrap(),
        )
        .await
        .unwrap();
        assert!(recode_llm::check_tool_calls(&response).run.is_empty());
        assert_eq!(server.hits(), 1);
    }
}

#[tokio::test]
async fn custom_auth_header_is_sent_without_a_second_credential() {
    let reply = json!({"model":"fixture-model", "choices":[{"index":0,"finish_reason":"stop",
        "message":{"role":"assistant","content":"Done"}}]});
    let server = TestServer::start(vec![Reply::json(200, &reply.to_string())]).await;
    let spec = ConnectionSpec::new("proxy", ConnectionKind::OpenaiChat, server.url())
        .with_key("FIXTURE_KEY", Some("fixture-key"))
        .with_header("x-api-key", "fixture-header");
    let provider = OpenAiChatProvider::new(spec, &HttpOptions::default()).unwrap();
    let request = ModelRequest::simple(
        "fixture-model",
        Channel::Main,
        "help",
        vec![Message::user("go")],
    );
    drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    let sent = server.requests();
    assert_eq!(sent[0].header("x-api-key"), Some("fixture-header"));
    assert_eq!(sent[0].header("authorization"), None);
}

#[tokio::test]
async fn malformed_or_ambiguous_replies_stop_without_another_request() {
    let call =
        json!({"id":"call_1","type":"function","function":{"name":"write_file","arguments":"{}"}});
    let cases = [
        json!({"model":"fixture-model","choices":[]}),
        json!({"model":"fixture-model","choices":[{"finish_reason":"stop","message":{"role":"user","content":"not an assistant"}}]}),
        json!({"model":"fixture-model","choices":[{"finish_reason":null,"message":{"role":"assistant","content":"unfinished"}}]}),
        json!({"model":"fixture-model","choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[call.clone(),call.clone()]}}]}),
        json!({"model":"fixture-model","choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[]}}]}),
        json!({"model":"fixture-model","choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"text"}}],
            "usage":{"prompt_tokens":1,"prompt_tokens_details":{"cached_tokens":2}}}),
    ];
    for reply in cases {
        let server = TestServer::start(vec![Reply::json(200, &reply.to_string())]).await;
        let spec = ConnectionSpec::new("local", ConnectionKind::OpenaiChat, server.url());
        let provider = OpenAiChatProvider::new(spec, &HttpOptions::default()).unwrap();
        let request = ModelRequest::simple(
            "fixture-model",
            Channel::Main,
            "help",
            vec![Message::user("go")],
        );
        assert!(
            provider
                .stream(request, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(server.hits(), 1);
    }
}

#[tokio::test]
async fn provider_refusal_cannot_authorize_its_tool_calls() {
    let reply = json!({"model":"fixture-model", "choices":[{"finish_reason":"tool_calls",
    "message":{"role":"assistant", "refusal":"No", "tool_calls":[
        {"id":"call_1","type":"function","function":{"name":"write_file","arguments":"{}"}}
    ]}}]});
    let server = TestServer::start(vec![Reply::json(200, &reply.to_string())]).await;
    let provider = OpenAiChatProvider::new(
        ConnectionSpec::new("local", ConnectionKind::OpenaiChat, server.url()),
        &HttpOptions::default(),
    )
    .unwrap();
    let request = ModelRequest::simple(
        "fixture-model",
        Channel::Main,
        "help",
        vec![Message::user("go")],
    );
    let response = drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert!(matches!(response.stop, StopReason::Refusal { .. }));
    assert!(recode_llm::check_tool_calls(&response).run.is_empty());
}

#[tokio::test]
async fn a_content_filter_without_text_is_reported_as_a_refusal() {
    let reply = json!({"model":"fixture-model", "choices":[{"finish_reason":"content_filter",
        "message":{"role":"assistant", "content":null}}]});
    let server = TestServer::start(vec![Reply::json(200, &reply.to_string())]).await;
    let provider = OpenAiChatProvider::new(
        ConnectionSpec::new("local", ConnectionKind::OpenaiChat, server.url()),
        &HttpOptions::default(),
    )
    .unwrap();
    let request = ModelRequest::simple(
        "fixture-model",
        Channel::Main,
        "help",
        vec![Message::user("go")],
    );
    let response = drain(
        provider
            .stream(request, CancellationToken::new())
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert!(matches!(response.stop, StopReason::Refusal { .. }));
    assert!(recode_llm::check_tool_calls(&response).run.is_empty());
}

#[tokio::test]
async fn unsupported_controls_and_missing_credentials_fail_before_sending() {
    let server = TestServer::start(vec![]).await;
    let spec = ConnectionSpec::new("gateway", ConnectionKind::OpenaiChat, server.url())
        .with_key("GATEWAY_TEST_KEY", None);
    let provider = OpenAiChatProvider::new(spec, &HttpOptions::default()).unwrap();
    let mut request = ModelRequest::simple(
        "fixture-model",
        Channel::Main,
        "help",
        vec![Message::user("go")],
    );
    assert!(matches!(
        provider
            .stream(request.clone(), CancellationToken::new())
            .await,
        Err(recode_core::LlmError::NoCredentials { .. })
    ));
    let local = OpenAiChatProvider::new(
        ConnectionSpec::new("local", ConnectionKind::OpenaiChat, server.url()),
        &HttpOptions::default(),
    )
    .unwrap();
    request.tempo = recode_core::Tempo::Brisk;
    assert!(
        local
            .stream(request.clone(), CancellationToken::new())
            .await
            .is_err()
    );
    request.tempo = recode_core::Tempo::Steady;
    request
        .messages
        .push(Message::user_blocks(vec![Block::Document {
            media_type: "application/pdf".into(),
            data: "aGVsbG8=".into(),
            name: Some("a.pdf".into()),
        }]));
    assert!(
        local
            .stream(request, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(server.hits(), 0);
}

#[tokio::test]
async fn a_lost_response_is_not_retried() {
    let server = TestServer::start(vec![Reply::HangUp]).await;
    let provider = OpenAiChatProvider::new(
        ConnectionSpec::new("local", ConnectionKind::OpenaiChat, server.url()),
        &HttpOptions::default(),
    )
    .unwrap();
    let request = ModelRequest::simple(
        "fixture-model",
        Channel::Main,
        "help",
        vec![Message::user("go")],
    );
    assert!(
        provider
            .stream(request, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn sse_streams_reasoning_text_tool_calls_and_images() {
    use futures_util::StreamExt;
    use recode_core::{Effort, ImageSource, StreamEvent};

    let sse = concat!(
        "data: {\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"Thinking...\"}}]}\n\n",
        "data: {\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Checking \"}}]}\n\n",
        "data: {\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"repo.\"}}]}\n\n",
        "data: {\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_42\",\"type\":\"function\",\"function\":{\"name\":\"list_symbols\",\"arguments\":\"{\\\"path\\\":\\\"\"}}]}}]}\n\n",
        "data: {\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"src\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"model\":\"gpt-4o\",\"choices\":[],\"usage\":{\"prompt_tokens\":50,\"prompt_tokens_details\":{\"cached_tokens\":10},\"completion_tokens\":20,\"completion_tokens_details\":{\"reasoning_tokens\":7}}}\n\n",
        "data: [DONE]\n\n"
    );
    let server = TestServer::start(vec![Reply::sse(sse.as_bytes(), 23)]).await;
    let provider = OpenAiChatProvider::new(
        ConnectionSpec::new("openrouter", ConnectionKind::OpenaiChat, server.url()),
        &HttpOptions::default(),
    )
    .unwrap();
    let mut request = ModelRequest::simple(
        "gpt-4o",
        Channel::Main,
        "sys",
        vec![Message::user_blocks(vec![
            Block::text("Inspect this screenshot"),
            Block::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                },
            },
        ])],
    );
    request.effort = Some(Effort::High);
    request.show_thinking = true;

    let mut stream = provider
        .stream(request, CancellationToken::new())
        .await
        .unwrap();
    let mut saw_thinking = false;
    let mut saw_text = String::new();
    let mut done = None;
    while let Some(item) = stream.next().await {
        match item.unwrap() {
            StreamEvent::Thinking { delta, .. } => {
                assert_eq!(delta, "Thinking...");
                saw_thinking = true;
            }
            StreamEvent::Text { delta, .. } => saw_text.push_str(&delta),
            StreamEvent::Done { completion } => done = Some(*completion),
            _ => {}
        }
    }
    assert!(saw_thinking);
    assert_eq!(saw_text, "Checking repo.");
    let completion = done.expect("completion");
    assert_eq!(completion.stop, StopReason::ToolUse);
    assert_eq!(completion.usage.input, Some(40));
    assert_eq!(completion.usage.cache_read, Some(10));
    assert_eq!(completion.usage.output, Some(20));
    assert_eq!(completion.usage.reasoning, Some(7));
    assert_eq!(completion.message.tool_calls().len(), 1);
    assert_eq!(completion.message.tool_calls()[0].name, "list_symbols");
    assert_eq!(
        completion.message.tool_calls()[0].input,
        json!({"path": "src"})
    );

    let req = &server.requests()[0];
    let sent = req.json();
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["reasoning_effort"], "high");
    assert_eq!(sent["messages"][1]["content"][1]["type"], "image_url");
    assert_eq!(
        sent["messages"][1]["content"][1]["image_url"]["url"],
        "data:image/png;base64,AAAA"
    );
}
