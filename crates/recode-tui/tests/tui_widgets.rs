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
        unplugged: false,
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
    assert!(text.contains("free mode"));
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
    // Every step in full: finished steps fold into one line by default.
    state.show_steps = true;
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
    assert!(text.contains("claude-sonnet-5-5 · free mode"), "{text}");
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
    assert!(text.contains("claude-sonnet-5-5 · free mode"), "{text}");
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

/// The default theme's (prism) shaded-block colour.
const PRISM_CARD: Color = Color::Rgb(0x1d, 0x1d, 0x26);

fn rows_containing(terminal: &Terminal<TestBackend>, needle: &str) -> Vec<u16> {
    let height = terminal.backend().buffer().area.height;
    (0..height)
        .filter(|y| row(terminal, *y).contains(needle))
        .collect()
}

#[test]
fn a_user_message_is_a_shaded_block_with_the_prompt_mark() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("hello".into());
    let terminal = render(&state, 100, 30);
    let rows = rows_containing(&terminal, "❯ hello");
    assert_eq!(rows.len(), 1, "{}", buffer_text(&terminal));
    let buf = terminal.backend().buffer();
    assert_eq!(buf[(2, rows[0])].bg, PRISM_CARD);
    assert_eq!(buf[(98, rows[0])].bg, PRISM_CARD);
}

#[test]
fn a_long_user_message_is_shaded_on_every_wrapped_row() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("word ".repeat(40).trim().to_owned());
    let terminal = render(&state, 60, 30);
    let rows = rows_containing(&terminal, "word");
    assert!(rows.len() > 1, "{}", buffer_text(&terminal));
    let buf = terminal.backend().buffer();
    for y in rows {
        assert_eq!(buf[(2, y)].bg, PRISM_CARD, "row {y}");
        assert_eq!(buf[(56, y)].bg, PRISM_CARD, "row {y}");
    }
}

#[test]
fn notices_and_tools_use_marks_not_bracket_labels() {
    let mut state = AppState::new(default_status(), Vec::new());
    // Every step in full: finished steps fold into one line by default.
    state.show_steps = true;
    state.submit_text("go".into());
    let call = ToolCall {
        id: "c1".into(),
        name: "read_file".into(),
        input: json!({"path": "src/a.rs"}),
    };
    state.on_tool_started(&call);
    let output = ToolOutput {
        parts: vec![Part::text("12 lines")],
        is_error: false,
        display: None,
        data: serde_json::Value::Null,
    };
    state.on_tool_finished(&call, &output, 3);
    state.push_notice("checkpoint saved", false);
    let text = buffer_text(&render(&state, 100, 30));
    assert!(!text.contains("[notice]"), "{text}");
    assert!(!text.contains("[tool"), "{text}");
    assert!(text.contains("● read_file"), "{text}");
    assert!(text.contains("· checkpoint saved"), "{text}");
}

#[test]
fn a_reply_is_drawn_with_light_markdown() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("plan?".into());
    state.on_text_delta("## Plan\nThe **first** step");
    let text = buffer_text(&render(&state, 100, 30));
    assert!(text.contains("Plan"), "{text}");
    assert!(!text.contains("## Plan"), "{text}");
    assert!(text.contains("The first step"), "{text}");
}

#[test]
fn the_transcript_has_no_box() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("hello".into());
    state.on_text_delta("hi there");
    let terminal = render(&state, 100, 30);
    assert!(!buffer_text(&terminal).contains("Transcript"));
    assert_eq!(cells_with(&terminal, "╭").len(), 1);
}

#[test]
fn control_characters_in_a_reply_are_not_drawn() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.on_text_delta("a\u{1b}[2Jb");
    assert!(no_cell_holds_an_escape(&render(&state, 100, 30)));
}

#[test]
fn the_approval_modal_uses_theme_colours() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.open_modal(Question {
        kind: QuestionKind::Permission,
        title: "Allow write_file on approved.txt?".into(),
        detail: None,
        options: vec!["allow once".into(), "deny".into()],
        allow_other: false,
    });
    let terminal = render(&state, 100, 30);
    let y = rows_containing(&terminal, "Allow write_file")[0];
    let x = row(&terminal, y)
        .chars()
        .position(|ch| ch == 'A')
        .expect("title") as u16;
    let cell = &terminal.backend().buffer()[(x, y)];
    assert_eq!(cell.fg, Color::Rgb(0xc4, 0xb5, 0xfd), "prism secondary");
    assert_ne!(
        cell.bg,
        Color::Reset,
        "the popup is filled, not cleared to the terminal"
    );
}

#[test]
fn the_approval_popup_is_only_as_tall_as_its_question() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.open_modal(Question {
        kind: QuestionKind::Permission,
        title: "Allow execute_command?".into(),
        detail: Some("cargo test".into()),
        options: vec!["allow once".into(), "deny".into()],
        allow_other: false,
    });
    let terminal = render(&state, 100, 30);
    let footer = rows_containing(&terminal, "Esc deny")[0];
    assert!(
        row(&terminal, footer + 1).contains('╰'),
        "the border closes right under the keys:\n{}",
        buffer_text(&terminal)
    );
}

#[test]
fn a_short_terminal_still_shows_the_gate_and_an_open_network() {
    let mut status = default_status();
    status.network = Some("allow".into());
    let mut state = AppState::new(status, Vec::new());
    state.submit_text("hi".into());
    for (width, height) in [(80, 11), (30, 10)] {
        let text = buffer_text(&render(&state, width, height));
        assert!(text.contains("free mode"), "{width}x{height}:\n{text}");
        assert!(text.contains("net allow"), "{width}x{height}:\n{text}");
    }
}

#[test]
fn a_long_model_name_is_cut_before_the_gate_or_the_network() {
    let mut status = default_status();
    status.model = "openrouter/anthropic/claude-sonnet-5-5-long-variant".into();
    status.network = Some("allow".into());
    let state = AppState::new(status, Vec::new());
    let text = buffer_text(&render(&state, 45, 30));
    assert!(text.contains("free mode"), "{text}");
    assert!(text.contains("net allow"), "{text}");
}

#[test]
fn notices_before_the_first_message_scroll_into_view() {
    let mut state = AppState::new(default_status(), vec!["[saved conversation: tk_01]".into()]);
    for idx in 0..40 {
        state.push_notice(&format!("note {idx}"), false);
    }
    let text = buffer_text(&render(&state, 80, 24));
    assert!(text.contains("note 39"), "{text}");
}

#[test]
fn shell_output_shows_its_last_line_and_no_trailing_blank_row() {
    let mut state = AppState::new(default_status(), Vec::new());
    // Every step in full: finished steps fold into one line by default.
    state.show_steps = true;
    state.submit_text("x".into());
    let output: String = (1..=20).map(|idx| format!("line {idx}\n")).collect();
    state.push_shell_output("seq 20", &output, true);
    state.push_notice("after", false);
    let terminal = render(&state, 100, 40);
    let last = rows_containing(&terminal, "line 20");
    assert_eq!(last.len(), 1, "{}", buffer_text(&terminal));
    assert!(
        row(&terminal, last[0] + 1).contains("· after"),
        "{}",
        buffer_text(&terminal)
    );
}

fn open_long_question(state: &mut AppState, detail: String) {
    state.open_modal(Question {
        kind: QuestionKind::Permission,
        title: "Run this command?".into(),
        detail: Some(detail),
        options: vec!["allow once".into(), "always allow".into(), "deny".into()],
        allow_other: false,
    });
}

#[test]
fn a_popup_with_long_words_keeps_every_option_and_the_keys() {
    let mut state = AppState::new(default_status(), Vec::new());
    let detail = ["a", "b", "c", "d"].map(|ch| ch.repeat(40)).join(" ");
    open_long_question(&mut state, detail);
    let text = buffer_text(&render(&state, 100, 30));
    for needle in ["allow once", "always allow", "3. deny", "Esc deny"] {
        assert!(text.contains(needle), "{needle} missing:\n{text}");
    }
}

#[test]
fn a_popup_with_a_long_detail_keeps_every_option_and_the_keys() {
    let mut state = AppState::new(default_status(), Vec::new());
    let detail = (0..60)
        .map(|idx| format!("line {idx}"))
        .collect::<Vec<_>>()
        .join("\n");
    open_long_question(&mut state, detail);
    let text = buffer_text(&render(&state, 100, 30));
    for needle in ["allow once", "always allow", "3. deny", "Esc deny"] {
        assert!(text.contains(needle), "{needle} missing:\n{text}");
    }
}

#[test]
fn a_failed_tool_reads_as_failed_without_colour() {
    let mut state = AppState::new(default_status(), Vec::new());
    // Every step in full: finished steps fold into one line by default.
    state.show_steps = true;
    state.submit_text("go".into());
    let call = ToolCall {
        id: "c1".into(),
        name: "patch".into(),
        input: json!({"path": "src/a.rs"}),
    };
    state.on_tool_started(&call);
    let output = ToolOutput {
        parts: vec![Part::text("stale review id")],
        is_error: true,
        display: None,
        data: serde_json::Value::Null,
    };
    state.on_tool_finished(&call, &output, 3);
    let text = buffer_text(&render(&state, 100, 30));
    assert!(text.contains("✗ patch"), "{text}");
    assert!(!text.contains("● patch"), "{text}");
}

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

#[test]
fn a_long_reply_wraps_between_words_not_inside_them() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("go".into());
    let words: Vec<String> = (1..=12).map(|idx| format!("word{idx:02}")).collect();
    state.on_text_delta(&words.join(" "));
    // 33 columns leave 30 for the conversation: four words and a space fill 34, so a
    // break by characters would split the fifth word.
    let text = buffer_text(&render(&state, 33, 20));
    for word in &words {
        assert!(text.contains(word.as_str()), "{word} was split:\n{text}");
    }
}

#[test]
fn a_word_longer_than_the_row_still_breaks_and_loses_nothing() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("go".into());
    state.on_text_delta(&format!("{} END_TAIL", "x".repeat(80)));
    let text = buffer_text(&render(&state, 33, 20));
    assert_eq!(text.matches('x').count(), 80, "{text}");
    assert!(text.contains("END_TAIL"), "{text}");
}

#[test]
fn unplugged_mode_is_named_on_the_prompt_box_and_the_welcome_card() {
    let mut status = default_status();
    status.unplugged = true;
    let state = AppState::new(status, Vec::new());
    let terminal = render(&state, 100, 30);
    let text = buffer_text(&terminal);
    assert!(
        text.contains("claude-sonnet-5-5 · free mode · unplugged"),
        "{text}"
    );
    assert!(
        text.contains("Unplugged: the model gets one tool and a meter"),
        "{text}"
    );
    // The word stands out from the rest of the prompt label.
    let label_row = rows_containing(&terminal, "free mode · unplugged")[0];
    let buf = terminal.backend().buffer();
    let colour_of = |word: &str| {
        let line = row(&terminal, label_row);
        let at = line.find(word).unwrap();
        let x = line[..at].chars().count() as u16;
        buf[(x, label_row)].fg
    };
    assert_ne!(colour_of("unplugged"), colour_of("free mode"));

    let plugged = buffer_text(&render(
        &AppState::new(default_status(), Vec::new()),
        100,
        30,
    ));
    assert!(!plugged.to_lowercase().contains("unplugged"), "{plugged}");
}

#[test]
fn a_short_terminal_still_shows_unplugged_with_the_gate() {
    let mut status = default_status();
    status.unplugged = true;
    let mut state = AppState::new(status, Vec::new());
    state.submit_text("hi".into());
    for (width, height) in [(80, 11), (100, 30)] {
        let text = buffer_text(&render(&state, width, height));
        assert!(text.contains("free mode"), "{width}x{height}:\n{text}");
        assert!(text.contains("unplugged"), "{width}x{height}:\n{text}");
    }
}

#[test]
fn unplugged_meter_lines_show_in_the_conversation() {
    let mut state = AppState::new(default_status(), Vec::new());
    state.submit_text("hi".into());
    state.push_meter("[meter] step 1 · context 10.0k of 200.0k · cost unknown, $5.00 ceiling · 3s");
    let text = buffer_text(&render(&state, 110, 30));
    assert!(
        text.contains("meter step 1 · context 10.0k of 200.0k · cost unknown, $5.00 ceiling · 3s"),
        "{text}"
    );
    assert!(!text.contains("[meter]"), "{text}");
}

#[test]
fn a_small_screen_shows_each_part_of_the_top_line_whole_or_not_at_all() {
    for network in [None, Some("allow")] {
        let mut status = default_status();
        status.unplugged = true;
        status.network = network.map(Into::into);
        status.context_used = Some(12_000);
        status.context_window = Some(200_000);
        status.project = Some("/Users/someone/projects/a-long-project-name".into());
        let mut state = AppState::new(status, Vec::new());
        state.submit_text("hi".into());
        let safety = match network {
            Some(_) => "free mode · net allow · unplugged",
            None => "free mode · unplugged",
        };
        let narrowest = u16::try_from(safety.chars().count()).unwrap();
        for height in [10, 30] {
            for width in narrowest..=60 {
                let terminal = render(&state, width, height);
                let text = buffer_text(&terminal);
                // The gate, the network and unplugged mode stay whole wherever they fit.
                assert!(text.contains(safety), "{width}x{height}:\n{text}");
                let top = row(&terminal, 0);
                // Nothing is drawn over the wordmark, and the context size is never cut to a
                // number that reads as a different one (`12K / 2`).
                assert!(
                    top.contains(" recode ") || !top.contains("rec"),
                    "{width}x{height}: {top}"
                );
                assert!(
                    top.contains("12K / 200K") || !top.contains("12K"),
                    "{width}x{height}: {top}"
                );
            }
        }
    }
}
