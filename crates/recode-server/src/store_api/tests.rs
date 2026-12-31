//! What a saved chat shows, message by message.

fn helper_report(seq: u64) -> recode_store::StoredMessage {
    recode_store::StoredMessage {
        seq,
        message: recode_core::Message::user("Background helper bg1 (code) finished. REPORT_BODY")
            .with_kind(recode_core::MessageKind::HelperReport),
    }
}

#[test]
fn a_helper_report_is_shown_as_a_tool_result_not_as_the_person() {
    let (event, _) = super::message_to_replay_lines_and_view(
        &helper_report(4),
        "tk_1",
        &mut std::collections::HashMap::new(),
    );
    let event = event.expect("a helper report is shown");
    let block = &event["message"]["content"][0];
    assert_eq!(block["type"], "tool_result");
    assert!(
        block["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("REPORT_BODY")
    );
    assert_eq!(event["tool"]["name"], "background helper");
}

/// Without its time, an answer from last week looks like one from now.
#[test]
fn a_saved_message_says_when_it_was_written() {
    let mut at_nine = recode_core::Message::user("the real prompt");
    at_nine.meta.created_ms = 1_767_000_000_000;
    let mut answer = recode_core::Message::assistant(vec![recode_core::Block::text("Done.")]);
    answer.meta.created_ms = 1_767_000_060_000;
    let mut never = recode_core::Message::user("from an old file");
    never.meta.created_ms = 0;
    let mut names = std::collections::HashMap::new();
    let mut time_of = |seq, message| {
        let stored = recode_store::StoredMessage { seq, message };
        let (view, lines) = super::message_to_replay_lines_and_view(&stored, "tk_1", &mut names);
        let view = view.unwrap();
        assert_eq!(
            lines[0]["created_ms"], view["created_ms"],
            "both ways to read it agree"
        );
        view["created_ms"].as_u64()
    };
    assert_eq!(time_of(1, at_nine), Some(1_767_000_000_000));
    assert_eq!(time_of(2, answer), Some(1_767_000_060_000));
    assert_eq!(time_of(3, never), None, "an unknown time is not a time");
}

/// A page that shows the message can say which one it is, live and saved.
#[test]
fn a_saved_message_of_the_person_has_its_id() {
    let message = recode_core::Message::user("the real prompt");
    let id = message.id.clone();
    let stored = recode_store::StoredMessage { seq: 1, message };
    let mut names = std::collections::HashMap::new();
    let (view, lines) = super::message_to_replay_lines_and_view(&stored, "tk_1", &mut names);
    assert_eq!(view.unwrap()["message"]["id"], id.as_str());
    assert_eq!(lines[0]["message"]["id"], id.as_str());
}

#[test]
fn the_conversation_preview_skips_a_helper_report() {
    let prompt = recode_store::StoredMessage {
        seq: 2,
        message: recode_core::Message::user("the real prompt"),
    };
    let preview = super::first_user_preview(&[helper_report(1), prompt]).unwrap();
    assert!(preview.starts_with("the real prompt"), "{preview}");
}

/// The list of chats stands open on a screen that others can see. What was said is only in the chat itself.
#[test]
fn a_password_beside_its_name_is_not_in_the_list_of_chats() {
    let long = "x ".repeat(40_000);
    for text in [
        "log in with\npassword: hunter2secret\nand look",
        "use password=hunter2secret here",
        &format!("apiKey: 'hunter2secret' {long}"),
        &format!("{} token=hunter2secret {long}", "y".repeat(90)),
    ] {
        let prompt = recode_store::StoredMessage {
            seq: 1,
            message: recode_core::Message::user(text),
        };
        let preview = super::first_user_preview(&[prompt]).unwrap();
        assert!(!preview.contains("hunter2"), "{preview}");
        assert!(preview.contains("REDACTED"), "{preview}");
        let title = crate::history_api::start_for_a_list(text);
        assert!(!title.contains("hunter2"), "{title}");
    }
    let plain = "Fix the token count\n and say so";
    assert_eq!(crate::history_api::start_for_a_list(plain), plain);
}
