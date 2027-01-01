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

/// A conversation that was made shorter goes on behind a summary, which the person did not write.
#[test]
fn a_summary_is_a_note_and_not_a_message_of_the_person() {
    let message = recode_core::Message::user("[Recodeing compacted context]\n### Files Modified")
        .with_kind(recode_core::MessageKind::BounceSummary);
    let stored = recode_store::StoredMessage { seq: 9, message };
    let mut names = std::collections::HashMap::new();
    let (view, lines) = super::message_to_replay_lines_and_view(&stored, "tk_1", &mut names);
    let view = view.expect("the place of the cut is shown");
    assert_eq!(view["type"], "system");
    assert_eq!(view["subtype"], "notice");
    let text = view["text"].as_str().unwrap();
    assert!(
        text.contains("summar") && !text.contains("Files Modified"),
        "{text}"
    );
    assert_eq!(lines, [view]);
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

/// A turn can have thousands of steps. The newest messages are all the agent's then.
#[test]
fn a_chat_is_called_by_how_it_began_after_a_long_turn_too() {
    let store = recode_store::Store::open_in_memory().unwrap();
    let model = recode_core::ModelRef::new("openai", "gpt-6.3-astra");
    let new = recode_store::NewTake::new("/w", "/w", recode_core::Gain::Hot, model);
    let take = store.create_take(&new).unwrap();
    let name = || {
        let take = store.take(&take.id).unwrap();
        let summary = super::take_to_summary(&store, &take);
        assert_eq!(summary.title, summary.preview);
        summary.title
    };
    assert_eq!(name(), "Saved session");
    let prompt = recode_core::Message::user("Make the tests pass");
    store.append_message(&take.id, &prompt).unwrap();
    for at in 0..40 {
        let text = recode_core::Block::text(format!("step {at}"));
        let step = recode_core::Message::assistant(vec![text]);
        store.append_message(&take.id, &step).unwrap();
    }
    assert_eq!(name(), "Make the tests pass");
    let next = recode_core::Message::user("And now the docs");
    store.append_message(&take.id, &next).unwrap();
    assert_eq!(name(), "Make the tests pass", "and it keeps its name");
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

/// A page that opens a saved chat is told how its last turn ended, in the words it was told when it did. Where nobody
/// knows, it is told nothing.
#[test]
fn a_saved_chat_says_how_its_last_turn_ended() {
    use recode_core::{Gain, Message, ModelRef, RunId, StopReason};
    use recode_store::{NewTake, RunOutcome, Store};
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("recode.db");
    let store = Store::open(&file).unwrap();
    let place = folder.path().display().to_string();
    let last_line = |ends: &[Option<RunOutcome>]| {
        let model = ModelRef::new("anthropic", "test-model");
        let take = NewTake::new(&place, &place, Gain::default(), model);
        let id = store.create_take(&take).unwrap().id;
        store.append_message(&id, &Message::user("go")).unwrap();
        for end in ends {
            let run = RunId::new();
            store.start_run(&id, &run).unwrap();
            if let Some(end) = end {
                store.end_run(&run, end).unwrap();
            }
        }
        let opened = super::load_take_sync(&file, folder.path(), id.as_str());
        let opened = opened.unwrap_or_else(|_| panic!("the chat opens"));
        let line = opened.history.lines().last().unwrap().clone();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    let finished = |stop| Some(RunOutcome::Finished { stop });
    let failed = || {
        let code = "invalid_request".to_string();
        let message = format!("The key sk-ant-api03-{} was refused.", "x".repeat(40));
        Some(RunOutcome::Failed { code, message })
    };

    let line = last_line(&[failed(), finished(StopReason::EndTurn)]);
    assert_eq!(line["subtype"], "turn_finished", "the newest turn counts");
    assert_eq!(line["stop_reason"], "end_turn");
    assert!(line["created_ms"].as_u64().unwrap() > 0);
    assert!(
        line.get("steps").is_none(),
        "what was not counted is not zero"
    );

    let line = last_line(&[finished(StopReason::Cancelled)]);
    assert_eq!(line["stop_reason"], "cancelled");

    let line = last_line(&[finished(StopReason::EndTurn), failed()]);
    assert_eq!(line["subtype"], "turn_failed");
    assert_eq!(line["error_code"], "invalid_request");
    let why = line["error"].as_str().unwrap();
    assert!(
        why.ends_with("was refused.") && !why.contains("sk-ant"),
        "{why}"
    );

    for not_over in [&[][..], &[None]] {
        assert_eq!(last_line(not_over)["type"], "user");
    }
}
