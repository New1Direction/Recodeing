//! Semantic classification of shell command outcomes: expected nonzero exits, pending CI checks,
//! SIGPIPE script aborts under `pipefail`, masked stderr failures, and braille spinner stripping.
//!
//! # Limits
//! - Classification is purely syntactic over command text, exit status, and captured output; it
//!   never executes extra probes or mutates `is_error`.
//! - Custom wrappers that obscure `gh` or `grep` inside external scripts are not recognized.

/// Semantic category for a completed shell command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExitSemantics {
    Ok,
    NoMatch,
    CiPending,
    CiFailing,
    SigpipeAborted,
    MaskedFailure,
    Failed,
}

impl ExitSemantics {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NoMatch => "no_match",
            Self::CiPending => "ci_pending",
            Self::CiFailing => "ci_failing",
            Self::SigpipeAborted => "sigpipe_aborted",
            Self::MaskedFailure => "masked_failure",
            Self::Failed => "failed",
        }
    }
}

/// Structured command outcome annotations derived from exit status and streams.
pub(super) struct CommandSemantics {
    pub(super) kind: ExitSemantics,
    pub(super) ci_target: Option<String>,
    pub(super) ci_watch: bool,
    pub(super) strip_spinners: bool,
    pub(super) recovery_note: Option<&'static str>,
}

/// Classify a command's semantic outcome, strip standalone braille spinner lines when applicable,
/// and return the formatted body along with the structured annotations.
pub(super) fn analyze_and_format(
    command: &str,
    exit_code: Option<i32>,
    signal: Option<i32>,
    notice: &str,
    status: &str,
    stdout: &str,
    stderr: &str,
) -> (CommandSemantics, String) {
    let sem = analyze(command, exit_code, signal, stdout, stderr);
    let shown_stdout = if sem.strip_spinners {
        strip_braille_spinner_lines(stdout)
    } else {
        stdout.to_owned()
    };
    let mut text =
        format!("{notice}{status}\n--- stdout ---\n{shown_stdout}\n--- stderr ---\n{stderr}");
    if let Some(note) = sem.recovery_note {
        text.push_str(note);
    }
    (sem, text)
}

/// Classify a command's semantic outcome and compute any compact recovery note.
pub(super) fn analyze(
    command: &str,
    exit_code: Option<i32>,
    signal: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> CommandSemantics {
    let ci_info = detect_ci_command(command);
    let strip_spinners = ci_info.is_some() && has_braille_spinner_line(stdout);

    if let Some((target, is_watch)) = ci_info {
        let pending = exit_code == Some(8) || output_indicates_ci_pending(stdout, stderr);
        let failing = exit_code == Some(1) && output_indicates_ci_failing(stdout, stderr);
        let kind = if pending {
            ExitSemantics::CiPending
        } else if failing {
            ExitSemantics::CiFailing
        } else if exit_code == Some(0) && !has_masked_stderr_error(stderr) {
            ExitSemantics::Ok
        } else if exit_code == Some(0) {
            ExitSemantics::MaskedFailure
        } else {
            ExitSemantics::Failed
        };
        let recovery_note = match kind {
            ExitSemantics::MaskedFailure => Some(
                "\n[Recodeing shell-note] A sub-command error was masked to exit 0; inspect stderr above before assuming success.",
            ),
            _ => None,
        };
        return CommandSemantics {
            kind,
            ci_target: Some(target),
            ci_watch: is_watch,
            strip_spinners,
            recovery_note,
        };
    }

    if (exit_code == Some(141) || signal == Some(13))
        && (command.contains("pipefail") || command.contains("| head"))
    {
        return CommandSemantics {
            kind: ExitSemantics::SigpipeAborted,
            ci_target: None,
            ci_watch: false,
            strip_spinners: false,
            recovery_note: Some(
                "\n[Recodeing shell-note] Command exited 141 (SIGPIPE under `pipefail`, typically from piping into `head`). Subsequent commands in the script did not run; avoid `pipefail` with `| head` or bound output directly.",
            ),
        };
    }

    if exit_code == Some(1) && is_expected_nomatch(command, stdout, stderr) {
        return CommandSemantics {
            kind: ExitSemantics::NoMatch,
            ci_target: None,
            ci_watch: false,
            strip_spinners: false,
            recovery_note: None,
        };
    }

    let python_edit_miss = is_python_inline_edit(command)
        && (stderr.contains("AssertionError")
            || stderr.contains("ValueError: substring not found"));

    if exit_code == Some(0) {
        if python_edit_miss {
            return CommandSemantics {
                kind: ExitSemantics::MaskedFailure,
                ci_target: None,
                ci_watch: false,
                strip_spinners: false,
                recovery_note: Some(
                    "\n[Recodeing shell-note] An inline Python edit error was masked to exit 0; use the `patch` tool instead (indentation-tolerant matching with current-region snippets on miss).",
                ),
            };
        }
        if has_masked_stderr_error(stderr) {
            return CommandSemantics {
                kind: ExitSemantics::MaskedFailure,
                ci_target: None,
                ci_watch: false,
                strip_spinners: false,
                recovery_note: Some(
                    "\n[Recodeing shell-note] A sub-command error was masked to exit 0 (for example by `;` or `|| true`); inspect stderr above before assuming success.",
                ),
            };
        }
        return CommandSemantics {
            kind: ExitSemantics::Ok,
            ci_target: None,
            ci_watch: false,
            strip_spinners: false,
            recovery_note: None,
        };
    }

    let recovery_note = python_edit_miss.then_some(
        "\n[Recodeing shell-note] Inline Python edit failed to match; use the `patch` tool instead (it supports indentation-tolerant matching and returns the current region text on miss).",
    );
    CommandSemantics {
        kind: ExitSemantics::Failed,
        ci_target: None,
        ci_watch: false,
        strip_spinners: false,
        recovery_note,
    }
}

/// Strip standalone progress-spinner lines (braille characters `U+2800..=U+28FF`) from `text`.
pub(super) fn strip_braille_spinner_lines(text: &str) -> String {
    let mut kept = Vec::new();
    for line in text.lines() {
        if !is_braille_spinner_line(line) {
            kept.push(line);
        }
    }
    let mut out = kept.join("\n");
    if text.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

fn is_braille_spinner_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| ('\u{2800}'..='\u{28FF}').contains(&c))
}

fn has_braille_spinner_line(text: &str) -> bool {
    text.lines().any(is_braille_spinner_line)
}

fn detect_ci_command(command: &str) -> Option<(String, bool)> {
    let tokens: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&'))
        .filter(|t| !t.is_empty())
        .collect();
    for (idx, tok) in tokens.iter().enumerate() {
        let base = tok.rsplit('/').next().unwrap_or(tok);
        if base != "gh" {
            continue;
        }
        let sub1 = tokens.get(idx + 1).copied().unwrap_or("");
        let sub2 = tokens.get(idx + 2).copied().unwrap_or("");
        let rest = &tokens[idx + 1..];
        let is_watch = rest.contains(&"--watch") || (sub1 == "run" && sub2 == "watch");
        if sub1 == "pr" && matches!(sub2, "checks" | "view") {
            let pr_view_ci = sub2 == "checks" || command.contains("statusCheckRollup");
            if !pr_view_ci {
                continue;
            }
            let target = extract_number_after(&tokens[idx + 3..])
                .map_or_else(|| "pr:current".to_owned(), |n| format!("pr#{n}"));
            return Some((target, is_watch));
        }
        if sub1 == "run" && matches!(sub2, "list" | "view" | "watch") {
            let target = extract_number_after(&tokens[idx + 3..])
                .map(|n| format!("run#{n}"))
                .or_else(|| {
                    extract_flag_value(&tokens[idx + 3..], &["-b", "--branch"])
                        .map(|b| format!("branch:{b}"))
                })
                .unwrap_or_else(|| "gh-run".to_owned());
            return Some((target, is_watch));
        }
        if sub1 == "api"
            && rest
                .iter()
                .any(|t| t.contains("actions/runs") || t.contains("check-runs"))
        {
            let target = rest
                .iter()
                .find_map(|t| extract_run_id_from_api(t))
                .map_or_else(|| "gh-api-ci".to_owned(), |n| format!("run#{n}"));
            return Some((target, is_watch));
        }
    }
    None
}

fn extract_number_after(tokens: &[&str]) -> Option<String> {
    let mut skip_next = false;
    for tok in tokens {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(
            *tok,
            "-R" | "--repo" | "-i" | "--interval" | "--jq" | "--json" | "-b" | "--branch"
        ) {
            skip_next = true;
            continue;
        }
        if tok.starts_with('-') {
            continue;
        }
        let clean = tok.trim_matches(|c: char| !c.is_ascii_digit());
        if !clean.is_empty() && clean.bytes().all(|b| b.is_ascii_digit()) {
            return Some(clean.to_owned());
        }
        break;
    }
    None
}

fn extract_flag_value<'a>(tokens: &[&'a str], flags: &[&str]) -> Option<&'a str> {
    for pair in tokens.windows(2) {
        if flags.contains(&pair[0]) && !pair[1].starts_with('-') {
            return Some(pair[1].trim_matches(['"', '\'']));
        }
    }
    None
}

fn extract_run_id_from_api(path: &str) -> Option<String> {
    let (_, tail) = path.split_once("actions/runs/")?;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

fn output_indicates_ci_pending(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stdout}\n{stderr}");
    if combined.contains("Some checks are still pending") {
        return true;
    }
    if combined.contains("All checks were successful") {
        return false;
    }
    for line in combined.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("\tpending\t")
            || lower.contains("\tin_progress\t")
            || lower.contains("\tqueued\t")
            || lower.contains("in_progress")
            || lower.contains("pending checks") && !lower.contains("0 pending")
            || lower.starts_with("pending:")
            || lower.contains("queued ")
        {
            return true;
        }
    }
    false
}

fn output_indicates_ci_failing(stdout: &str, stderr: &str) -> bool {
    stdout.contains("Some checks were not successful")
        || stderr.contains("Some checks were not successful")
}

fn is_expected_nomatch(command: &str, stdout: &str, stderr: &str) -> bool {
    if !stderr.trim().is_empty() {
        return false;
    }
    if ["error:", "fatal:", "traceback", "no such file", "fail "]
        .iter()
        .any(|needle| stdout.to_ascii_lowercase().contains(needle))
    {
        return false;
    }
    let last_segment = command
        .rsplit([';', '\n'])
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(command);
    let last_pipe = last_segment
        .rsplit('|')
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(last_segment);
    let first_word = last_pipe
        .split_whitespace()
        .find(|t| !t.contains('=') && !matches!(*t, "cd" | "env" | "command"))
        .map(|t| t.rsplit('/').next().unwrap_or(t))
        .unwrap_or("");
    matches!(
        first_word,
        "grep" | "egrep" | "fgrep" | "rg" | "pgrep" | "pkill" | "diff" | "cmp"
    )
}

fn has_masked_stderr_error(stderr: &str) -> bool {
    const MARKERS: &[&str] = &[
        "no matches found:",
        "Unknown JSON field:",
        "unknown flag",
        "unknown option",
        "unexpected argument",
        "illegal line count",
        "illegal option",
        "command not found",
        "Traceback (most recent call last):",
        "SyntaxError:",
        "AssertionError",
        "ValueError: substring not found",
    ];
    MARKERS.iter().any(|m| stderr.contains(m))
}

fn is_python_inline_edit(command: &str) -> bool {
    command.contains("python")
        && (command.contains("write_text(")
            || command.contains(".replace(")
            || command.contains("def edit(")
            || command.contains("def swap("))
}
