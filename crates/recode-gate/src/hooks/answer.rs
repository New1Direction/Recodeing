//! What a hook's answer means, by the protocol in the documentation of [`hooks`](super).

use super::{HookEvent, HookReply, TEXT_LIMIT};
use crate::error::RunError;
use crate::runner::{OUTPUT_LIMIT, RunOutput};
use serde_json::{Map, Value};

/// Read one hook's result according to the protocol in the module docs.
pub fn interpret(event: HookEvent, result: &Result<RunOutput, RunError>) -> HookReply {
    let output = match result {
        Ok(output) => output,
        Err(RunError::Timeout { timeout_ms, .. }) => {
            return warn(format!(
                "did not finish within {timeout_ms} ms and was stopped; it did not block"
            ));
        }
        Err(RunError::Spawn { reason, .. }) => {
            return warn(format!("could not be started ({reason}); it did not block"));
        }
        Err(RunError::Io { reason, .. }) => {
            return warn(format!("could not be read ({reason}); it did not block"));
        }
    };
    match output.exit_code {
        Some(2) => {
            let reason = output.stderr.trim();
            block(if reason.is_empty() {
                "the hook exited with status 2 and gave no reason"
            } else {
                reason
            })
        }
        Some(0) if output.stdout_cut => block(&format!(
            "the hook printed more than the {OUTPUT_LIMIT} bytes that are kept, so its answer cannot be read"
        )),
        Some(0) => read_stdout(event, &output.stdout),
        Some(code) => {
            let detail = first_line(&output.stderr);
            let detail = if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            };
            warn(format!(
                "exited with status {code}{detail}; only status 2 blocks, so it did not block"
            ))
        }
        None => warn("was ended by a signal; it did not block".to_string()),
    }
}

fn warn(text: String) -> HookReply {
    HookReply {
        warning: Some(text),
        ..HookReply::default()
    }
}

fn block(reason: &str) -> HookReply {
    HookReply {
        block: Some(clip(reason, TEXT_LIMIT)),
        ..HookReply::default()
    }
}

/// What one of the two places for a decision says.
#[derive(Default)]
struct Voice {
    blocks: bool,
    allows: bool,
    /// A word that is no decision here.
    other: Option<String>,
    reason: Option<String>,
}

impl Voice {
    fn of(map: &Map<String, Value>) -> Voice {
        let text = |name: &str| map.get(name).and_then(Value::as_str);
        let mut voice = Voice::default();
        for word in ["decision", "permissionDecision"]
            .into_iter()
            .filter_map(text)
        {
            match word.trim().to_ascii_lowercase().as_str() {
                "" => {}
                "block" | "deny" => voice.blocks = true,
                "allow" | "approve" => voice.allows = true,
                other => voice.other = Some(clip(other, 100)),
            }
        }
        voice.reason = text("reason")
            .or_else(|| text("permissionDecisionReason"))
            .map(|reason| reason.trim().to_string())
            .filter(|reason| !reason.is_empty());
        voice
    }

    fn decides(&self) -> bool {
        self.blocks || self.allows || self.other.is_some()
    }
}

fn read_stdout(event: HookEvent, stdout: &str) -> HookReply {
    let text = stdout.trim();
    if text.is_empty() {
        return HookReply::default();
    }
    let map = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => map,
        Err(_) if text.starts_with('{') => {
            return block(
                "the hook's answer begins like JSON and is not valid JSON, so it cannot be read",
            );
        }
        _ => {
            return warn(
                "printed output that is not a JSON object; the output was ignored and it did not block"
                    .to_string(),
            );
        }
    };
    let specific = map.get("hookSpecificOutput").and_then(Value::as_object);
    let field = |name: &str| {
        map.get(name)
            .or_else(|| specific.and_then(|inner| inner.get(name)))
    };

    let goes_on = map.get("continue") != Some(&Value::Bool(false));
    if !goes_on && event == HookEvent::Stop {
        return HookReply::default(); // the agent was about to stop, and is to
    }
    // Both places count, and one no is enough. A reason belongs to the decision beside it.
    let voices = [Voice::of(&map), specific.map(Voice::of).unwrap_or_default()];
    if !goes_on || voices.iter().any(|voice| voice.blocks) {
        let reason = voices
            .iter()
            .filter(|voice| voice.blocks)
            .chain(voices.iter().filter(|voice| !voice.decides()))
            .find_map(|voice| voice.reason.as_deref())
            .or_else(|| map.get("stopReason").and_then(Value::as_str))
            .map(str::trim)
            .filter(|reason| !reason.is_empty());
        return block(reason.unwrap_or("the hook blocked and gave no reason"));
    }

    let mut reply = HookReply::default();
    let mut problems: Vec<String> = Vec::new();
    if let Some(word) = voices.iter().find_map(|voice| voice.other.as_deref()) {
        problems.push(format!(
            "answered `{word}`, which is no decision here; it did not block"
        ));
    }
    match field("additionalContext") {
        None | Some(Value::Null) => {}
        Some(Value::String(context)) => {
            if !context.trim().is_empty() {
                if context.chars().count() > TEXT_LIMIT {
                    problems.push("sent more context than fits; it was cut short".to_string());
                }
                reply.context = Some(clip(context, TEXT_LIMIT));
            }
        }
        Some(_) => problems
            .push("sent `additionalContext` that is not a string; it was ignored".to_string()),
    }
    match field("updatedInput") {
        None | Some(Value::Null) => {}
        Some(input @ Value::Object(_)) => reply.updated_input = Some(input.clone()),
        Some(_) => {
            problems.push("sent `updatedInput` that is not an object; it was ignored".to_string())
        }
    }
    if !problems.is_empty() {
        reply.warning = Some(problems.join("; "));
    }
    reply
}

fn first_line(text: &str) -> String {
    clip(text.trim().lines().next().unwrap_or("").trim(), 300)
}

pub(super) fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn output(code: Option<i32>, stdout: &str, stderr: &str) -> Result<RunOutput, RunError> {
        Ok(RunOutput::new(code, stdout, stderr))
    }

    fn interpret(result: &Result<RunOutput, RunError>) -> HookReply {
        super::interpret(HookEvent::PreToolUse, result)
    }

    #[test]
    fn exit_two_blocks_with_stderr_as_the_reason() {
        let reply = interpret(&output(Some(2), "ignored", "  no force pushes here\n"));
        assert_eq!(reply.block.as_deref(), Some("no force pushes here"));
        assert!(reply.warning.is_none());
        let reply = interpret(&output(Some(2), "", ""));
        assert!(reply.block.unwrap().contains("gave no reason"));
        // Exit status wins over whatever was printed.
        let reply = interpret(&output(Some(2), r#"{"additionalContext":"x"}"#, "stop"));
        assert_eq!(reply.block.as_deref(), Some("stop"));
        assert!(reply.context.is_none());
    }

    #[test]
    fn a_block_decision_on_stdout_blocks() {
        let reply = interpret(&output(
            Some(0),
            r#"{"decision":"block","reason":"tests must pass first"}"#,
            "",
        ));
        assert_eq!(reply.block.as_deref(), Some("tests must pass first"));
        let reply = interpret(&output(Some(0), r#"  {"decision":"BLOCK"}  "#, ""));
        assert!(reply.block.unwrap().contains("gave no reason"));
        // The nested form other agents use.
        let reply = interpret(&output(
            Some(0),
            r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"nope"}}"#,
            "",
        ));
        assert_eq!(reply.block.as_deref(), Some("nope"));
        // Any other decision is not a block.
        let reply = interpret(&output(Some(0), r#"{"decision":"approve"}"#, ""));
        assert_eq!(reply, HookReply::default());
    }

    #[test]
    fn context_and_updated_input_are_returned() {
        let reply = interpret(&output(
            Some(0),
            r#"{"additionalContext":"the build is red","updatedInput":{"command":"ls -la"}}"#,
            "",
        ));
        assert_eq!(reply.context.as_deref(), Some("the build is red"));
        assert_eq!(reply.updated_input, Some(json!({"command": "ls -la"})));
        assert!(reply.block.is_none() && reply.warning.is_none());

        let reply = interpret(&output(
            Some(0),
            r#"{"hookSpecificOutput":{"additionalContext":"nested","updatedInput":{"a":1}}}"#,
            "",
        ));
        assert_eq!(reply.context.as_deref(), Some("nested"));
        assert_eq!(reply.updated_input, Some(json!({"a": 1})));
    }

    #[test]
    fn silence_is_a_pass() {
        assert_eq!(interpret(&output(Some(0), "", "")), HookReply::default());
        assert_eq!(
            interpret(&output(Some(0), " \n ", "noise on stderr")),
            HookReply::default()
        );
        assert_eq!(interpret(&output(Some(0), "{}", "")), HookReply::default());
        assert_eq!(
            interpret(&output(Some(0), r#"{"additionalContext":"  "}"#, "")),
            HookReply::default()
        );
    }

    #[test]
    fn every_other_failure_is_a_warning_and_never_a_block() {
        let cases: Vec<(Result<RunOutput, RunError>, &str)> = vec![
            (output(Some(1), "", "oops\nmore"), "status 1: oops"),
            (output(Some(3), "", ""), "status 3"),
            (output(Some(127), "", "sh: nope: not found"), "status 127"),
            (output(None, "", ""), "signal"),
            (output(Some(0), "checked 14 files", ""), "not a JSON object"),
            (output(Some(0), "[1,2]", ""), "not a JSON object"),
            (output(Some(0), "\"block\"", ""), "not a JSON object"),
            (
                output(Some(0), r#"{"additionalContext":5}"#, ""),
                "not a string",
            ),
            (
                output(Some(0), r#"{"updatedInput":"ls"}"#, ""),
                "not an object",
            ),
            (
                Err(RunError::Timeout {
                    program: "h".into(),
                    timeout_ms: 30_000,
                }),
                "30000 ms",
            ),
            (
                Err(RunError::Spawn {
                    program: "h".into(),
                    reason: "No such file".into(),
                }),
                "could not be started",
            ),
            (
                Err(RunError::Io {
                    program: "h".into(),
                    reason: "broken pipe".into(),
                }),
                "could not be read",
            ),
        ];
        for (result, needle) in cases {
            let reply = interpret(&result);
            assert!(reply.block.is_none(), "{result:?}");
            let warning = reply.warning.unwrap_or_default();
            assert!(warning.contains(needle), "{result:?}: {warning}");
        }
        // A failed hook that also printed a block decision still does not block.
        let reply = interpret(&output(Some(1), r#"{"decision":"block"}"#, ""));
        assert!(reply.block.is_none());
    }

    #[test]
    fn long_text_is_clipped() {
        let long = "x".repeat(TEXT_LIMIT + 50);
        let reply = interpret(&output(Some(2), "", &long));
        assert_eq!(reply.block.unwrap().chars().count(), TEXT_LIMIT + 1);
        let body = json!({"additionalContext": long}).to_string();
        let reply = interpret(&output(Some(0), &body, ""));
        assert_eq!(reply.context.unwrap().chars().count(), TEXT_LIMIT + 1);
        assert!(reply.warning.unwrap().contains("cut short"));
    }
}
