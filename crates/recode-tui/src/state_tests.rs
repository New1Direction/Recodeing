use super::*;
use crate::sanitize::display_path;

pub(crate) fn test_status() -> StatusInfo {
    StatusInfo {
        model: "claude-sonnet-5-5".into(),
        provider: "anthropic".into(),
        mode: "smart".into(),
        gate_mode: "ask".into(),
        take_id: "tk_01".into(),
        context_used: None,
        context_window: None,
        total_input_tokens: 0,
        total_output_tokens: 0,
        running: false,
        show_thinking: false,
        spinner_tick: 0,
        project: None,
        booth: None,
        network: None,
        unplugged: false,
    }
}

#[test]
fn startup_notices_are_not_a_conversation() {
    let state = AppState::new(test_status(), vec!["[saved conversation: tk_01]".into()]);
    assert!(!state.has_conversation());
}

#[test]
fn a_submitted_prompt_starts_the_conversation() {
    let mut state = AppState::new(test_status(), vec!["[notice]".into()]);
    let _ = state.submit_text("hello".into());
    assert!(state.has_conversation());
}

fn type_and_enter(state: &mut AppState, text: &str) {
    for ch in text.chars() {
        state.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

#[test]
fn a_message_typed_while_the_agent_works_steers_it_and_shows_at_once() {
    let mut state = AppState::new(test_status(), Vec::new());
    state.begin_turn();
    type_and_enter(&mut state, "use tabs, not spaces");
    assert_eq!(state.input, "");
    assert!(matches!(
        state.entries.last(),
        Some(TranscriptEntry { kind: EntryKind::User, text }) if text == "use tabs, not spaces"
    ));
    assert_eq!(
        state.take_steering(),
        vec!["use tabs, not spaces".to_owned()]
    );
    assert!(state.take_steering().is_empty());
    // Taken by the turn: nothing is left for the next one.
    assert_eq!(state.finish_turn(), None);
}

#[test]
fn a_message_the_turn_did_not_take_starts_the_next_turn_without_showing_twice() {
    let mut state = AppState::new(test_status(), Vec::new());
    state.begin_turn();
    type_and_enter(&mut state, "first");
    let typed = state.take_steering();
    type_and_enter(&mut state, "second");
    state.return_steering(typed);
    let shown = state.entries.len();
    assert_eq!(
        state.finish_turn(),
        Some(UiAction::SubmitPrompt("first\n\nsecond".into()))
    );
    assert_eq!(state.entries.len(), shown);
}

/// What was written for a turn that went on may no longer be what the person wants, so nothing goes out by itself.
#[test]
fn after_a_turn_that_failed_what_was_waiting_for_the_agent_is_in_the_input_box_again() {
    let mut state = AppState::new(test_status(), Vec::new());
    state.begin_turn();
    type_and_enter(&mut state, "first");
    let taken_back = state.take_steering();
    type_and_enter(&mut state, "second");
    state.return_steering(taken_back);
    state.handle_paste("still typing");
    state.move_left();
    assert_eq!(state.finish_failed_turn(), None);
    assert!(!state.status.running);
    assert_eq!(state.input, "first\n\nsecond\n\nstill typing");
    state.insert_char('X');
    assert_eq!(state.input, "first\n\nsecond\n\nstill typinXg");
    let said = &state.entries.last().unwrap().text;
    assert!(said.contains("not sent"), "{said}");
    assert!(state.take_steering().is_empty());

    // Without anything waiting there is nothing to say.
    let shown = state.entries.len();
    state.begin_turn();
    assert_eq!(state.finish_failed_turn(), None);
    assert_eq!(state.entries.len(), shown);
}

#[test]
fn after_a_turn_that_failed_a_waiting_command_runs_unless_it_asks_the_agent() {
    let mut state = AppState::new(test_status(), Vec::new());
    state.begin_turn();
    type_and_enter(&mut state, "/diff");
    assert!(matches!(
        state.finish_failed_turn(),
        Some(UiAction::InlineShell(_))
    ));
    assert_eq!(state.input, "");

    state.begin_turn();
    type_and_enter(&mut state, "/critique header");
    let shown = state.entries.len();
    assert_eq!(state.finish_failed_turn(), None);
    assert_eq!(state.input, "/critique header");
    // It does not look as if it had been sent.
    let more = &state.entries[shown..];
    assert!(
        more.iter()
            .all(|entry| !matches!(entry.kind, EntryKind::User)),
        "{more:?}"
    );
}

#[test]
fn a_command_typed_while_the_agent_works_waits_for_the_turn_to_end() {
    let mut state = AppState::new(test_status(), Vec::new());
    state.begin_turn();
    type_and_enter(&mut state, "/diff");
    assert!(state.take_steering().is_empty());
    assert_eq!(
        state.finish_turn(),
        Some(UiAction::InlineShell(
            "git status -sb && git diff --stat".into()
        ))
    );
}

#[test]
fn begin_turn_starts_the_clock_and_finish_turn_stops_it() {
    let mut state = AppState::new(test_status(), Vec::new());
    state.begin_turn();
    assert!(state.status.running);
    assert!(state.turn_elapsed().is_some());
    let _ = state.finish_turn();
    assert!(state.turn_elapsed().is_none());
}

#[test]
fn display_path_shortens_only_the_home_folder() {
    use std::path::Path;
    let home = Some(Path::new("/Users/a"));
    assert_eq!(display_path(Path::new("/Users/a/x"), home), "~/x");
    assert_eq!(display_path(Path::new("/Users/a"), home), "~");
    assert_eq!(display_path(Path::new("/Users/ab"), home), "/Users/ab");
    assert_eq!(display_path(Path::new("/opt/x"), home), "/opt/x");
    assert_eq!(display_path(Path::new("/opt/x"), None), "/opt/x");
}

#[test]
fn theme_slash_command_lists_and_switches_active_theme() {
    let mut state = AppState::new(test_status(), Vec::new());
    assert_eq!(state.theme.id, "prism");

    assert_eq!(state.submit_text("/themes".into()), UiAction::None);
    assert!(state.entries.last().unwrap().text.contains("*prism"));

    assert_eq!(state.submit_text("/theme amber-crt".into()), UiAction::None);
    assert_eq!(state.theme.id, "amber-crt");
    assert!(state.entries.last().unwrap().text.contains("Amber CRT"));

    assert_eq!(state.submit_text("/theme missing".into()), UiAction::None);
    assert_eq!(state.theme.id, "amber-crt");
}

#[test]
fn sandbox_slash_commands_parse_start_run_reset_stop() {
    let mut state = AppState::new(test_status(), Vec::new());
    assert_eq!(
        state.submit_text("/sandbox".into()),
        UiAction::Sandbox(SandboxCommand::Status)
    );
    assert_eq!(
        state.submit_text("/sandbox start full --net".into()),
        UiAction::Sandbox(SandboxCommand::Start {
            preset: Some("full".into()),
            network: true
        })
    );
    assert_eq!(
        state.submit_text("/sb ls -la".into()),
        UiAction::Sandbox(SandboxCommand::Run("ls -la".into()))
    );
    assert_eq!(
        state.submit_text("/sandbox reset".into()),
        UiAction::Sandbox(SandboxCommand::Reset)
    );
    assert_eq!(
        state.submit_text("/sandbox stop".into()),
        UiAction::Sandbox(SandboxCommand::Stop)
    );
}

#[test]
fn shift_tab_tab_bang_and_rewind_parity() {
    let mut state = AppState::new(test_status(), Vec::new());
    state.set_workspace_files(vec![
        "src/main.rs".into(),
        "src/lib.rs".into(),
        "Cargo.toml".into(),
    ]);

    assert_eq!(state.status.mode, "smart");
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
        UiAction::None
    );
    assert_eq!(state.status.mode, "deep");
    state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(state.status.mode, "plan");
    state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(state.status.mode, "rush");
    state.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(state.status.mode, "smart");

    state.input = "Inspect @Cargo".into();
    state.cursor = state.input.len();
    state.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(state.input, "Inspect @Cargo.toml ");

    assert_eq!(
        state.submit_text("!git status -s".into()),
        UiAction::InlineShell("git status -s".into())
    );
    assert_eq!(
        state.submit_text("/rewind".into()),
        UiAction::OpenRewindPicker
    );
}

#[test]
fn prompt_history_slash_commands_and_ctrl_l_work() {
    let mut state = AppState::new(test_status(), Vec::new());

    // History navigation preserves unsent draft
    assert_eq!(
        state.submit_text("Explain crate layout".into()),
        UiAction::SubmitPrompt("Explain crate layout".into())
    );
    assert_eq!(
        state.submit_text("Fix flaky test".into()),
        UiAction::SubmitPrompt("Fix flaky test".into())
    );
    state.input = "draft".into();
    state.cursor = state.input.len();
    state.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(state.input, "Fix flaky test");
    state.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(state.input, "Explain crate layout");
    state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(state.input, "Fix flaky test");
    state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(state.input, "draft");

    // Slash command Tab completion
    state.input = "/shor".into();
    state.cursor = state.input.len();
    state.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(state.input, "/shortcuts");

    // New everyday slash commands
    assert_eq!(state.submit_text("/status".into()), UiAction::None);
    assert!(state.entries.last().unwrap().text.contains("mode=smart"));
    assert_eq!(state.submit_text("/mode plan".into()), UiAction::None);
    assert_eq!(state.status.mode, "plan");
    // Plain mode names map onto the stored ids; the old ids still work.
    assert_eq!(state.submit_text("/mode thorough".into()), UiAction::None);
    assert_eq!(state.status.mode, "deep");
    assert!(
        state
            .entries
            .last()
            .unwrap()
            .text
            .contains("Mode switched to Thorough.")
    );
    assert_eq!(state.submit_text("/mode rush".into()), UiAction::None);
    assert_eq!(state.status.mode, "rush");
    assert!(state.entries.last().unwrap().text.contains("Quick"));
    assert_eq!(state.submit_text("/mode plan".into()), UiAction::None);
    assert!(!state.status.show_thinking);
    assert_eq!(state.submit_text("/thinking".into()), UiAction::None);
    assert!(state.status.show_thinking);
    assert_eq!(
        state.submit_text("/diff".into()),
        UiAction::InlineShell("git status -sb && git diff --stat".into())
    );

    // Ctrl-L & /clear empty transcript cleanly
    assert!(!state.entries.is_empty());
    state.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL));
    assert!(state.entries.is_empty());
    state.push_notice("hello", false);
    assert_eq!(state.submit_text("/clear".into()), UiAction::None);
    assert_eq!(state.entries.last().unwrap().text, "Transcript cleared.");

    // Unicode spinner cycling and /ralph, /critique, /graph commands
    assert_eq!(state.spinner_frame(), "⠋");
    state.tick_spinner();
    assert_eq!(state.spinner_frame(), "⠙");
    assert!(
        matches!(state.submit_text("/ralph fix warnings".into()), UiAction::SubmitPrompt(p) if p.contains("Ralph verification loop"))
    );
    assert!(
        matches!(state.submit_text("/critique header".into()), UiAction::SubmitPrompt(p) if p.contains("DESIGN.md"))
    );
    assert!(
        matches!(state.submit_text("/graph auth".into()), UiAction::SubmitPrompt(p) if p.contains("code_graph"))
    );
    assert_eq!(state.submit_text("/pair".into()), UiAction::None);
    assert!(
        state
            .entries
            .last()
            .unwrap()
            .text
            .contains("recode --pair opus+neon")
    );
    // A small build has no dashboard to send anyone to.
    for has_dashboard in [false, true] {
        state.has_dashboard = has_dashboard;
        assert_eq!(state.submit_text("/pair opus+neon".into()), UiAction::None);
        let said = &state.entries.last().unwrap().text;
        assert!(said.contains("restart with `recode --pair opus+neon`"));
        assert_eq!(said.contains("Dashboard"), has_dashboard, "{said}");
    }
    assert!(
        matches!(state.submit_text("/brief src/lib.rs".into()), UiAction::SubmitPrompt(p) if p.contains("Verdict: READY"))
    );
    assert_eq!(state.submit_text("/update".into()), UiAction::None);
    assert!(
        state
            .entries
            .last()
            .unwrap()
            .text
            .contains("recode update --check")
    );
}

#[test]
fn ctrl_p_opens_model_picker_and_preserves_in_progress_prompt_draft() {
    use crate::TuiModelOption;

    let mut state = AppState::new(test_status(), Vec::new());
    state.set_available_models(vec![
        TuiModelOption {
            provider: "claude-agent".into(),
            model: "opus".into(),
            label: "Claude Opus 5.5".into(),
        },
        TuiModelOption {
            provider: "gemini-agent".into(),
            model: "gemini-2.5-pro".into(),
            label: "Gemini 2.5 Pro".into(),
        },
    ]);
    for ch in "Refactor @src/lib.rs without losing draft".chars() {
        state.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(state.input, "Refactor @src/lib.rs without losing draft");

    // 1-keystroke Ctrl-P opens the interactive model picker without touching self.input
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)),
        UiAction::None
    );
    assert!(state.is_model_picker_open());
    assert_eq!(state.input, "Refactor @src/lib.rs without losing draft");

    // Choose option 2 via Down + Enter -> emits SwitchModel while draft remains intact
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
        UiAction::None
    );
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        UiAction::SwitchModel("gemini-agent/gemini-2.5-pro".into())
    );
    assert!(!state.is_model_picker_open());
    assert_eq!(state.input, "Refactor @src/lib.rs without losing draft");
}

#[test]
fn bracketed_paste_and_word_editing_insert_and_edit_without_auto_submitting() {
    let mut state = AppState::new(test_status(), Vec::new());

    // Multi-line stack trace with CRLF + tabs inserts cleanly without firing Enter
    state.handle_paste("error[E0308]: mismatched types\r\n\t--> src/main.rs:42:9\n    |");
    assert_eq!(
        state.input,
        "error[E0308]: mismatched types\n    --> src/main.rs:42:9\n    |"
    );
    assert!(state.entries.is_empty(), "paste must never auto-submit");

    // Clear and verify word navigation & word delete (Alt+Left/Right, Alt+b/f, Ctrl-W, Alt+Backspace, Ctrl-K)
    state.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(state.input, "");

    state.handle_paste("fix alpha_beta gamma");
    // Option+Delete (Alt+Backspace) removes "gamma"
    state.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT));
    assert_eq!(state.input, "fix alpha_beta ");
    // Ctrl-W removes "alpha_beta "
    state.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    assert_eq!(state.input, "fix ");

    state.handle_paste("one two three\nnext line");
    // Move to start, jump 2 words right via Alt+Right + Alt+'f', then Ctrl-K kills to newline only
    state.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    state.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT));
    state.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT));
    state.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert_eq!(state.input, "fix one\nnext line");
}

#[test]
fn access_alone_says_what_holds_in_plan() {
    let status = StatusInfo {
        gate_mode: "free".into(),
        mode: "plan".into(),
        ..test_status()
    };
    let mut state = AppState::new(status, Vec::new());
    state.access_slash("");
    let said = &state.entries.last().unwrap().text;
    assert!(said.starts_with("Permissions: ask;"), "{said}");
}

#[test]
fn a_new_level_does_not_hide_that_plan_asks() {
    for (mode, expected) in [("plan", "Plan still asks"), ("smart", "Full access.")] {
        let status = StatusInfo {
            mode: mode.into(),
            ..test_status()
        };
        let mut state = AppState::new(status, Vec::new());
        let now = crate::AccessNow {
            gate: Some("free".into()),
            booth: Some("off".into()),
            network: None,
            notice: "Full access.".into(),
        };
        now.show(&mut state);
        let said = &state.entries.last().unwrap().text;
        assert!(said.contains(expected), "{mode}: {said}");
    }
}

#[test]
fn the_network_of_the_commands_is_shown_only_where_a_sandbox_limits_it() {
    for (booth, shown) in [("required", Some("allow")), ("off", None)] {
        let status = StatusInfo {
            booth: Some(booth.into()),
            ..test_status()
        };
        let mut state = AppState::new(status, Vec::new());
        let level = state.status.gate_mode.clone();
        let now = crate::AccessNow {
            gate: None,
            booth: None,
            network: Some("allow".into()),
            notice: "It is on.".into(),
        };
        now.show(&mut state);
        assert_eq!(state.status.network.as_deref(), shown);
        assert_eq!(state.status.booth.as_deref(), Some(booth));
        assert_eq!(state.status.gate_mode, level);
        let said = state
            .entries
            .iter()
            .any(|entry| entry.text.contains("no sandbox now"));
        assert_eq!(said, booth == "off");
    }
}
