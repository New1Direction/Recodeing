use super::*;
use crate::sse::{SseFrame, SsePayload};
use recode_core::{Channel, SystemPart};

#[test]
fn only_a_server_on_this_machine_is_judged_for_a_cut_request() {
    // Hosted services report their own counts (caching, compression) and error on overflow;
    // the silent cut is a local server's.
    for url in [
        "http://localhost:11434/v1",
        "http://LOCALHOST:11434",
        "http://127.0.0.1:1234/v1",
        "http://127.1.2.3:8080/v1",
        "http://[::1]:8080/v1",
    ] {
        assert!(is_on_this_machine(url), "{url}");
    }
    for url in [
        "https://openrouter.ai/api/v1",
        "https://api.openai.com/v1",
        "https://api.deepseek.com/v1",
        "http://192.168.1.5:11434/v1",
        "http://localhost.example.com/v1",
        "not a url",
    ] {
        assert!(!is_on_this_machine(url), "{url}");
    }
    let cut = Usage {
        input: Some(2_050),
        ..Usage::default()
    };
    assert!(check_whole_request_read(Some(5_000), &cut).is_err());
    assert!(check_whole_request_read(None, &cut).is_ok());
}

#[test]
fn openrouter_anthropic_preserves_coalesced_cache_control() {
    let mut req = ModelRequest::simple(
        "anthropic/claude-sonnet-4-5",
        Channel::Main,
        "base",
        vec![Message::user("hi")],
    );
    req.system = vec![
        SystemPart::stable("static-a"),
        SystemPart::stable("static-b"),
        SystemPart::volatile("dynamic"),
    ];
    assert!(is_openrouter_anthropic(
        "https://openrouter.ai/api/v1",
        &req.model
    ));
    let body = request_body(&req, true).unwrap();
    let content = body["messages"][0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["text"], "static-a\n\nstatic-b");
    assert_eq!(content[0]["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(content[1]["text"], "dynamic");
    assert!(content[1].get("cache_control").is_none());

    let plain = request_body(&req, false).unwrap();
    assert_eq!(
        plain["messages"][0]["content"],
        "static-a\n\nstatic-b\n\ndynamic"
    );
}

#[test]
fn deepseek_stream_preserves_reasoning_content_parallel_tool_calls_and_cache_hits() {
    let mut decoder = OpenAiChatDecoder::new("deepseek-flash", None);
    let mut events = Vec::new();
    let chunks = [
        json!({
            "model": "deepseek-flash",
            "choices": [{
                "index": 0,
                "delta": { "role": "assistant", "reasoning_content": "Inspect both files in parallel." }
            }]
        }),
        json!({
            "model": "deepseek-flash",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [
                        { "index": 0, "id": "call_a", "type": "function", "function": { "name": "read", "arguments": "{\"path\":\"a.rs\"}" } },
                        { "index": 1, "id": "call_b", "type": "function", "function": { "name": "read", "arguments": "{\"path\":\"b.rs\"}" } }
                    ]
                }
            }]
        }),
        json!({
            "model": "deepseek-flash",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
            "usage": {
                "prompt_tokens": 1000,
                "completion_tokens": 250,
                "prompt_cache_hit_tokens": 800,
                "prompt_cache_miss_tokens": 200
            }
        }),
    ];
    for chunk in chunks {
        decoder
            .frame(
                SseFrame {
                    event: None,
                    data: String::new(),
                    id: None,
                    retry_ms: None,
                    payload: SsePayload::Json(chunk),
                },
                &mut events,
            )
            .unwrap();
    }
    decoder
        .frame(
            SseFrame {
                event: None,
                data: String::new(),
                id: None,
                retry_ms: None,
                payload: SsePayload::Done,
            },
            &mut events,
        )
        .unwrap();

    let completion = events
        .into_iter()
        .find_map(|e| match e {
            StreamEvent::Done { completion } => Some(*completion),
            _ => None,
        })
        .expect("completion event");
    // DeepSeek cache hit tokens are deducted from fresh prompt input.
    assert_eq!(completion.usage.input, Some(200));
    assert_eq!(completion.usage.cache_read, Some(800));
    assert_eq!(completion.usage.output, Some(250));
    // Streaming origin wire retains reasoning_content + both parallel tool calls for next turn replay.
    let origin = completion.message.origin.as_ref().expect("origin");
    assert_eq!(
        origin.wire["reasoning_content"],
        "Inspect both files in parallel."
    );
    assert_eq!(origin.wire["tool_calls"].as_array().unwrap().len(), 2);

    // Replaying into the next turn preserves reasoning_content both with and without origin.
    let mut no_origin = completion.message.clone();
    no_origin.origin = None;
    let req = ModelRequest::simple(
        "deepseek-flash",
        Channel::Main,
        "sys",
        vec![Message::user("go"), completion.message, no_origin],
    );
    let body = request_body(&req, false).unwrap();
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(
        msgs[2]["reasoning_content"],
        "Inspect both files in parallel."
    );
    assert_eq!(
        msgs[3]["reasoning_content"],
        "Inspect both files in parallel."
    );

    // Once a new user turn starts, prior turns' reasoning_content is stripped to save tokens.
    let multi_turn = ModelRequest::simple(
        "deepseek-flash",
        Channel::Main,
        "sys",
        vec![
            Message::user("turn 1"),
            Message::assistant(vec![
                Block::Thinking {
                    text: "old chain of thought".into(),
                },
                Block::Text {
                    text: "done turn 1".into(),
                },
            ]),
            Message::user("turn 2"),
            Message::assistant(vec![
                Block::Thinking {
                    text: "active chain of thought".into(),
                },
                Block::Text {
                    text: "working".into(),
                },
            ]),
        ],
    );
    let mt_body = request_body(&multi_turn, false).unwrap();
    let mt_msgs = mt_body["messages"].as_array().unwrap();
    assert!(mt_msgs[2].get("reasoning_content").is_none());
    assert_eq!(mt_msgs[4]["reasoning_content"], "active chain of thought");
}

#[test]
fn openrouter_anthropic_marks_last_tool_and_rolling_message_tail_for_caching() {
    let mut req = ModelRequest::simple(
        "anthropic/claude-sonnet-5-5",
        Channel::Main,
        "sys",
        vec![
            Message::user("fix bug"),
            Message::assistant(vec![Block::Text {
                text: "checking".into(),
            }]),
            Message::user("continue"),
        ],
    );
    req.tools = vec![
        recode_core::ToolSpec::builtin(
            "read_file",
            "read",
            json!({"type": "object"}),
            recode_core::Effect::ReadOnly,
        ),
        recode_core::ToolSpec::builtin(
            "patch",
            "edit",
            json!({"type": "object"}),
            recode_core::Effect::ReadOnly,
        ),
    ];
    let body = request_body(&req, true).unwrap();
    let tools = body["tools"].as_array().unwrap();
    assert!(tools[0].get("cache_control").is_none());
    assert_eq!(tools[1]["cache_control"]["type"], "ephemeral");
    let msgs = body["messages"].as_array().unwrap();
    let tail = msgs.last().unwrap();
    assert_eq!(tail["content"][0]["cache_control"]["type"], "ephemeral");
}
