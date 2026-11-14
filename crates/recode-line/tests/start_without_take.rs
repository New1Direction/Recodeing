use recode_core::{AgentEvent, Gain, NoticeLevel, TakeId};
use recode_line::{Encoder, EncoderOptions, SessionInfo};
use serde_json::Value;

fn values(messages: &[recode_line::OutMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(|message| serde_json::to_value(message).unwrap())
        .collect()
}

#[test]
fn starts_immediately_without_a_saved_take_and_replays_held_events() {
    let mut encoder = Encoder::new(
        EncoderOptions::default(),
        SessionInfo {
            cwd: Some("/project".into()),
            ..SessionInfo::default()
        },
    );
    let before = AgentEvent::Notice {
        level: NoticeLevel::Info,
        text: "before".into(),
    };
    assert!(encoder.encode(&before).is_empty());
    let started = values(&encoder.start_without_take());
    assert_eq!(started.len(), 2);
    assert_eq!(started[0]["type"], "system");
    assert_eq!(started[0]["subtype"], "init");
    assert_eq!(started[0]["session_id"], Value::Null);
    assert_eq!(started[0]["cwd"], "/project");
    assert_eq!(started[1]["subtype"], "notice");
    assert_eq!(started[1]["text"], "before");

    let after = AgentEvent::Notice {
        level: NoticeLevel::Info,
        text: "after".into(),
    };
    assert_eq!(values(&encoder.encode(&after))[0]["text"], "after");
    assert!(encoder.start_without_take().is_empty());
    assert_eq!(values(&encoder.finish(0)).last().unwrap()["type"], "result");
    assert!(encoder.start_without_take().is_empty());
}

#[test]
fn does_not_replace_an_already_open_take() {
    let take = TakeId::new();
    let mut encoder = Encoder::new(EncoderOptions::default(), SessionInfo::default());
    let lines = encoder.encode(&AgentEvent::TakeOpened {
        take: take.clone(),
        gain: Gain::Warm,
        model: "mock/example".into(),
        cwd: "/project".into(),
        title: None,
        resumed: false,
    });
    assert_eq!(values(&lines)[0]["session_id"], take.as_str());
    assert!(encoder.start_without_take().is_empty());
    assert_eq!(encoder.session_id(), Some(take.as_str()));
}

#[test]
fn a_take_opened_later_is_announced_with_its_actual_id() {
    let take = TakeId::new();
    let mut encoder = Encoder::new(EncoderOptions::default(), SessionInfo::default());
    assert_eq!(
        values(&encoder.start_without_take())[0]["session_id"],
        Value::Null
    );
    let lines = encoder.encode(&AgentEvent::TakeOpened {
        take: take.clone(),
        gain: Gain::Warm,
        model: "mock/example".into(),
        cwd: "/project".into(),
        title: None,
        resumed: false,
    });
    let lines = values(&lines);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["subtype"], "init");
    assert_eq!(lines[0]["session_id"], take.as_str());
}

#[test]
fn a_known_model_can_be_reported_without_a_saved_take() {
    let mut encoder = Encoder::new(EncoderOptions::default(), SessionInfo::default());
    let lines = values(&encoder.start_without_take_with_model("mock/fixture"));
    assert_eq!(lines.len(), 1);
    assert!(lines[0]["session_id"].is_null());
    assert_eq!(lines[0]["model"], "mock/fixture");
    assert!(
        encoder
            .start_without_take_with_model("mock/other")
            .is_empty()
    );
}
