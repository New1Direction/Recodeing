//! How the terminal shows a helper's result: the same for a blocking call's tool result and for
//! a background helper's report.

use crate::terminal_safe;
use recode_core::ToolOutput;
use serde_json::Value;

/// The one-line status the terminal prints for a helper tool's result, if it has one.
pub(crate) fn status_line(tool: &str, output: &ToolOutput) -> Option<String> {
    if output.is_error {
        return None;
    }
    let data = &output.data;
    let kind = data
        .get("helper_kind")
        .and_then(Value::as_str)
        .map(terminal_safe)
        .unwrap_or_else(|| "unknown".into());
    if let Some(id) = data.get("background_id").and_then(Value::as_str) {
        return Some(format!(
            "[background helper {} ({kind}) started]",
            terminal_safe(id)
        ));
    }
    if tool != "delegate_investigation" {
        return None;
    }
    let errors = data
        .get("tool_errors")
        .and_then(Value::as_u64)
        .map(|count| count.to_string())
        .unwrap_or_else(|| "unknown".into());
    let truncated = if data.get("report_truncated").and_then(Value::as_bool) == Some(true) {
        "; report truncated"
    } else {
        ""
    };
    Some(format!(
        "[read-only {kind} helper finished; tool errors: {errors}{truncated}]"
    ))
}

/// Whether the result is an editable helper's proposal, which the terminal prints as a diff.
pub(crate) fn is_edit_proposal(tool: &str, output: &ToolOutput) -> bool {
    tool == "delegate_edit" && !output.is_error && output.data.get("background_id").is_none()
}

/// Print a helper tool's result, or a background helper's report, the same way.
pub(crate) fn print_helper_result(tool: &str, output: &ToolOutput) {
    if let Some(line) = status_line(tool, output) {
        eprintln!("{line}");
    }
    if is_edit_proposal(tool, output) {
        crate::print_edit_proposal(&output.text());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::ToolOutput;
    use serde_json::json;

    fn started(kind: &str) -> ToolOutput {
        let mut output = ToolOutput::ok("Started background helper bg1. Keep working.");
        output.data = json!({"background_id": "bg1", "helper_kind": kind});
        output
    }

    #[test]
    fn a_started_background_helper_is_not_called_finished() {
        assert_eq!(
            status_line("delegate_investigation", &started("code")).as_deref(),
            Some("[background helper bg1 (code) started]")
        );
        assert_eq!(
            status_line("delegate_edit", &started("edit")).as_deref(),
            Some("[background helper bg1 (edit) started]")
        );
        assert!(!is_edit_proposal("delegate_edit", &started("edit")));
    }

    #[test]
    fn a_finished_investigation_names_its_kind_and_tool_errors() {
        let mut output = ToolOutput::ok("Read-only code helper report");
        output.data = json!({"helper_kind": "tests", "tool_errors": 2, "report_truncated": true});
        assert_eq!(
            status_line("delegate_investigation", &output).as_deref(),
            Some("[read-only tests helper finished; tool errors: 2; report truncated]")
        );
        output.data = json!({});
        assert_eq!(
            status_line("delegate_investigation", &output).as_deref(),
            Some("[read-only unknown helper finished; tool errors: unknown]")
        );
    }

    #[test]
    fn only_a_finished_edit_helper_prints_a_proposal() {
        let proposal = ToolOutput::ok("{}");
        assert!(is_edit_proposal("delegate_edit", &proposal));
        assert!(!is_edit_proposal("delegate_investigation", &proposal));
        assert!(!is_edit_proposal(
            "delegate_edit",
            &ToolOutput::error("failed")
        ));
        assert_eq!(status_line("delegate_edit", &proposal), None);
        assert_eq!(status_line("read_file", &proposal), None);
    }
}
