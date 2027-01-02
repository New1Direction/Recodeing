//! Pure command-classification and recovery-hint helpers for `LoopBreaker`.
//!
//! # Limits
//! - Command stems and CI targets are parsed syntactically without a full POSIX shell parser.
//! - Custom shell wrappers or aliases around `gh` or `git push` are not recognized.

use recode_core::ToolCall;

/// Tools whose successful execution changes files on disk and therefore invalidates prior
/// zero-mutation command-failure streaks.
pub(super) fn is_mutating_tool(name: &str) -> bool {
    matches!(name, "patch" | "write_file" | "delete_file" | "move_file")
}

/// Whether `command` runs a `git push` (which supersedes prior pending CI checks).
pub(super) fn is_git_push(command: &str) -> bool {
    let tokens: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&'))
        .filter(|t| !t.is_empty())
        .collect();
    for pair in tokens.windows(2) {
        let base = pair[0].rsplit('/').next().unwrap_or(pair[0]);
        if base == "git" && pair[1] == "push" {
            return true;
        }
    }
    false
}

/// Extract a normalized `(ci_target, is_watch)` pair directly from an `execute_command` call so
/// `check_blocked` can allow `--watch` while blocking redundant manual polls before spawning.
pub(super) fn extract_ci_call(call: &ToolCall) -> Option<(String, bool)> {
    if call.name != "execute_command" {
        return None;
    }
    let cmd = call.input.get("command").and_then(|v| v.as_str())?;
    let tokens: Vec<&str> = cmd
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
            if sub2 == "view" && !cmd.contains("statusCheckRollup") {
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

/// Extract a compact executable + subcommand stem (e.g. `gh run list`, `blood test`, `cargo test`)
/// from a shell command, ignoring leading `cd`, `export`, env assignments, and `bash -c` wrappers.
pub(super) fn command_stem(cmd: &str) -> String {
    let mut best = String::new();
    for segment in cmd.split([';', '\n']).flat_map(|s| s.split("&&")) {
        let trimmed = segment.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut toks = trimmed.split_whitespace().peekable();
        while let Some(&t) = toks.peek() {
            if is_env_assignment(t) || matches!(t, "env" | "command" | "nohup" | "time") {
                toks.next();
            } else {
                break;
            }
        }
        let Some(first) = toks.next() else {
            continue;
        };
        let bin = first.rsplit('/').next().unwrap_or(first);
        if matches!(
            bin,
            "cd" | "export" | "unset" | "set" | "mkdir" | "rm" | "sleep"
        ) {
            continue;
        }
        if matches!(bin, "bash" | "sh" | "zsh") {
            let mut stem = bin.to_owned();
            if let Some(next) = toks.find(|t| !t.starts_with('-')) {
                stem.push(' ');
                stem.push_str(next.trim_matches(['\'', '"']));
            }
            best = stem;
            break;
        }
        let mut parts = vec![bin];
        for tok in toks.take(2) {
            if tok.starts_with('-') || tok.contains('/') || tok.contains('=') || tok.len() > 24 {
                break;
            }
            let clean = tok.trim_matches(['\'', '"']);
            if !clean.is_empty()
                && clean
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                parts.push(clean);
            } else {
                break;
            }
        }
        best = parts.join(" ");
        break;
    }
    if best.is_empty() {
        best = cmd.trim().to_owned();
    }
    let end = best.floor_char_boundary(48);
    best[..end].to_owned()
}

/// Produce a concrete, error-class-specific recovery suggestion grounded in verified trace
/// recovery transitions (inspecting `--help`, checking `PATH`, using `find_files`, or switching to
/// `patch`).
pub(super) fn recovery_hint_for_command(
    stem: &str,
    output_text: &str,
    exit_semantics: Option<&str>,
) -> String {
    let lower = output_text.to_ascii_lowercase();
    if exit_semantics == Some("sigpipe_aborted") {
        return format!(
            "`{stem}` exited 141 (SIGPIPE under `pipefail` + `| head`); drop `pipefail` around `| head` or bound output directly instead of retrying."
        );
    }
    if lower.contains("unknown json field")
        || lower.contains("unknown flag")
        || lower.contains("unknown option")
        || lower.contains("unexpected argument")
        || lower.contains("unrecognized option")
        || lower.contains("illegal option")
        || lower.contains("illegal line count")
    {
        return format!(
            "`{stem}` failed on CLI flags/fields; run `{stem} --help` to inspect supported options before retrying."
        );
    }
    if lower.contains("command not found") {
        return format!(
            "`{stem}` was not found in PATH; check `command -v` or pass the explicit binary PATH before retrying."
        );
    }
    if lower.contains("no such file or directory") || lower.contains("io error for operation") {
        return format!(
            "`{stem}` hit a missing path; use `find_files` or `list_files` to verify the exact path before retrying."
        );
    }
    if lower.contains("assertionerror") || lower.contains("substring not found") {
        return format!(
            "`{stem}` failed to match text inline; use `patch` instead (it supports indentation tolerance and returns the current region text)."
        );
    }
    format!(
        "`{stem}` failed repeatedly with the same error and no intervening file changes; inspect state or change approach before retrying."
    )
}

fn is_env_assignment(tok: &str) -> bool {
    tok.split_once('=').is_some_and(|(k, _)| {
        let mut b = k.bytes();
        b.next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
    })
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
