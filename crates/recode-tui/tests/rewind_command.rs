//! `/rewind` in the terminal: what is typed, what is listed, and what a choice asks for.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use recode_core::Message;
use recode_tui::state::{AppState, UiAction};
use recode_tui::{REWIND_POINTS_SHOWN, RewindRequest, RewindTo, TuiRewindPoint};

mod common;
use common::{buffer_text, default_status, render};

fn state() -> AppState {
    AppState::new(default_status(), Vec::new())
}

fn points(count: usize) -> Vec<TuiRewindPoint> {
    let point = |n: usize| TuiRewindPoint {
        message: format!("msg-{n}"),
        text: format!("Message number {n}\nwith a second line"),
        age: format!("{n} min ago"),
        files: Some(n).filter(|n| *n != 3),
    };
    (0..count).map(point).collect()
}

fn press(state: &mut AppState, key: KeyCode) -> UiAction {
    state.handle_key(KeyEvent::new(key, KeyModifiers::NONE))
}

fn chosen(message: &str, files: bool) -> UiAction {
    UiAction::Rewind(RewindRequest {
        to: RewindTo::Message(message.into()),
        files,
    })
}

#[test]
fn the_picker_lists_messages_and_goes_back_with_files_or_without() {
    let mut state = state();
    assert_eq!(
        state.submit_text("/rewind".into()),
        UiAction::OpenRewindPicker
    );
    state.open_rewind_picker(points(4));
    let text = buffer_text(&render(&state, 110, 30));
    for part in [
        "1. Message number 0 with a second line  (0 min ago · no files)",
        "(1 min ago · 1 file)",
        "(2 min ago · 2 files)",
        "(3 min ago · files stay)",
        "C: leave files as they are",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    press(&mut state, KeyCode::Down);
    assert_eq!(press(&mut state, KeyCode::Enter), chosen("msg-1", true));

    state.open_rewind_picker(points(4));
    press(&mut state, KeyCode::Down);
    press(&mut state, KeyCode::Down);
    assert_eq!(
        press(&mut state, KeyCode::Char('c')),
        chosen("msg-2", false)
    );

    state.open_rewind_picker(points(4));
    assert_eq!(press(&mut state, KeyCode::Esc), UiAction::None);
    assert!(state.modal.is_none());
    assert_eq!(press(&mut state, KeyCode::Char('c')), UiAction::None);
    assert_eq!(state.input, "c", "the key is an ordinary letter again");
}

#[test]
fn a_long_conversation_says_how_to_reach_older_messages() {
    let mut state = state();
    state.open_rewind_picker(points(REWIND_POINTS_SHOWN + 5));
    let modal = state.modal.as_ref().unwrap();
    assert_eq!(modal.question.options.len(), REWIND_POINTS_SHOWN);
    assert!(
        modal
            .question
            .detail
            .as_ref()
            .unwrap()
            .contains("5 older: /rewind <n>")
    );
    // The keys and the chosen entry are on the screen, also on a small one.
    for _ in 1..REWIND_POINTS_SHOWN {
        press(&mut state, KeyCode::Down);
    }
    for (width, height) in [(110, 30), (80, 24)] {
        let text = buffer_text(&render(&state, width, height));
        assert!(text.contains("> 12. Message number 11"), "{text}");
        assert!(text.contains("C: leave files as they are"), "{text}");
        assert!(
            !text.contains("│ ago"),
            "no entry goes on in a second line:\n{text}"
        );
    }
}

#[test]
fn a_number_goes_straight_there_and_nonsense_is_explained() {
    let mut state = state();
    let back = |back, files| {
        UiAction::Rewind(RewindRequest {
            to: RewindTo::Back(back),
            files,
        })
    };
    assert_eq!(state.submit_text("/rewind 2".into()), back(2, true));
    assert_eq!(state.submit_text("/rewind 14 chat".into()), back(14, false));
    for wrong in [
        "/rewind 0",
        "/rewind -1",
        "/rewind two",
        "/rewind 1 files",
        "/rewind 1 chat x",
    ] {
        assert_eq!(state.submit_text(wrong.into()), UiAction::None, "{wrong}");
        let said = &state.entries.last().unwrap().text;
        assert!(said.contains("Usage: /rewind"), "{wrong}: {said}");
    }
    state.open_rewind_picker(Vec::new());
    assert!(state.modal.is_none());

    state.status.running = true;
    assert_eq!(state.submit_text("/rewind 1".into()), UiAction::None);
    assert!(
        state
            .entries
            .last()
            .unwrap()
            .text
            .contains("Wait for the active turn")
    );
}

#[test]
fn afterwards_the_screen_follows_and_the_message_is_ready_to_change() {
    let mut state = state();
    state.submit_text("one".into());
    state.submit_text("two".into());
    let messages = [Message::user("one")];
    state.input.clear();
    state.apply_rewind("tk_02", &messages, "two\nlines", "Went back.");
    assert_eq!(state.status.take_id, "tk_02");
    let texts: Vec<&str> = state
        .entries
        .iter()
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(texts, ["one", "Went back."]);
    assert_eq!((state.input.as_str(), state.cursor), ("two\nlines", 9));

    // What somebody was typing is not replaced.
    state.input = "a draft".into();
    state.apply_rewind("tk_03", &messages, "two", "Went back.");
    assert_eq!(state.input, "a draft");
}
