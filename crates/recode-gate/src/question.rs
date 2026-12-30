//! The question the gate puts to the person, and the helpers that keep text the model wrote
//! from passing for the gate's own.
//!
//! Limits: this is text only. Which answers are accepted, and what each one remembers, is
//! decided in [`crate::gate::Gate::resolve`].

use crate::approvals::CommandKey;
use crate::gate::{
    AskReason, OPTION_ALLOW_COMMAND, OPTION_ALLOW_ONCE, OPTION_DENY, option_allow_tool,
};
use crate::outside_sandbox::{OPTION_ALLOW_NETWORK, option_allow_outside_sandbox};
use recode_core::{CallFacts, Question};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Which stage wants the person asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    /// Stage 1: a write outside the project.
    OutsideWorkspace,
    /// Stage 2: a change to a command (skill) of the project, which changes what runs later.
    OwnCommand,
    /// Stage 3: a destructive or outward-facing command.
    Command,
    /// Stage 4: the mode asks about this kind of tool.
    Mode,
    /// Stage 5: a rule says ask.
    Rule,
    /// Stage 5: a delegate program says ask.
    Delegate,
    /// After the stages: the command asks to run outside the sandbox. No mode or rule waives it.
    OutsideSandbox,
}

/// How much of a command the question shows.
const SHOWN_COMMAND_CHARS: usize = 4000;

/// Everything the question is built from.
pub(crate) struct QuestionParts<'a> {
    pub tool: &'a str,
    /// The input that will run: the model's, or a hook's if one changed it.
    pub input: &'a Value,
    pub facts: &'a CallFacts,
    /// The exact command, when the call runs one.
    pub key: Option<&'a CommandKey>,
    pub reasons: &'a [AskReason],
    /// Offer "allow this tool for the rest of the take".
    pub offers_tool: bool,
    /// Offer "allow the network in this folder".
    pub offers_network: bool,
    /// Offer "always allow this program outside the sandbox".
    pub outside_sandbox_program: Option<&'a str>,
    /// The hook that changed the input.
    pub modified_by: Option<&'a str>,
}

pub(crate) fn build_question(parts: &QuestionParts<'_>) -> Question {
    let QuestionParts {
        tool,
        input,
        facts,
        key,
        reasons,
        offers_tool,
        offers_network,
        outside_sandbox_program,
        modified_by,
    } = *parts;
    let leaves_sandbox = reasons
        .iter()
        .any(|reason| reason.kind == AskKind::OutsideSandbox);
    let mut detail = String::new();
    let title = match key {
        Some(key) => {
            let shown = clip(&key.command, SHOWN_COMMAND_CHARS);
            let fence = fence_for(&shown);
            detail.push_str(&format!("{fence}sh\n{shown}\n{fence}\n"));
            let length = key.command.chars().count();
            if length > SHOWN_COMMAND_CHARS {
                detail.push_str(&format!(
                    "The command is {length} characters long. Only the first {SHOWN_COMMAND_CHARS} are shown.\n"
                ));
            }
            if let Some(cwd) = &key.cwd {
                detail.push_str(&format!("in {}\n", code_span(&cwd.display().to_string())));
            }
            if leaves_sandbox {
                "Run this command outside the sandbox?".to_string()
            } else {
                "Run this command?".to_string()
            }
        }
        None => {
            if facts.writes.is_empty() {
                let shown =
                    serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
                let shown = clip(&shown, 1200);
                let fence = fence_for(&shown);
                detail.push_str(&format!("{fence}json\n{shown}\n{fence}\n"));
            } else {
                detail.push_str("It would write:\n");
                for path in facts.writes.iter().take(8) {
                    detail.push_str(&format!("- {}\n", code_span(&path.display().to_string())));
                }
                if facts.writes.len() > 8 {
                    detail.push_str(&format!("- and {} more\n", facts.writes.len() - 8));
                }
            }
            format!("Allow {}?", one_line(tool))
        }
    };
    detail.push_str("\nWhy you are being asked:\n");
    for reason in reasons {
        detail.push_str(&format!("- {}\n", one_line(&reason.text)));
    }
    if let Some(by) = modified_by {
        detail.push_str(&format!(
            "\nYour hook {} changed the input. What is shown here is what will run.\n",
            code_span(by)
        ));
    }
    if offers_network {
        detail.push_str(&format!(
            "\n\"{OPTION_ALLOW_NETWORK}\" runs this command in the sandbox instead, with the network on, and later commands here too, without asking. They still cannot change files elsewhere, but they can send what they read to other computers. `recode access network off` takes it back.\n"
        ));
    }
    if let Some(program) = outside_sandbox_program {
        detail.push_str(&format!(
            "\n\"Always allow\" covers every later {program} command with any arguments, and whatever {program} runs itself, not only this one.\n",
            program = code_span(program)
        ));
    }

    let mut options = vec![OPTION_ALLOW_ONCE.to_string()];
    if offers_network {
        options.push(OPTION_ALLOW_NETWORK.to_string());
    }
    if key.is_some() {
        options.push(OPTION_ALLOW_COMMAND.to_string());
    }
    if offers_tool {
        options.push(option_allow_tool(tool));
    }
    if let Some(program) = outside_sandbox_program {
        options.push(option_allow_outside_sandbox(program));
    }
    options.push(OPTION_DENY.to_string());
    Question {
        kind: recode_core::QuestionKind::Permission,
        title,
        detail: Some(detail),
        options,
        // Anything typed instead of an option is taken as a "no" and passed to the model, so the
        // person can say what they want done differently.
        allow_other: true,
    }
}

/// `text` with every line break and other control character written out (`\n`, `\u{1b}`), so
/// that it stays on one line wherever it is shown.
pub(crate) fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{85}') {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` as one Markdown code span: on one line, inside a run of backticks longer than any
/// run in the text itself, so nothing in it can end the span early.
pub(crate) fn code_span(text: &str) -> String {
    let text = one_line(text);
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let ticks = "`".repeat(longest + 1);
    // A span that starts or ends with a backtick needs a space to keep the two runs apart.
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{ticks}{pad}{text}{pad}{ticks}")
}

/// A Markdown code fence longer than any run of backticks in `text`.
fn fence_for(text: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(longest.max(2) + 1)
}

pub(crate) fn list(items: &[String], max: usize) -> String {
    let mut shown: Vec<String> = items.iter().take(max).map(|item| code_span(item)).collect();
    if items.len() > max {
        shown.push(format!("and {} more", items.len() - max));
    }
    shown.join(", ")
}

pub(crate) fn clip(text: &str, max_chars: usize) -> String {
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

    #[test]
    fn a_command_too_long_to_show_whole_says_so() {
        let command = format!("gh api {}", "x".repeat(5000));
        let key = CommandKey {
            tool: "execute_command".to_string(),
            command: command.clone(),
            cwd: None,
        };
        let question = build_question(&QuestionParts {
            tool: "execute_command",
            input: &serde_json::json!({"command": command}),
            facts: &CallFacts::default(),
            key: Some(&key),
            reasons: &[],
            offers_network: false,
            offers_tool: false,
            outside_sandbox_program: None,
            modified_by: None,
        });

        let detail = question.detail.unwrap_or_default();
        assert!(
            detail.contains("The command is 5007 characters long. Only the first 4000 are shown"),
            "{detail}"
        );
    }

    #[test]
    fn fences_outgrow_the_backticks_inside() {
        assert_eq!(fence_for("ls"), "```");
        assert_eq!(fence_for("echo `date`"), "```");
        assert_eq!(fence_for("cat <<EOF\n```\nEOF"), "````");
        assert_eq!(fence_for("````` five"), "``````");
    }

    #[test]
    fn lists_are_capped() {
        let items: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        assert_eq!(list(&items, 5), "`a`, `b`, `c`");
        assert_eq!(list(&items, 2), "`a`, `b`, and 1 more");
    }
}
