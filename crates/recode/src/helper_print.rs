//! How the terminal shows a helper's result: the same for a blocking call's tool result and for
//! a background helper's report. Also what it shows of a batch of helpers or of local workers.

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
        print_edit_proposal(&output.text());
    }
}

pub(crate) fn print_batch_status(text: &str) {
    let report: serde_json::Value = match serde_json::from_str(text) {
        Ok(report) => report,
        Err(_) => {
            eprintln!("[local worker report could not be displayed]");
            return;
        }
    };
    let Some(results) = report.get("results").and_then(serde_json::Value::as_array) else {
        eprintln!("[local worker report has no results]");
        return;
    };
    for result in results.iter().take(16) {
        let id = result
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let status = result
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let code = result
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map_or_else(String::new, |code| format!(" ({})", terminal_safe(code)));
        let shortened =
            if result.get("truncated").and_then(serde_json::Value::as_bool) == Some(true) {
                "; output shortened or omitted"
            } else {
                ""
            };
        eprintln!(
            "[worker {}: {}{}{shortened}]",
            terminal_safe(id),
            terminal_safe(status),
            code
        );
    }
}

fn print_edit_proposal(text: &str) {
    let Ok(proposal) = serde_json::from_str::<serde_json::Value>(text) else {
        eprintln!("[editable helper proposal could not be displayed]");
        return;
    };
    if proposal.get("format").and_then(serde_json::Value::as_str)
        != Some(recode_agent::EDIT_PROPOSAL_FORMAT)
    {
        eprintln!("[editable helper proposal has an unsupported format]");
        return;
    }
    let count = proposal
        .get("changed_path_count")
        .and_then(serde_json::Value::as_u64)
        .map_or_else(|| "unknown".into(), |value| value.to_string());
    let errors = proposal
        .get("tool_errors")
        .and_then(serde_json::Value::as_u64)
        .map_or_else(|| "unknown".into(), |value| value.to_string());
    let requests = proposal
        .get("model_requests")
        .and_then(|value| value.get("completed"))
        .and_then(serde_json::Value::as_u64)
        .map_or_else(|| "unknown".into(), |value| value.to_string());
    eprintln!(
        "[editable helper proposed {count} changed file(s); tool errors: {errors}; completed model requests: {requests}; source was not changed by the helper]"
    );
    let tokens = |name: &str| {
        proposal
            .get("model_usage")
            .and_then(|value| value.get(name))
            .and_then(serde_json::Value::as_u64)
            .map_or_else(|| "unknown".into(), |value| value.to_string())
    };
    eprintln!(
        "[provider-reported helper tokens: fresh input {}, output {}; actual cost unknown]",
        tokens("input_tokens"),
        tokens("output_tokens")
    );
    print_source_check(&proposal);
    print_diff(&proposal);
    if proposal
        .get("diff_redacted")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        eprintln!("[credential-like text was redacted from the diff]");
    }
}

fn print_source_check(proposal: &Value) {
    let checked = proposal
        .get("source_check")
        .and_then(|value| value.get("comparisons"))
        .and_then(serde_json::Value::as_array);
    let listed = proposal
        .get("changed_paths")
        .and_then(serde_json::Value::as_array);
    if let Some(checks) =
        checked.filter(|checks| listed.is_some_and(|paths| paths.len() == checks.len()))
    {
        let mut identical = 0usize;
        let mut different = 0usize;
        let mut unknown = 0usize;
        for check in checks {
            match check
                .get("content_comparison")
                .and_then(serde_json::Value::as_str)
            {
                Some("identical") => identical += 1,
                Some("different") => different += 1,
                _ => unknown += 1,
            }
        }
        let omitted = proposal
            .get("paths_omitted")
            .and_then(serde_json::Value::as_u64)
            .map_or_else(|| "unknown".into(), |value| value.to_string());
        eprintln!(
            "[listed paths compared with the source: identical {identical}, different {different}, unknown {unknown}; {omitted} paths omitted; comparison is not atomic]"
        );
        let mut mode_same = 0usize;
        let mut mode_different = 0usize;
        let mut mode_na = 0usize;
        let mut mode_unknown = 0usize;
        for check in checks {
            match check
                .get("mode_comparison")
                .and_then(serde_json::Value::as_str)
            {
                Some("identical") => mode_same += 1,
                Some("different") => mode_different += 1,
                Some("not_applicable") => mode_na += 1,
                _ => mode_unknown += 1,
            }
        }
        eprintln!(
            "[source permission bits: identical {mode_same}, different {mode_different}, not applicable {mode_na}, unknown {mode_unknown}; compared separately]"
        );
    } else {
        eprintln!("[source comparison unavailable; source state is unknown]");
    }
}

fn print_diff(proposal: &Value) {
    if let Some(diff) = proposal.get("diff").and_then(serde_json::Value::as_str) {
        let safe = terminal_safe(diff);
        let mut end = safe.len().min(8 * 1024);
        while !safe.is_char_boundary(end) {
            end -= 1;
        }
        if end > 0 {
            eprintln!("{}", &safe[..end]);
        }
        if end < safe.len()
            || proposal
                .get("diff_truncated")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        {
            eprintln!(
                "[diff preview is incomplete; --stream-json captures bounded tool results when enabled]"
            );
        }
    }
}

pub(crate) fn print_edit_batch(text: &str) {
    let Ok(batch) = serde_json::from_str::<serde_json::Value>(text) else {
        eprintln!("[editable helper batch could not be displayed]");
        return;
    };
    let results = batch.get("results").and_then(serde_json::Value::as_array);
    if batch.get("format").and_then(serde_json::Value::as_str)
        != Some(recode_agent::EDIT_BATCH_FORMAT)
        || !results.is_some_and(|results| {
            (2..=recode_agent::EDIT_BATCH_MAX_HELPERS).contains(&results.len())
        })
    {
        eprintln!("[editable helper batch has an unsupported format]");
        return;
    }
    if let Some(results) = results {
        eprintln!("[parallel editable proposals are separate; review conflicts before acting]");
        let overlap = batch.get("overlap");
        let overlap_count = overlap
            .and_then(|value| value.get("path_count"))
            .and_then(serde_json::Value::as_u64);
        if let Some(count) = overlap_count {
            eprintln!(
                "[exact paths touched by multiple helpers: {count}; other paths may still interact]"
            );
            let mut shown = 0u64;
            if let Some(paths) = overlap
                .and_then(|value| value.get("paths"))
                .and_then(serde_json::Value::as_array)
            {
                for entry in paths.iter().take(8) {
                    let path = entry
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("unknown");
                    let helpers = entry
                        .get("helpers")
                        .and_then(serde_json::Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(terminal_safe)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_else(|| "unknown".into());
                    let comparison = match entry
                        .get("content_comparison")
                        .and_then(serde_json::Value::as_str)
                    {
                        Some("identical") => "identical",
                        Some("different") => "different",
                        _ => "unknown",
                    };
                    eprintln!(
                        "  {}: {helpers} (copy contents: {comparison})",
                        terminal_safe(path)
                    );
                    shown += 1;
                }
            }
            if count > shown {
                eprintln!("[{} overlapping path(s) not shown]", count - shown);
            }
        } else {
            eprintln!("[overlapping paths: unknown]");
        }
        for result in results {
            let id = result
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            eprintln!("[editable helper {}]", terminal_safe(id));
            if let Some(proposal) = result.get("proposal")
                && let Ok(text) = serde_json::to_string(proposal)
            {
                print_edit_proposal(&text);
            } else {
                eprintln!("[editable helper proposal could not be displayed]");
            }
        }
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
