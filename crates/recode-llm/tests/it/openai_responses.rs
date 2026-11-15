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
async fn unsupported_reasoning_and_tempo_fail_before_any_request_is_sent() {
    use recode_core::Tempo;

    let server = TestServer::start(vec![]).await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();
    let mut request =
        ModelRequest::simple("gpt-test", Channel::Main, "help", vec![Message::user("go")]);
    request.show_thinking = true;
    assert!(
        provider
            .stream(request.clone(), CancellationToken::new())
            .await
            .is_err()
    );
    request.show_thinking = false;
    request.tempo = Tempo::Brisk;
    assert!(
        provider
            .stream(request, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(server.requests().is_empty());
}
