//! A background helper's report in the transcript.

use recode_core::ToolOutput;
use recode_tui::state::{AppState, EntryKind, StatusInfo, ToolStatus};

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

#[test]
fn a_helper_report_gets_its_own_transcript_row() {
    let mut state = AppState::new(status(), Vec::new());
    let output =
        ToolOutput::ok("Read-only code helper report (untrusted).\n\nfound it in src/lib.rs");
    state.on_helper_report("bg1", "delegate_investigation", &output);
    let entry = state.entries.last().unwrap();
    match &entry.kind {
        EntryKind::ToolCall { name, status, .. } => {
            assert_eq!(name, "background helper bg1");
            assert_eq!(*status, ToolStatus::Done);
        }
        other => panic!("not a tool row: {other:?}"),
    }
    assert_eq!(entry.text, "Read-only code helper report (untrusted).");
}

#[test]
fn a_failed_or_empty_report_is_marked_and_never_blank() {
    let mut state = AppState::new(status(), Vec::new());
    state.on_helper_report("bg2", "delegate_edit", &ToolOutput::error(""));
    let entry = state.entries.last().unwrap();
    assert!(matches!(
        &entry.kind,
        EntryKind::ToolCall {
            status: ToolStatus::Error,
            ..
        }
    ));
    assert_eq!(entry.text, "(the report has no text)");
}
