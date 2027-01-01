//! A reply that starts over: its connection dropped, and the model was asked again.

mod common;

use common::{opened, run, session, step, text_delta, thinking_delta};
use recode_core::{AgentEvent, Gain};
use recode_line::{Encoder, EncoderOptions, to_line};
use serde_json::Value;

/// What is written for `events`, and then what ends a turn that failed.
fn written(partial_messages: bool, events: Vec<AgentEvent>) -> Vec<Value> {
    let options = EncoderOptions {
        partial_messages,
        ..EncoderOptions::default()
    };
    let mut encoder = Encoder::new(options, session());
    let failed = AgentEvent::Failed {
        run: Some(run(1)),
        code: "network_error".into(),
        message: "The connection dropped.".into(),
        retryable: false,
    };
    let begin = [opened(Gain::Warm), step(1, 1)];
    let all = begin.into_iter().chain(events).chain([failed]);
    let lines = all.flat_map(|event| encoder.encode(&event));
    let lines: Vec<Value> = lines
        .map(|line| serde_json::from_str(&to_line(&line).unwrap()).unwrap())
        .collect();
    lines
}

/// The pieces that a front end shows, in short.
fn pieces(lines: &[Value]) -> Vec<String> {
    let events = lines.iter().filter(|line| line["type"] == "stream_event");
    let short = events.map(|line| {
        let event = &line["event"];
        let kind = event["type"].as_str().unwrap();
        match (event["index"].as_u64(), event["delta"]["text"].as_str()) {
            (_, Some(text)) => text.to_owned(),
            (Some(index), None) => format!("{kind} {index}"),
            (None, None) => kind.to_owned(),
        }
    });
    short.collect()
}

fn starts_over() -> AgentEvent {
    AgentEvent::Withdrawn { run: run(1) }
}

#[test]
fn another_message_start_takes_back_what_was_written_of_it() {
    let events = vec![
        text_delta(1, "Half of"),
        starts_over(),
        text_delta(1, "All of it"),
    ];
    let lines = written(true, events.clone());
    let wanted = [
        "message_start",
        "content_block_start 0",
        "Half of",
        "message_start",
        "content_block_start 0",
        "All of it",
    ];
    assert_eq!(pieces(&lines), wanted);

    for lines in [lines, written(false, events)] {
        let ended = lines.last().unwrap();
        assert_eq!(ended["subtype"], "turn_failed");
        assert_eq!(ended["unfinished_text"], "All of it");
    }
}

/// A front end must not keep what does not count, even if nothing comes after it.
#[test]
fn it_is_taken_back_at_once() {
    let lines = written(true, vec![text_delta(1, "Half of"), starts_over()]);
    assert_eq!(pieces(&lines).last().unwrap(), "message_start");
    assert!(lines.last().unwrap().get("unfinished_text").is_none());
}

#[test]
fn what_was_never_written_is_not_taken_back() {
    let lines = written(true, vec![thinking_delta(1, "Hm."), starts_over()]);
    assert_eq!(pieces(&lines), Vec::<String>::new());
}
