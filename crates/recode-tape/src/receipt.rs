//! Deterministic task verification receipts & RL outcome extraction.
//!
//! Analyzes append-only message history to extract:
//! - files modified by dedicated edit tools (`patch`, `write_file`, `delete_file`, `move_file`),
//! - commands & verification checks (`cargo test`, `pytest`, `npm test`, etc.) and exit codes,
//! - shell-fallback count after refused/failed dedicated tools, and
//! - a deterministic RL outcome grade (`"verified_pass"`, `"verified_fail"`, `"unverified"`).

use crate::redact::redact_string;
use recode_core::{Block, Message, Part, Role};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

const EDIT_TOOLS: &[&str] = &[
    "patch",
    "edit_file",
    "patch_files",
    "write_file",
    "delete_file",
    "move_file",
];

const DEDICATED_WORKSPACE_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "patch",
    "edit_file",
    "patch_files",
    "preview_patch",
    "list_files",
    "search_code",
    "find_files",
    "code_graph",
    "list_symbols",
    "delete_file",
    "move_file",
];

/// Outcome of one shell or sandbox command invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub command: String,
    pub exit_code: Option<i32>,
    pub is_verification: bool,
    pub is_error: bool,
}

/// Deterministic summary of what a conversation actually modified and verified.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationReceipt {
    pub files_modified: Vec<String>,
    pub commands: Vec<CommandOutcome>,
    pub checks_passed: usize,
    pub checks_failed: usize,
    pub shell_fallbacks: usize,
    /// `"verified_pass"`, `"verified_fail"`, or `"unverified"`.
    pub rl_grade: String,
    pub verified_pass: bool,
}

/// Whether a command looks like a check of the project: its tests, its build or its linter.
pub fn is_check(cmd: &str) -> bool {
    let low = cmd.to_ascii_lowercase();
    let markers = [
        "cargo test",
        "cargo check",
        "cargo clippy",
        "cargo build",
        "pytest",
        "python -m unittest",
        "python3 -m unittest",
        "npm test",
        "npm run test",
        "npm run lint",
        "npm run build",
        "pnpm test",
        "yarn test",
        "bun test",
        "vitest",
        "jest",
        "go test",
        "make test",
        "node --check",
        "tsc",
        "ruff",
        "eslint",
        "mypy",
        "pyright",
    ];
    markers.iter().any(|m| low.contains(m))
}

fn parse_exit_code(text: &str) -> Option<i32> {
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("exit code ")
            && let Ok(code) = rest.trim().parse::<i32>()
        {
            return Some(code);
        }
        if let Some(rest) = trimmed.strip_prefix("exit_code:")
            && let Ok(code) = rest.trim().parse::<i32>()
        {
            return Some(code);
        }
    }
    None
}

fn extract_modified_paths(tool_name: &str, input: &serde_json::Value, out: &mut BTreeSet<String>) {
    if !EDIT_TOOLS.contains(&tool_name) {
        return;
    }
    if let Some(path) = input.get("path").and_then(|v| v.as_str())
        && !path.trim().is_empty()
    {
        out.insert(redact_string(path).0);
    }
    for key in ["from", "to"] {
        if let Some(path) = input.get(key).and_then(|v| v.as_str())
            && !path.trim().is_empty()
        {
            out.insert(redact_string(path).0);
        }
    }
    if let Some(files) = input.get("files").and_then(|v| v.as_array()) {
        for item in files {
            if let Some(path) = item.get("path").and_then(|v| v.as_str())
                && !path.trim().is_empty()
            {
                out.insert(redact_string(path).0);
            }
        }
    }
}

fn truncate_command(cmd: &str) -> String {
    let single = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = redact_string(&single).0;
    let mut out = String::new();
    for (idx, ch) in clean.chars().enumerate() {
        if idx >= 180 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Deterministically extract a [`VerificationReceipt`] from raw stored messages.
pub fn extract_receipt(messages: &[Message]) -> VerificationReceipt {
    extract_receipt_iter(messages.iter())
}

/// Deterministically extract a [`VerificationReceipt`] from borrowed messages without cloning.
pub fn extract_receipt_iter<'a>(
    messages: impl IntoIterator<Item = &'a Message>,
) -> VerificationReceipt {
    let mut files = BTreeSet::new();
    let mut cmd_calls: HashMap<String, (usize, bool)> = HashMap::new();
    let mut call_names: HashMap<String, String> = HashMap::new();
    let mut commands: Vec<CommandOutcome> = Vec::new();
    let mut shell_fallbacks = 0usize;
    let mut pending_dedicated_err = false;

    for msg in messages {
        match msg.role {
            Role::Assistant => {
                for block in &msg.blocks {
                    if let Block::ToolCall { id, name, input } = block {
                        call_names.insert(id.clone(), name.clone());
                        extract_modified_paths(name, input, &mut files);
                        if matches!(name.as_str(), "execute_command" | "vm_exec") {
                            if pending_dedicated_err && name == "execute_command" {
                                shell_fallbacks += 1;
                                pending_dedicated_err = false;
                            }
                            let cmd_text =
                                input.get("command").and_then(|v| v.as_str()).unwrap_or("");
                            let clean_cmd = truncate_command(cmd_text);
                            let is_ver = is_check(&clean_cmd);
                            let idx = commands.len();
                            commands.push(CommandOutcome {
                                command: clean_cmd,
                                exit_code: None,
                                is_verification: is_ver,
                                is_error: false,
                            });
                            cmd_calls.insert(id.clone(), (idx, is_ver));
                        } else if name == "verify_ui" {
                            let target = input
                                .get("target")
                                .and_then(|v| v.as_str())
                                .unwrap_or("index.html");
                            let idx = commands.len();
                            commands.push(CommandOutcome {
                                command: truncate_command(&format!("verify_ui {target}")),
                                exit_code: None,
                                is_verification: true,
                                is_error: false,
                            });
                            cmd_calls.insert(id.clone(), (idx, true));
                        }
                    }
                }
            }
            Role::User => {
                for block in &msg.blocks {
                    if let Block::ToolResult {
                        call_id,
                        is_error,
                        parts,
                    } = block
                    {
                        if let Some(tool_name) = call_names.get(call_id)
                            && DEDICATED_WORKSPACE_TOOLS.contains(&tool_name.as_str())
                        {
                            pending_dedicated_err = *is_error;
                        }
                        if let Some(&(idx, _)) = cmd_calls.get(call_id) {
                            let joined = parts
                                .iter()
                                .filter_map(|p| match p {
                                    Part::Text { text } => Some(text.as_str()),
                                    Part::Image { .. } => None,
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            let code = parse_exit_code(&joined);
                            if let Some(entry) = commands.get_mut(idx) {
                                entry.exit_code = code;
                                entry.is_error = *is_error || code.is_some_and(|c| c != 0);
                            }
                        }
                    }
                }
            }
            Role::System => {}
        }
    }

    let mut checks_passed = 0usize;
    let mut checks_failed = 0usize;
    let mut last_verification_passed: Option<bool> = None;

    for cmd in &commands {
        if cmd.is_verification {
            // Only a reported exit code of 0 is a pass. An unknown exit code is not zero.
            let passed = !cmd.is_error && cmd.exit_code == Some(0);
            if passed {
                checks_passed += 1;
            } else {
                checks_failed += 1;
            }
            last_verification_passed = Some(passed);
        }
    }

    let (rl_grade, verified_pass) = match last_verification_passed {
        Some(true) => ("verified_pass".to_string(), true),
        Some(false) => ("verified_fail".to_string(), false),
        None => ("unverified".to_string(), false),
    };

    VerificationReceipt {
        files_modified: files.into_iter().collect(),
        commands,
        checks_passed,
        checks_failed,
        shell_fallbacks,
        rl_grade,
        verified_pass,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_receipt_grades_verified_pass_fail_and_fallbacks() {
        let msgs = vec![
            Message::user("Fix the bug"),
            Message::assistant(vec![Block::ToolCall {
                id: "c1".into(),
                name: "patch".into(),
                input: json!({ "path": "src/lib.rs", "edits": [] }),
            }]),
            Message::tool_results(vec![Block::tool_result_text(
                "c1",
                "patched src/lib.rs",
                false,
            )]),
            Message::assistant(vec![Block::ToolCall {
                id: "c2".into(),
                name: "execute_command".into(),
                input: json!({ "command": "cargo test -p mycrate" }),
            }]),
            Message::tool_results(vec![Block::tool_result_text(
                "c2",
                "exit code 1\nFAILED",
                true,
            )]),
            // A retry after fixing passes:
            Message::assistant(vec![Block::ToolCall {
                id: "c3".into(),
                name: "execute_command".into(),
                input: json!({ "command": "cargo test -p mycrate" }),
            }]),
            Message::tool_results(vec![Block::tool_result_text(
                "c3",
                "exit code 0\n2 passed",
                false,
            )]),
        ];

        let r = extract_receipt(&msgs);
        assert_eq!(r.files_modified, vec!["src/lib.rs".to_string()]);
        assert_eq!(r.checks_failed, 1);
        assert_eq!(r.checks_passed, 1);
        assert!(r.verified_pass);
        assert_eq!(r.rl_grade, "verified_pass");
        assert_eq!(r.shell_fallbacks, 0);
    }

    #[test]
    fn extract_receipt_counts_shell_fallback_and_unverified() {
        let msgs = vec![
            Message::assistant(vec![Block::ToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                input: json!({ "path": "big.log" }),
            }]),
            Message::tool_results(vec![Block::tool_result_text("c1", "too large", true)]),
            Message::assistant(vec![Block::ToolCall {
                id: "c2".into(),
                name: "execute_command".into(),
                input: json!({ "command": "head -n 20 big.log" }),
            }]),
            Message::tool_results(vec![Block::tool_result_text("c2", "exit code 0", false)]),
        ];

        let r = extract_receipt(&msgs);
        assert_eq!(r.shell_fallbacks, 1);
        assert_eq!(r.rl_grade, "unverified");
        assert!(!r.verified_pass);
    }

    #[test]
    fn a_check_with_an_unknown_exit_code_is_a_fail_not_a_pass() {
        // Unknown is not zero: a check that reported no exit code, or whose result never came
        // back, did not pass.
        let check = |id: &str| {
            Message::assistant(vec![Block::ToolCall {
                id: id.into(),
                name: "execute_command".into(),
                input: json!({ "command": "cargo test" }),
            }])
        };
        let no_code = vec![
            check("c1"),
            Message::tool_results(vec![Block::tool_result_text(
                "c1",
                "exit status unknown\n2 passed",
                false,
            )]),
        ];
        let no_result = vec![check("c1")];

        for msgs in [no_code, no_result] {
            let r = extract_receipt(&msgs);

            assert_eq!(r.checks_passed, 0);
            assert_eq!(r.checks_failed, 1);
            assert_eq!(r.rl_grade, "verified_fail");
            assert!(!r.verified_pass);
        }
    }
}
