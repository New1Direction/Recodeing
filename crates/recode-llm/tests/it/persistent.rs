//! Persistent mode of GPT-6.3 Astra, as developers.openai.com/api/docs/guides/persistent-reasoning describes it
//! (read on 2027-01-01), against a server on this machine. None of it was answered by OpenAI. With a ChatGPT plan
//! OpenAI refuses the mode, and that was tried.

use crate::common::{End, Reply, TestServer};
use recode_core::config::ConnectionKind;
use recode_core::{
    Block, CancellationToken, Channel, Completion, Effect, Effort, Message, MessageKind,
    ModelRequest, Origin, Provider, ServerTool, StopReason, ToolSpec,
};
use recode_llm::chatgpt::ChatGptProvider;
use recode_llm::chatgpt::testkit::{FakeOpenAi, sse};
use recode_llm::{ConnectionSpec, HttpOptions, OpenAiChatProvider, OpenAiResponsesProvider, drain};
use serde_json::{Value, json};
use std::time::Duration;

const MODEL: &str = "gpt-6.3-astra";

fn asked(messages: Vec<Message>) -> ModelRequest {
    let mut request = ModelRequest::simple(MODEL, Channel::Main, "help", messages);
    request.effort = Some(Effort::Persistent);
    request.show_thinking = true;
    request
        .server_tools
        .push(ServerTool::Clock { max_uses: None });
    request.tools.push(ToolSpec::builtin(
        "read_file",
        "Read a file",
        json!({"type":"object","properties":{"path":{"type":"string"}}}),
        Effect::ReadOnly,
    ));
    request
}

fn renewal() -> Value {
    json!({"type":"configuration_update","reasoning":{"experimental":{"persistent":{"deadline":"24h"}}}})
}

/// The first reply of a turn that goes on: when it must end, the time, a look at the clock, and a call.
fn working(call: &str) -> Value {
    json!({"status":"completed","model":MODEL,"output":[
        {"type":"reasoning_deadline","id":"rd_1","deadline":"2027-01-02T14:00:00Z","reason":"activated"},
        {"type":"current_time_reminder","id":"ctr_1","current_time":"2027-01-01T14:00:00Z"},
        {"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"encrypted"},
        {"type":"clock_call","id":"cc_1","call_id":"clock_1"},
        {"type":"clock_call_output","id":"cco_1","call_id":"clock_1","output":"2027-01-01T14:20:00Z"},
        {"type":"function_call","id":"fc_1","call_id":call,"name":"read_file","arguments":"{\"path\":\"x.txt\"}","status":"completed"}
    ],"usage":{"input_tokens":100,"output_tokens":10}})
}

fn answer(text: &str) -> Value {
    json!({"status":"completed","model":MODEL,"output":[
        {"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":text}]}
    ],"usage":{"input_tokens":120,"output_tokens":4}})
}

/// What each of `requests` was sent as, when the server answers with `replies`.
async fn sent(replies: &[Value], requests: Vec<ModelRequest>) -> Vec<(Value, Completion)> {
    let replies = replies
        .iter()
        .map(|reply| Reply::json(200, &reply.to_string()));
    let server = TestServer::start(replies.collect()).await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let provider = OpenAiResponsesProvider::new(spec, &HttpOptions::default()).unwrap();
    let mut out = Vec::new();
    for (at, request) in requests.into_iter().enumerate() {
        let events = provider.stream(request, CancellationToken::new()).await;
        let completion = drain(events.unwrap()).await.unwrap();
        out.push((server.requests()[at].json(), completion));
    }
    out
}

fn result(call: &str) -> Message {
    Message::tool_results(vec![Block::tool_result_text(call, "file contents", false)])
}

/// An assistant message as it was saved with the chat.
fn saved(reply: &Value, stop: StopReason) -> Message {
    let mut message = Message::assistant(vec![Block::text("saved")]);
    message.origin = Some(Origin {
        family: "openai-responses".into(),
        model: MODEL.into(),
        wire: reply["output"].clone(),
    });
    message.meta.stop = Some(stop);
    message
}

fn types(input: &Value) -> Vec<String> {
    let name = |item: &Value| {
        let role = item["role"].as_str();
        item["type"].as_str().or(role).unwrap_or("?").to_string()
    };
    input.as_array().unwrap().iter().map(name).collect()
}

#[tokio::test]
async fn it_is_asked_for_with_a_deadline_and_a_clock_and_without_an_effort() {
    let mut other = asked(vec![Message::user("go")]);
    other.effort = Some(Effort::Max);
    other.server_tools.clear();
    let mut held = asked(vec![Message::user("go")]);
    held.server_tools = vec![ServerTool::Clock { max_uses: Some(1) }];
    let requests = vec![asked(vec![Message::user("go")]), other, held];
    let replies = [answer("Done."), answer("Done."), answer("Done.")];
    let both = sent(&replies, requests).await;
    let body = &both[0].0;
    assert_eq!(
        body["reasoning"],
        json!({"experimental":{"persistent":{"deadline":"24h"}},"summary":"auto"})
    );
    assert_eq!(body["tools"][0]["name"], "read_file");
    assert_eq!(body["tools"][1], json!({"type":"clock"}));
    assert_eq!(body["tools"].as_array().unwrap().len(), 2);
    assert!(body.get("max_tool_calls").is_none());
    assert_eq!(body["store"], false);
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    let other = &both[1].0;
    assert_eq!(
        other["reasoning"],
        json!({"effort":"max","summary":"auto"}),
        "the other levels are asked for as before"
    );
    assert_eq!(other["tools"].as_array().unwrap().len(), 1);
    let held = &both[2].0;
    assert_eq!(held["tools"], body["tools"]);
    assert_eq!(
        held["max_tool_calls"], 1,
        "under a spending limit each look at the clock counts"
    );
}

#[tokio::test]
async fn while_it_works_the_deadline_stays_and_what_came_back_goes_back_as_it_was() {
    let first = asked(vec![Message::user("go")]);
    let mut second = first.clone();
    second
        .messages
        .push(saved(&working("call_1"), StopReason::ToolUse));
    second.messages.push(result("call_1"));
    second
        .messages
        .push(Message::user("and y too").with_kind(MessageKind::PunchIn));
    let both = sent(&[working("call_1"), answer("Done.")], vec![first, second]).await;
    let reply = &both[0].1;
    assert_eq!(reply.stop, StopReason::ToolUse);
    assert_eq!(reply.message.tool_calls().len(), 1, "the clock is OpenAI's");
    assert_eq!(reply.message.tool_calls()[0].name, "read_file");
    let input = &both[1].0["input"];
    assert_eq!(input[0]["role"], "developer");
    assert_eq!(
        input.as_array().unwrap()[2..8],
        working("call_1")["output"].as_array().unwrap()[..]
    );
    assert_eq!(
        types(input)[8..],
        ["function_call_output", "user"],
        "a word in between does not give it more time"
    );
    assert_eq!(both[1].0["tools"], both[0].0["tools"]);
    assert_eq!(both[1].0["reasoning"], both[0].0["reasoning"]);
}

#[tokio::test]
async fn a_message_after_an_unfinished_turn_gives_it_the_whole_time_again() {
    let unfinished = vec![
        Message::user("go"),
        saved(&working("call_1"), StopReason::ToolUse),
        result("call_1"),
        Message::user("go on"),
    ];
    let mut later = unfinished.clone();
    later.push(saved(&working("call_2"), StopReason::ToolUse));
    later.push(result("call_2"));
    let mut lower = asked(unfinished.clone());
    lower.effort = Some(Effort::High);
    lower.server_tools.clear();
    let replies = [answer("1"), answer("2"), answer("3")];
    let all = sent(&replies, vec![asked(unfinished), asked(later), lower]).await;
    let input = all[0].0["input"].as_array().unwrap();
    assert_eq!(input[0]["role"], "developer");
    assert_eq!(input[8]["type"], "function_call_output");
    assert_eq!(input[9], renewal(), "after the result, before the message");
    assert_eq!(input[10], json!({"role":"user","content":"go on"}));
    assert_eq!(input.len(), 11);
    let next = all[1].0["input"].as_array().unwrap();
    assert_eq!(
        next[..11],
        input[..],
        "a later request begins as this one did"
    );
    assert!(!next[11..].contains(&renewal()));
    let lower = types(&all[2].0["input"]);
    assert!(
        !lower.contains(&"configuration_update".to_string()),
        "it would turn persistent mode on again: {lower:?}"
    );
}

#[tokio::test]
async fn a_message_after_an_answer_needs_no_word_about_the_time() {
    let mut first = working("call_1");
    first["output"].as_array_mut().unwrap().truncate(3);
    let words = answer("Done.")["output"][0].clone();
    first["output"].as_array_mut().unwrap().push(words);
    let finished = vec![
        Message::user("go"),
        saved(&first, StopReason::EndTurn),
        Message::user("and now y"),
    ];
    // Nothing of an earlier time is left: the chat was shortened, or another model began it.
    let without = vec![
        Message::user("go"),
        Message::assistant(vec![Block::text("half")]),
        Message::user("go on"),
    ];
    let requests = vec![asked(finished), asked(without)];
    for (body, _) in sent(&[answer("1"), answer("2")], requests).await {
        let input = types(&body["input"]);
        assert!(
            !input.contains(&"configuration_update".to_string()),
            "OpenAI begins the 24 hours by itself: {input:?}"
        );
    }
}

#[tokio::test]
async fn a_reply_that_ran_out_of_time_says_so_and_does_not_end_the_chat() {
    let mut late = working("call_1");
    late["status"] = json!("incomplete");
    late["incomplete_details"] = json!({"reason":"reasoning_deadline_exceeded"});
    // It was still thinking, and was told the time once more.
    late["output"].as_array_mut().unwrap().truncate(5);
    for item in [
        json!({"type":"reasoning","id":"rs_2","summary":[],"encrypted_content":"more"}),
        json!({"type":"current_time_reminder","id":"ctr_2","current_time":"2027-01-02T14:00:01Z"}),
        json!({"type":"reasoning","id":"rs_3","summary":[],"encrypted_content":"more"}),
    ] {
        late["output"].as_array_mut().unwrap().push(item);
    }
    let first = asked(vec![Message::user("go")]);
    let mut second = first.clone();
    let stop = StopReason::Other {
        name: "reasoning_deadline_exceeded".into(),
    };
    second.messages.push(saved(&late, stop.clone()));
    second.messages.push(Message::user("go on"));
    let both = sent(&[late.clone(), answer("Done.")], vec![first, second]).await;
    assert_eq!(both[0].1.stop, stop);
    let input = &both[1].0["input"];
    assert_eq!(
        types(input),
        [
            "developer",
            "user",
            "reasoning_deadline",
            "current_time_reminder",
            "reasoning",
            "clock_call",
            "clock_call_output",
            "configuration_update",
            "user"
        ],
        "what it was still thinking is no answer and stays here"
    );
}

/// What a signed-in ChatGPT plan was sent for `request`, answered with the finished `item`.
async fn on_the_plan(request: ModelRequest, item: Value) -> (Value, Completion) {
    let fake = FakeOpenAi::start().await;
    let dir = tempfile::TempDir::new().unwrap();
    let auth = crate::chatgpt::auth_at(&fake, &dir);
    crate::chatgpt::sign_in(&fake, &auth).await.unwrap();
    let stream = sse(&[
        json!({"type":"response.created","response":{"id":"resp_1","model":MODEL,"status":"in_progress"}}),
        json!({"type":"response.output_item.added","output_index":0,"item":item}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"id":"resp_1","model":MODEL,"status":"completed","output":[item],"usage":{"input_tokens":5,"output_tokens":5}}}),
    ]);
    fake.with(|state| state.responses = (200, "text/event-stream".into(), stream));
    let provider = ChatGptProvider::new(auth, &HttpOptions::default()).unwrap();
    let events = provider.stream(request, CancellationToken::new()).await;
    let completion = drain(events.unwrap()).await.unwrap();
    (fake.api_requests()[0].json(), completion)
}

#[tokio::test]
async fn a_plan_gets_the_tools_in_one_group_and_the_search_beside_it() {
    // Another model made the first call, so that it has to be written anew.
    let mut request = asked(vec![
        Message::user("go"),
        Message::assistant(vec![Block::ToolCall {
            id: "call_0".into(),
            name: "read_file".into(),
            input: json!({"path":"a"}),
        }]),
        result("call_0"),
    ]);
    request.effort = Some(Effort::High);
    request.server_tools = vec![ServerTool::WebSearch { max_uses: Some(3) }];
    let call = json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","namespace":"recodeing","arguments":"{\"path\":\"x\"}","status":"completed"});
    let (body, reply) = on_the_plan(request.clone(), call.clone()).await;
    let tools = body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2, "{tools:?}");
    assert_eq!(tools[0]["type"], "namespace");
    assert_eq!(tools[0]["name"], "recodeing");
    assert!(!tools[0]["description"].as_str().unwrap().is_empty());
    let inside = tools[0]["tools"].as_array().unwrap();
    assert_eq!(inside.len(), 1);
    assert_eq!(inside[0]["type"], "function");
    assert_eq!(inside[0]["name"], "read_file");
    assert_eq!(tools[1], json!({"type":"web_search"}));
    assert_eq!(body["reasoning"]["effort"], "high");
    assert_eq!(body["input"][2]["namespace"], "recodeing");

    assert_eq!(reply.stop, StopReason::ToolUse);
    assert_eq!(reply.message.tool_calls()[0].name, "read_file");
    request.messages.push(reply.message);
    request.messages.push(result("call_1"));
    let (body, _) = on_the_plan(request, answer("Done.")["output"][0].clone()).await;
    assert_eq!(body["input"][4], call, "it goes back as it came");
    assert_eq!(body["tools"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_plan_without_tools_gets_no_empty_group() {
    let mut request = asked(vec![Message::user("go")]);
    request.tools.clear();
    request.server_tools.clear();
    request.effort = None;
    let (body, _) = on_the_plan(request, answer("Done.")["output"][0].clone()).await;
    assert_eq!(body["tools"], json!([]));
}

#[tokio::test]
async fn only_an_api_key_of_openai_has_it_and_only_for_this_model() {
    let spec = |kind| {
        ConnectionSpec::new("openai", kind, "http://127.0.0.1:9")
            .with_key("OPENAI_API_KEY", Some("test-key"))
    };
    let options = HttpOptions::default();
    let key = OpenAiResponsesProvider::new(spec(ConnectionKind::OpenaiResponses), &options);
    let chat = OpenAiChatProvider::new(spec(ConnectionKind::OpenaiChat), &options);
    let (key, chat) = (key.unwrap(), chat.unwrap());
    let fake = FakeOpenAi::start().await;
    let dir = tempfile::TempDir::new().unwrap();
    let plan = ChatGptProvider::new(crate::chatgpt::auth_at(&fake, &dir), &options).unwrap();
    let has = |provider: &dyn Provider, model: &str| {
        let efforts = provider.caps(model).efforts;
        efforts.contains(&Effort::Persistent)
    };
    assert!(has(&key, MODEL));
    // OpenAI says HTTP 400 to it, "Unsupported tool type: clock", and without the clock it says HTTP 400 too: "Include a
    // hosted clock" (tried with a plan on 2027-01-01).
    assert!(!has(&plan, MODEL));
    let mut others = key.caps(MODEL).efforts;
    others.retain(|effort| *effort != Effort::Persistent);
    assert_eq!(plan.caps(MODEL).efforts, others);
    assert!(!has(&key, "gpt-6-astra"));
    assert!(!has(&plan, "gpt-6.1-sol"));
    assert!(!has(&chat, MODEL), "a chat server has no such setting");
    assert!(!has(&chat, "openai/gpt-6.3-astra"));
}

/// OpenAI sends `keepalive` events while nothing else happens (developers.openai.com/api/docs/guides/background, read on
/// 2027-01-01), for example while the model waits for a long build.
#[tokio::test]
async fn a_model_that_waits_is_not_given_up_while_the_line_is_alive() {
    let event = |value: Value| format!("data: {value}\n\n").into_bytes();
    let alive = event(json!({"type":"keepalive","sequence_number":3}));
    let mut chunks = vec![alive; 8];
    chunks.push(event(
        json!({"type":"response.completed","response":answer("Built.")}),
    ));
    let pause = Duration::from_millis(100);
    let reply = Reply::Stream {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        chunks,
        delay: pause,
        end: End::Clean,
    };
    let server = TestServer::start(vec![reply]).await;
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, server.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    let options = HttpOptions {
        idle_timeout: pause * 4,
        ..HttpOptions::default()
    };
    let provider = OpenAiResponsesProvider::new(spec, &options).unwrap();
    let request = asked(vec![Message::user("build it")]);
    let events = provider.stream(request, CancellationToken::new()).await;
    let completion = drain(events.unwrap()).await.unwrap();
    assert_eq!(completion.message.text(), "Built.");
}
