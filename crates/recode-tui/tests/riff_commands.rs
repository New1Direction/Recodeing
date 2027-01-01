//! Riffs in the TUI: a bare `/name` that names a runnable riff is sent to the agent (which runs
//! the riff), Tab completes riff names after the built-in commands, and /help lists them. A bare
//! word that names no riff is still a mistyped command and is not sent. `/mcp` is a command of
//! its own.

use recode_tui::state::{AppState, StatusInfo, UiAction};

fn status() -> StatusInfo {
    StatusInfo {
        model: "claude-sonnet-5-5".into(),
        provider: "anthropic".into(),
        mode: "smart".into(),
        gate_mode: "free".into(),
        take_id: "tk_01".into(),
        context_used: None,
        context_window: None,
        total_input_tokens: 0,
        total_output_tokens: 0,
        running: false,
        show_thinking: true,
        spinner_tick: 0,
        project: None,
        booth: None,
        network: None,
        unplugged: false,
    }
}

fn with_riffs() -> AppState {
    let mut state = AppState::new(status(), Vec::new());
    state.set_riffs(vec![
        ("greet".into(), "Greet someone".into(), true),
        ("deploy".into(), "Ship it".into(), false),
    ]);
    state
}

#[test]
fn a_bare_riff_name_is_sent_to_the_agent() {
    let mut state = with_riffs();

    assert_eq!(
        state.submit_text("/greet".into()),
        UiAction::SubmitPrompt("/greet".into())
    );
}

#[test]
fn a_bare_word_that_names_no_riff_is_still_a_mistyped_command() {
    let mut state = with_riffs();

    assert_eq!(state.submit_text("/greeet".into()), UiAction::None);
    assert!(
        state
            .entries
            .last()
            .unwrap()
            .text
            .contains("Unknown command `/greeet`")
    );
}

#[test]
fn tab_completion_offers_riffs_after_the_built_in_commands() {
    let mut state = with_riffs();
    state.input = "/gr".into();

    let matches = state.matching_slash_commands();

    assert!(matches.iter().any(|(cmd, desc)| cmd == "/greet"
        && desc.contains("Greet someone")
        && desc.contains("this project")));
    state.input = "/".into();
    let all: Vec<String> = state
        .matching_slash_commands()
        .into_iter()
        .map(|(cmd, _)| cmd)
        .collect();
    let help = all.iter().position(|cmd| cmd == "/help").unwrap();
    let deploy = all.iter().position(|cmd| cmd == "/deploy").unwrap();
    assert!(help < deploy, "{all:?}");
}

#[test]
fn help_lists_the_riffs_and_marks_a_projects() {
    let mut state = with_riffs();

    assert_eq!(state.submit_text("/help".into()), UiAction::None);

    let text = &state.entries.last().unwrap().text;
    assert!(text.contains("/deploy"), "{text}");
    assert!(text.contains("/greet (this project)"), "{text}");
}

#[test]
fn mcp_is_a_command_with_what_follows_it_and_is_offered_by_tab() {
    let mut state = AppState::new(status(), Vec::new());

    let list = state.submit_text("/mcp".into());
    let off = state.submit_text("/mcp off github".into());
    state.input = "/mc".into();
    let matches = state.matching_slash_commands();

    assert_eq!(list, UiAction::Mcp(String::new()));
    assert_eq!(off, UiAction::Mcp("off github".into()));
    assert!(matches.iter().any(|(cmd, _)| cmd == "/mcp"), "{matches:?}");
}

#[test]
fn model_slash_command_beats_domain_modeling_skill_and_opens_picker() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use recode_tui::TuiModelOption;

    let mut state = with_riffs();
    state.set_riffs(vec![
        (
            "domain-modeling".into(),
            "Domain-driven design skill".into(),
            false,
        ),
        ("greet".into(), "Greet someone".into(), true),
    ]);
    state.set_available_models(vec![
        TuiModelOption {
            provider: "anthropic".into(),
            model: "claude-sonnet-5-5".into(),
            label: "Claude Sonnet 5.5".into(),
        },
        TuiModelOption {
            provider: "gemini-agent".into(),
            model: "gemini-2.5-pro".into(),
            label: "Gemini 2.5 Pro".into(),
        },
    ]);

    state.input = "/model".into();
    let matches = state.matching_slash_commands();
    assert_eq!(
        matches.first().map(|(cmd, _)| cmd.as_str()),
        Some("/model"),
        "built-in /model must rank first ahead of /domain-modeling: {matches:?}"
    );

    assert_eq!(state.submit_text("/model".into()), UiAction::None);
    assert!(state.is_model_picker_open());

    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
        UiAction::None
    );
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        UiAction::SwitchModel("gemini-agent/gemini-2.5-pro".into())
    );
    assert!(!state.is_model_picker_open());

    assert_eq!(
        state.submit_text("/model claude-agent/opus".into()),
        UiAction::SwitchModel("claude-agent/opus".into())
    );
}

#[test]
fn resume_effort_until_and_web_slash_commands_work_in_tui() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use recode_core::Effort;
    use recode_tui::{TuiTakeOption, TuiUntilSpec};

    let mut state = with_riffs();

    assert_eq!(
        state.submit_text("/resume".into()),
        UiAction::OpenResumePicker
    );
    state.open_resume_picker(vec![
        TuiTakeOption {
            id: "tk_01".into(),
            title: "First chat".into(),
            model: "anthropic/claude-sonnet-5-5".into(),
            message_count: 4,
        },
        TuiTakeOption {
            id: "tk_02".into(),
            title: "Refactor auth".into(),
            model: "gemini-agent/gemini-2.5-pro".into(),
            message_count: 8,
        },
    ]);
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
        UiAction::None
    );
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        UiAction::ResumeTake("tk_02".into())
    );

    assert_eq!(
        state.submit_text("/effort high".into()),
        UiAction::SetEffort(Some(Effort::High))
    );
    assert_eq!(
        state.submit_text("/effort persistent".into()),
        UiAction::SetEffort(Some(Effort::Persistent))
    );
    assert_eq!(
        state.submit_text("/until cargo test --lock-tests --sandboxed --minutes 45".into()),
        UiAction::SetUntil(Some(TuiUntilSpec {
            command: "cargo test".into(),
            minutes: 45,
            lock_tests: true,
            sandboxed: true,
        }))
    );
    assert_eq!(
        state.submit_text("/until off".into()),
        UiAction::SetUntil(None)
    );
    assert_eq!(state.submit_text("/web".into()), UiAction::TeleportWeb);
}
