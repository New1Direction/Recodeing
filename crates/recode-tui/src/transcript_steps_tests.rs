use super::*;
use crate::state::StatusInfo;

fn status() -> StatusInfo {
    StatusInfo {
        model: "m".into(),
        provider: "mock".into(),
        mode: "smart".into(),
        gate_mode: "workspace".into(),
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

fn step(name: &str, status: ToolStatus, detail: Option<&str>, text: &str) -> TranscriptEntry {
    TranscriptEntry {
        kind: EntryKind::ToolCall {
            name: name.into(),
            status,
            detail: detail.map(str::to_owned),
            diff: None,
        },
        text: text.into(),
    }
}

fn edit(path: &str, added: u32, removed: u32) -> TranscriptEntry {
    TranscriptEntry {
        kind: EntryKind::ToolCall {
            name: "patch".into(),
            status: ToolStatus::Done,
            detail: None,
            diff: Some(DiffView {
                path: path.into(),
                lines: vec!["-a".into(), "+b".into()],
                added,
                removed,
            }),
        },
        text: "Applied 1 edit(s)".into(),
    }
}

fn text_of(lines: &[Line<'static>]) -> String {
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn finished_steps_fold_into_one_line_that_says_what_happened() {
    let mut state = AppState::new(status(), Vec::new());
    state.entries.push(TranscriptEntry {
        kind: EntryKind::User,
        text: "the test fails, fix it".into(),
    });
    state
        .entries
        .push(step("list_files", ToolStatus::Done, None, "\"app.py\""));
    state.entries.push(TranscriptEntry {
        kind: EntryKind::Thinking,
        text: "hidden".into(),
    });
    state.entries.push(step(
        "read_file",
        ToolStatus::Done,
        Some("app.py"),
        "1: def add",
    ));
    state.entries.push(step(
        "read_file",
        ToolStatus::Done,
        Some("test_app.py"),
        "1: from",
    ));
    state
        .entries
        .push(step("patch", ToolStatus::Error, None, "needs a review"));
    state.entries.push(edit("app.py", 1, 1));
    state.entries.push(step(
        "execute_command",
        ToolStatus::Done,
        Some("pytest"),
        "exit 0",
    ));
    state.entries.push(TranscriptEntry {
        kind: EntryKind::Assistant,
        text: "Fixed.".into(),
    });
    let p = Palette::from_theme(&state.theme);
    let shown = text_of(&transcript_lines(&state, &p));
    assert!(
            shown.contains(
                "● Read app.py, test_app.py, searched the project, ran a command, edited app.py (+1 -1) · 1 step failed  ctrl+o to show"
            ),
            "{shown}"
        );
    assert!(!shown.contains("1: def add"), "{shown}");
    assert!(!shown.contains("-a"), "the diff is folded: {shown}");
    assert!(shown.contains("Fixed."), "{shown}");

    state.show_steps = true;
    let all = text_of(&transcript_lines(&state, &p));
    assert!(all.contains("● read_file app.py"), "{all}");
    assert!(all.contains("1: def add"), "{all}");
    assert!(all.contains("✗ patch"), "{all}");
    assert!(!all.contains("ctrl+o"), "{all}");
}

#[test]
fn a_running_step_shows_on_its_own_and_text_between_steps_splits_them() {
    let mut state = AppState::new(status(), Vec::new());
    state
        .entries
        .push(step("read_file", ToolStatus::Done, Some("a.rs"), "1: x"));
    state.entries.push(TranscriptEntry {
        kind: EntryKind::Assistant,
        text: "Now the tests.".into(),
    });
    state.entries.push(step(
        "execute_command",
        ToolStatus::Done,
        Some("make"),
        "exit 0",
    ));
    state.entries.push(step(
        "execute_command",
        ToolStatus::Running,
        Some("cargo test"),
        "",
    ));
    let units: Vec<Unit> = display_units(&state, false)
        .into_iter()
        .map(|(unit, _)| unit)
        .collect();
    assert_eq!(
        units,
        vec![
            Unit::Steps(vec![0]),
            Unit::Entry(1),
            Unit::Steps(vec![2]),
            Unit::Entry(3)
        ]
    );
    let p = Palette::from_theme(&state.theme);
    let shown = text_of(&transcript_lines(&state, &p));
    assert!(shown.contains("● Read a.rs"), "{shown}");
    assert!(shown.contains("● execute_command cargo test"), "{shown}");
}

#[test]
fn many_files_and_unknown_tools_are_counted() {
    let entries = [
        step("read_file", ToolStatus::Done, Some("a"), ""),
        step("read_file", ToolStatus::Done, Some("b"), ""),
        step("read_file", ToolStatus::Done, Some("c"), ""),
        step("read_file", ToolStatus::Done, Some("d"), ""),
        step("web_fetch", ToolStatus::Done, None, ""),
        step("web_fetch", ToolStatus::Done, None, ""),
        step("recall_read", ToolStatus::Done, None, "{}"),
    ];
    let refs: Vec<&TranscriptEntry> = entries.iter().collect();
    assert_eq!(
        steps_summary(&refs),
        StepsSummary {
            text: "Read 4 files, checked earlier conversations, used web_fetch 2 times".into(),
            failed: 0
        }
    );
    let failed = [step("patch", ToolStatus::Error, None, "")];
    let refs: Vec<&TranscriptEntry> = failed.iter().collect();
    assert_eq!(
        steps_summary(&refs),
        StepsSummary {
            text: "1 step".into(),
            failed: 1
        }
    );
}
