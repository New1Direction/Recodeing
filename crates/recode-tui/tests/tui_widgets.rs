use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use recode_core::{Answer, Display, Part, Question, QuestionKind, ToolCall, ToolOutput, Usage};
use recode_tui::render::draw;
use recode_tui::state::{AppState, StatusInfo, UiAction};
use serde_json::json;

fn default_status() -> StatusInfo {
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
    }
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        for x in 0..buf.area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[test]
fn initial_render_displays_status_bar_and_prompt() {
    let state = AppState::new(default_status(), vec!["[saved conversation: tk_01]".into()]);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("claude-sonnet-5-5"));
    assert!(text.contains("gate free"));
    assert!(text.contains("[saved conversation: tk_01]"));
}

#[test]
fn streaming_thinking_and_text_deltas_render_incrementally() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.status.running = true;
    state.on_thinking_delta("THINK_STEP_1 ");
    state.on_text_delta("ANSWER_PART_1");
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("THINK_STEP_1"));
    assert!(text.contains("ANSWER_PART_1"));
    assert!(text.contains("⠋ Working"));
}

#[test]
fn tool_call_with_diff_renders_changes() {
    let mut state = AppState::new(default_status(), Vec::new());
    let call = ToolCall {
        id: "call_1".into(),
        name: "edit_file".into(),
        input: json!({"path": "src/hello.txt"}),
    };
    state.on_tool_started(&call);
    let output = ToolOutput {
        parts: vec![Part::text("edited 1 line in src/hello.txt")],
        is_error: false,
        display: Some(Display::Diff {
            path: "src/hello.txt".into(),
            unified: "@@ -1,3 +1,3 @@\n line one\n-old_value_before\n+new_value_after\n".into(),
            added: 1,
            removed: 1,
        }),
        data: serde_json::Value::Null,
    };
    state.on_tool_finished(&call, &output, 12);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("edit_file"));
    assert!(text.contains("new_value_after"));
    assert!(text.contains("+1/-1"));
}

#[test]
fn permission_modal_handles_enter_navigation_and_esc() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.open_modal(Question {
        kind: QuestionKind::Permission,
        title: "Allow write_file on approved.txt?".into(),
        detail: Some("write approved.txt".into()),
        options: vec!["allow once".into(), "deny".into()],
        allow_other: false,
    });
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("allow once"));
    assert!(text.contains("deny"));

    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        UiAction::AnswerModal(Answer::Chose {
            value: "allow once".into()
        })
    );

    state.open_modal(Question {
        kind: QuestionKind::Permission,
        title: "Allow write_file?".into(),
        detail: None,
        options: vec!["allow once".into(), "deny".into()],
        allow_other: false,
    });
    state.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        UiAction::AnswerModal(Answer::Chose {
            value: "deny".into()
        })
    );

    state.open_modal(Question {
        kind: QuestionKind::Permission,
        title: "Allow write_file?".into(),
        detail: None,
        options: vec!["allow once".into(), "deny".into()],
        allow_other: false,
    });
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        UiAction::AnswerModal(Answer::Dismissed)
    );
}

#[test]
fn dynamic_resize_across_tiny_and_large_viewports_never_panics() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("hello resize".into());
    state.on_text_delta("response line 1\nresponse line 2\n");
    for (w, h) in [(80, 24), (120, 40), (40, 12), (10, 4), (0, 0)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, &state)).unwrap();
    }
}

#[test]
fn narrow_viewport_wraps_unicode_and_auto_scrolls_to_tail() {
    let mut state = AppState::new(default_status(), Vec::new());
    let long = format!(
        "{}中文测试排版验证_e\u{0301}_🚀🔥✅ U_END_99",
        "ASCII_WRAP_".repeat(6)
    );
    state.on_text_delta(&long);
    let mut terminal = Terminal::new(TestBackend::new(30, 10)).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("U_END_99"), "rendered buffer:\n{text}");
    assert!(!text.contains('\u{fffd}'));
}

#[test]
fn ansi_osc_and_bidi_sequences_are_sanitized_before_render() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.on_text_delta("\x1b]2;PWNED\x07\x1b[2J\x1b[31mRED\x1b[0m\u{202e}RTL SAFE_TAIL");
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("SAFE_TAIL"));
    assert!(!text.contains("PWNED"));
    assert!(!text.contains('\x1b'));
    assert!(!text.contains('\u{202e}'));
}

#[test]
fn slash_commands_empty_submit_and_ctrl_c_behave_correctly() {
    let mut state = AppState::new(default_status(), Vec::new());
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        UiAction::None
    );
    assert_eq!(state.submit_text("/notacommand".into()), UiAction::None);
    assert!(state.entries.iter().any(|e| e.text.contains("/help")));
    assert_eq!(
        state.submit_text("/handoff module b".into()),
        UiAction::Handoff(Some("module b".into()))
    );
    state.status.running = true;
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        UiAction::CancelTurn
    );
    assert!(!state.should_quit);
    state.on_model_completed(
        Usage {
            input: Some(120),
            output: Some(30),
            ..Usage::default()
        },
        Some(200_000),
    );
    assert_eq!(state.status.context_used, Some(120));
    assert_eq!(state.submit_text("/quit".into()), UiAction::Quit);
    assert!(state.should_quit);
}

fn render(state: &AppState, width: u16, height: u16) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| draw(f, state)).unwrap();
    terminal
}

fn row(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let buf = terminal.backend().buffer();
    (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
}

fn cells_with(terminal: &Terminal<TestBackend>, symbol: &str) -> Vec<(u16, u16)> {
    let buf = terminal.backend().buffer();
    let mut found = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            if buf[(x, y)].symbol() == symbol {
                found.push((x, y));
            }
        }
    }
    found
}

fn no_cell_holds_an_escape(terminal: &Terminal<TestBackend>) -> bool {
    let buf = terminal.backend().buffer();
    buf.content()
        .iter()
        .all(|cell| !cell.symbol().contains('\u{1b}'))
}

#[test]
fn the_welcome_card_shows_while_only_notices_exist() {
    let state = AppState::new(default_status(), vec!["[saved conversation: tk_01]".into()]);
    let text = buffer_text(&render(&state, 100, 30));
    assert!(text.contains("RECODEING"), "{text}");
    assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
    assert!(
        text.contains("claude-sonnet-5-5 · Smart · gate free"),
        "{text}"
    );
    assert!(text.contains("saved conversation: tk_01"), "{text}");
}

#[test]
fn the_top_line_shows_the_project_and_no_internal_ids() {
    let mut status = default_status();
    status.project = Some("~/p".into());
    let state = AppState::new(status, Vec::new());
    let top = row(&render(&state, 100, 30), 0);
    assert!(top.contains("recode"), "{top}");
    assert!(top.contains("~/p"), "{top}");
    for internal in ["tk_01", "gate:", "in:0"] {
        assert!(!top.contains(internal), "{internal} in {top}");
    }
}

#[test]
fn the_context_size_shows_only_when_known() {
    let unknown = AppState::new(default_status(), Vec::new());
    assert!(!row(&render(&unknown, 100, 30), 0).contains(" / "));

    let mut status = default_status();
    status.context_used = Some(9_500);
    status.context_window = Some(500_000);
    let known = AppState::new(status, Vec::new());
    let top = row(&render(&known, 100, 30), 0);
    assert!(top.contains("9.5K / 500K"), "{top}");
}

#[test]
fn the_prompt_label_names_model_mode_gate_and_an_open_network() {
    let closed = AppState::new(default_status(), Vec::new());
    let text = buffer_text(&render(&closed, 100, 30));
    assert!(
        text.contains("claude-sonnet-5-5 · Smart · gate free"),
        "{text}"
    );
    assert!(!text.contains("net "), "{text}");

    let mut status = default_status();
    status.network = Some("allow".into());
    let open = AppState::new(status, Vec::new());
    let text = buffer_text(&render(&open, 100, 30));
    assert!(text.contains("net allow"), "{text}");
}

#[test]
fn the_screen_is_painted_with_the_theme_background() {
    let state = AppState::new(default_status(), Vec::new());
    let terminal = render(&state, 100, 30);
    let cell = &terminal.backend().buffer()[(98, 10)];
    assert_eq!(cell.bg, Color::Rgb(0x13, 0x13, 0x17));
}

#[test]
fn the_prompt_border_uses_the_theme_dim_colour() {
    let state = AppState::new(default_status(), Vec::new());
    let terminal = render(&state, 100, 30);
    let corners = cells_with(&terminal, "╭");
    assert_eq!(corners.len(), 1, "one box on screen");
    let cell = &terminal.backend().buffer()[corners[0]];
    assert_eq!(cell.fg, Color::Rgb(0x73, 0x6e, 0x84));
}

#[test]
fn only_a_running_turn_shows_the_activity_line() {
    let mut state = AppState::new(default_status(), Vec::new());
    assert!(!buffer_text(&render(&state, 100, 30)).contains("Working"));
    state.begin_turn();
    let text = buffer_text(&render(&state, 100, 30));
    assert!(text.contains("Working…"), "{text}");
    assert!(text.contains("Ctrl-C stop"), "{text}");
}

#[test]
fn the_hint_line_lists_the_keys() {
    let state = AppState::new(default_status(), Vec::new());
    let bottom = row(&render(&state, 100, 30), 29);
    assert!(bottom.contains("Shift+Tab"), "{bottom}");
    assert!(bottom.contains("commands"), "{bottom}");
}

#[test]
fn a_narrow_terminal_keeps_the_prompt_and_drops_the_hints() {
    let state = AppState::new(default_status(), Vec::new());
    let text = buffer_text(&render(&state, 30, 10));
    assert!(text.contains('❯'), "{text}");
    assert!(!text.contains("Shift+Tab"), "{text}");
}

#[test]
fn a_long_project_path_keeps_the_context_size_on_screen() {
    let mut status = default_status();
    status.project = Some(format!("~/{}", "deep/".repeat(40)));
    status.context_used = Some(9_500);
    status.context_window = Some(500_000);
    let state = AppState::new(status, Vec::new());
    let top = row(&render(&state, 60, 20), 0);
    assert!(top.contains("9.5K / 500K"), "{top}");
}

#[test]
fn control_characters_in_the_model_name_are_not_drawn() {
    let mut status = default_status();
    status.model = "evil\u{1b}[31mred".into();
    let state = AppState::new(status, vec!["notice".into()]);
    assert!(no_cell_holds_an_escape(&render(&state, 100, 30)));
}
