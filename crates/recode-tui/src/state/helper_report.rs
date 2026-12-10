//! A background helper's report in the transcript.

use super::{AppState, EntryKind, ToolStatus, TranscriptEntry};
use crate::sanitize::{redact_and_sanitize, sanitize_terminal_text};
use recode_core::ToolOutput;

impl AppState {
    /// A background helper's report: a finished row of its own, named for the helper, showing the
    /// report's first line as a finished tool's row does.
    pub fn on_helper_report(&mut self, id: &str, tool: &str, output: &ToolOutput) {
        self.active_thinking_idx = None;
        self.active_text_idx = None;
        let summary = redact_and_sanitize(output.text().trim());
        let first_line = summary.lines().next().unwrap_or("").to_owned();
        let status = if output.is_error {
            ToolStatus::Error
        } else {
            ToolStatus::Done
        };
        self.entries.push(TranscriptEntry {
            kind: EntryKind::ToolCall {
                name: format!("background helper {}", sanitize_terminal_text(id)),
                status,
                detail: Some(sanitize_terminal_text(tool)),
                diff: None,
            },
            text: if first_line.is_empty() {
                "(the report has no text)".into()
            } else {
                first_line
            },
        });
    }
}
