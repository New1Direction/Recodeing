//! How a finished command reads in the conversation: its exit, or that the exit is unknown, and
//! its last line of output.

use recode_core::{Display, Part, ToolCall, ToolOutput};
use recode_tui::state::AppState;
use serde_json::json;

mod common;
use common::{buffer_text, default_status, render};

fn finish_command(state: &mut AppState, text: &str, exit_code: Option<i32>, timed_out: bool) {
    let call = ToolCall {
        id: "cmd1".into(),
        name: "execute_command".into(),
        input: json!({"command": "cargo test --quiet"}),
    };
    state.on_tool_started(&call);
    let output = ToolOutput {
        parts: vec![Part::text(text)],
        is_error: exit_code != Some(0),
        display: Some(Display::Command {
            command: "cargo test --quiet".into(),
            exit_code,
            background_pid: None,
            timed_out,
        }),
        data: serde_json::Value::Null,
    };
    state.on_tool_finished(&call, &output, 900);
}

const COMMAND_TEXT: &str = "sandbox requested (command runs only if setup succeeds)\nexit code 0\n--- stdout ---\nrunning 4 tests\n....\ntest result: ok. 4 passed; 0 failed\n\n--- stderr ---\n";

#[test]
fn a_finished_command_shows_its_exit_and_last_output_line() {
    let mut state = AppState::new(default_status(), Vec::new());
    // Every step in full: finished steps fold into one line by default.
    state.show_steps = true;
    state.submit_text("go".into());
    finish_command(&mut state, COMMAND_TEXT, Some(0), false);
    let text = buffer_text(&render(&state, 110, 30));
    assert!(
        text.contains("⎿ exit 0 · test result: ok. 4 passed; 0 failed"),
        "{text}"
    );
    assert!(!text.contains("sandbox requested"), "{text}");
}

#[test]
fn a_command_with_no_exit_code_says_it_is_unknown_not_zero() {
    let mut state = AppState::new(default_status(), Vec::new());
    // Every step in full: finished steps fold into one line by default.
    state.show_steps = true;
    state.submit_text("go".into());
    finish_command(
        &mut state,
        "sandbox requested\n--- stdout ---\n--- stderr ---\n",
        None,
        false,
    );
    let text = buffer_text(&render(&state, 110, 30));
    assert!(text.contains("⎿ exit code unknown"), "{text}");
    assert!(!text.contains("exit 0"), "{text}");
}

#[test]
fn a_timed_out_command_says_so() {
    let mut state = AppState::new(default_status(), Vec::new());
    // Every step in full: finished steps fold into one line by default.
    state.show_steps = true;
    state.submit_text("go".into());
    finish_command(
        &mut state,
        "--- stdout ---\nstill going\n--- stderr ---\n",
        None,
        true,
    );
    let text = buffer_text(&render(&state, 110, 30));
    assert!(text.contains("⎿ timed out · still going"), "{text}");
}
