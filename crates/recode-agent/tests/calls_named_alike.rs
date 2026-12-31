//! Services that name the calls of every reply alike. A conversation, its journal and the next request tell calls apart by
//! their ids, so each has to get one of its own.

use recode_agent::Agent;
use recode_core::Provider;
use recode_core::config::ConnectionKind;
use recode_llm::{ConnectionSpec, GeminiProvider, HttpOptions, OpenAiChatProvider};
use recode_store::{RunState, Store};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::sync::Arc;
use test_server::{Reply, TestServer};

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

/// Has an agent read three files one after the other, each because of a reply of its own, and then a second time in a
/// second turn. Gives what the service was sent.
async fn reads_file_after_file(
    replies: Vec<Reply>,
    provider: impl FnOnce(String) -> Arc<dyn Provider>,
) -> Vec<Value> {
    let server = TestServer::start(replies).await;
    let dir = tempfile::tempdir().unwrap();
    for name in ["one", "two", "three"] {
        fs::write(
            dir.path().join(format!("{name}.txt")),
            format!("this is {name}\n"),
        )
        .unwrap();
    }
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = provider(server.url());
    let mut agent = Agent::new(provider, "some-model", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent.turn("Read them", |_| {}).await.unwrap();
    agent.turn("Once more", |_| {}).await.unwrap();

    let runs = store.runs(&take).unwrap();
    assert!(runs.iter().all(|run| run.state == RunState::Finished));
    let calls: Vec<_> = runs
        .iter()
        .flat_map(|run| store.tool_calls(&run.id).unwrap())
        .map(|call| call.call_id)
        .collect();
    let own: HashSet<_> = calls.iter().collect();
    assert_eq!((calls.len(), own.len()), (4, 4), "{calls:?}");
    server
        .requests()
        .iter()
        .map(|request| request.json())
        .collect()
}

#[tokio::test]
async fn gemini_uses_tools_more_than_once_in_a_turn() {
    let reply = |part: Value| {
        let said = json!({"candidates": [{"content": {"role": "model", "parts": [part]}, "finishReason": "STOP"}]});
        Reply::sse(format!("data: {said}\n\n").as_bytes(), 4096)
    };
    let read = |name: &str| {
        reply(
            json!({"functionCall": {"name": "read_file", "args": {"path": format!("{name}.txt")}}}),
        )
    };
    let done = || reply(json!({"text": "Done."}));
    let replies = vec![
        read("one"),
        read("two"),
        read("three"),
        done(),
        read("one"),
        done(),
    ];
    let asked = reads_file_after_file(replies, |url| {
        let spec = ConnectionSpec::new("gemini", ConnectionKind::Gemini, url)
            .with_key("GEMINI_API_KEY", Some("test-key"));
        Arc::new(GeminiProvider::new(spec, &HttpOptions::default()).unwrap())
    })
    .await;
    let last = asked[3]["contents"].to_string();
    for name in ["this is one", "this is two", "this is three"] {
        assert!(last.contains(name), "{last}");
    }
}

#[tokio::test]
async fn a_service_that_counts_its_calls_from_one_again_can_use_tools_more_than_once() {
    let reply = |message: Value, stop: &str| {
        let said = json!({"model": "some-model", "choices": [{"index": 0, "message": message, "finish_reason": stop}]});
        Reply::json(200, &said.to_string())
    };
    let read = |name: &str| {
        let arguments = json!({"path": format!("{name}.txt")}).to_string();
        let call = json!({"id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": arguments}});
        reply(
            json!({"role": "assistant", "content": null, "tool_calls": [call]}),
            "tool_calls",
        )
    };
    let streamed = |name: &str| {
        let arguments = json!({"path": format!("{name}.txt")}).to_string();
        let call = json!({"index": 0, "id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": ""}});
        let more = json!({"index": 0, "id": "call_1", "function": {"arguments": arguments}});
        let part = |delta: Value, stop: Value| {
            let said = json!({"model": "some-model", "choices": [{"index": 0, "delta": delta, "finish_reason": stop}]});
            format!("data: {said}\n\n")
        };
        let text = part(
            json!({"role": "assistant", "tool_calls": [call]}),
            Value::Null,
        ) + &part(json!({"tool_calls": [more]}), Value::Null)
            + &part(json!({}), json!("tool_calls"))
            + "data: [DONE]\n\n";
        Reply::sse(text.as_bytes(), 4096)
    };
    let done = || reply(json!({"role": "assistant", "content": "Done."}), "stop");
    let replies = vec![
        read("one"),
        streamed("two"),
        read("three"),
        done(),
        streamed("one"),
        done(),
    ];
    let asked = reads_file_after_file(replies, |url| {
        let spec = ConnectionSpec::new("local", ConnectionKind::OpenaiChat, url)
            .with_key("LOCAL_API_KEY", Some("test-key"));
        Arc::new(OpenAiChatProvider::new(spec, &HttpOptions::default()).unwrap())
    })
    .await;
    // Each result goes to the call that asked for it, by the id which that call has in the same request.
    let messages = asked[5]["messages"].as_array().unwrap();
    let mut asked_for = Vec::new();
    let mut answered = Vec::new();
    for message in messages {
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            asked_for.push(call["id"].as_str().unwrap());
        }
        if message["role"] == "tool" {
            answered.push(message["tool_call_id"].as_str().unwrap());
        }
    }
    assert_eq!(asked_for, answered);
    assert_eq!(
        asked_for[0], "call_1",
        "the first keeps the id it was given"
    );
}
