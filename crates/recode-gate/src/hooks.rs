//! Hooks: the person's own programs, run at fixed points in a turn.
//!
//! | Event | When | What a block means |
//! | --- | --- | --- |
//! | `UserPromptSubmit` | A message from the person is about to enter the take | The message is not sent |
//! | `PreToolUse` | A tool call has passed the gate's own checks and the rules | The tool does not run |
//! | `PostToolUse` | A tool has finished | The reason is given to the model; the tool already ran |
//! | `Stop` | The agent is about to end its turn | The agent should carry on, with the reason as its instruction |
//!
//! The protocol is the one other coding agents use, so existing hooks work unchanged:
//!
//! - The hook's `command` is run with `sh -c`. A JSON object describing the event arrives on
//!   standard input.
//! - Exit status `2` blocks. The reason is whatever the hook wrote to standard error.
//! - Exit status `0` with a JSON object on standard output may say `{"decision": "block",
//!   "reason": ".."}` to block, `{"additionalContext": ".."}` to hand text to the model, or (for
//!   `PreToolUse` only) `{"updatedInput": {..}}` to replace the tool's input. All of it is also
//!   read from inside `hookSpecificOutput`, `permissionDecision` and `deny` mean the same as
//!   `decision` and `block`, and one no counts whatever else is said beside it.
//!   `{"continue": false}` blocks too, except at `Stop`, where the agent then ends its turn.
//! - A no is never lost: exit status `0` with more output than is kept
//!   ([`OUTPUT_LIMIT`](crate::runner::OUTPUT_LIMIT)), or with output that begins with `{` and is
//!   not valid JSON, blocks, because what the hook said cannot be known.
//! - Anything else is a warning and never blocks: another exit status, a timeout, a program that
//!   cannot be started or was killed, output that is not a JSON object, a decision that is none.
//!
//! Solo, the second engine, reads answers by the same rules. Both are tested against the cases in
//! `crates/recode-tape/tests/recode-hooks-v1.json`, which also say where the two differ.
//!
//! `matcher` is a regular expression that must match the whole tool name. Absent, empty or `*`
//! means every tool. It is ignored for the two events that have no tool.
//!
//! Limits: hooks run one after another in settings order and each waits for the one before. A
//! hook cannot approve a call the gate wants to ask about; it can only block, add context or
//! change input. Hook reasons and context are clipped to [`TEXT_LIMIT`] characters.

mod answer;

pub use answer::interpret;

use crate::error::{BlockCode, GateError};
use crate::record::{GateRecord, RecordOutcome};
use crate::rules::Caller;
use crate::runner::{Invocation, ProgramRunner, RunRequest};
use answer::clip;
use recode_core::TakeId;
use recode_core::config::Hook;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The most characters kept from a hook's reason or context.
pub const TEXT_LIMIT: usize = 20_000;

/// A point in the turn where hooks run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HookEvent {
    /// A message from the person is about to enter the take.
    UserPromptSubmit,
    /// A tool call is about to run.
    PreToolUse,
    /// A tool has finished.
    PostToolUse,
    /// The agent is about to end its turn.
    Stop,
}

impl HookEvent {
    /// Every event, in the order they happen in a turn.
    pub const ALL: [HookEvent; 4] = [
        HookEvent::UserPromptSubmit,
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::Stop,
    ];

    /// The name used in settings and in the JSON given to hooks.
    pub fn as_str(self) -> &'static str {
        match self {
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::Stop => "Stop",
        }
    }

    /// Parse the name used in settings. Exact spelling only.
    pub fn parse(text: &str) -> Option<HookEvent> {
        HookEvent::ALL
            .into_iter()
            .find(|event| event.as_str() == text)
    }

    /// The tape event name, for example `hook.PreToolUse`.
    pub fn record_name(self) -> String {
        format!("hook.{}", self.as_str())
    }

    fn has_tool(self) -> bool {
        matches!(self, HookEvent::PreToolUse | HookEvent::PostToolUse)
    }
}

/// A hook stopped something.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookBlock {
    /// What the hook said, for the model.
    pub reason: String,
    /// The hook's command line, so the person can tell which hook it was.
    pub command: String,
}

/// What the hooks for one event said, taken together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookOutcome {
    /// The first hook that blocked. Hooks after it did not run.
    pub block: Option<HookBlock>,
    /// Text for the caller to give the model, in hook order.
    pub context: Vec<String>,
    /// For `PreToolUse`: the replacement input, if a hook supplied one.
    pub updated_input: Option<Value>,
    /// The command line of the hook that supplied `updated_input`.
    pub updated_by: Option<String>,
    /// Problems that did not block, in plain words, for the person.
    pub warnings: Vec<String>,
    /// One record per hook that ran.
    pub records: Vec<GateRecord>,
}

/// What one hook's result means.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookReply {
    /// The reason, when the hook blocks.
    pub block: Option<String>,
    /// Text the hook wants the model to see.
    pub context: Option<String>,
    /// A replacement for the tool's input.
    pub updated_input: Option<Value>,
    /// What went wrong, when the hook's result could not be used in full.
    pub warning: Option<String>,
}

/// Who and where, for hooks that are not about a tool call being gated.
#[derive(Clone, Copy, Debug)]
pub struct HookScene<'a> {
    /// The main agent or an overdub.
    pub caller: Caller,
    /// The turn's working directory.
    pub cwd: Option<&'a Path>,
    /// The take the hooks are running for.
    pub take: Option<&'a TakeId>,
}

impl HookScene<'_> {
    /// The main agent, with no working directory or take given.
    pub fn main() -> HookScene<'static> {
        HookScene {
            caller: Caller::Main,
            cwd: None,
            take: None,
        }
    }
}

/// One round of hooks: which event, about which tool, and what the hooks are told.
pub struct HookRun<'a> {
    /// Which hooks to run.
    pub event: HookEvent,
    /// The tool the event is about, for the events that have one.
    pub tool: Option<&'a str>,
    /// The JSON object each hook reads on standard input. `hook_event_name` is added to it.
    pub payload: Map<String, Value>,
    /// Variables added to each hook's environment.
    pub env: &'a [(String, String)],
    /// The directory hooks run in.
    pub cwd: Option<PathBuf>,
    /// Let a `PreToolUse` hook replace the tool input.
    pub accept_updates: bool,
}

struct Compiled {
    index: usize,
    event: HookEvent,
    matcher: Option<Regex>,
    matcher_source: Option<String>,
    command: String,
    timeout: Duration,
}

/// The compiled hook list.
pub struct HookSet {
    hooks: Vec<Compiled>,
}

impl HookSet {
    /// Check and compile every hook. The first one that cannot be used is reported.
    pub fn new(hooks: &[Hook]) -> Result<HookSet, GateError> {
        let mut compiled = Vec::with_capacity(hooks.len());
        for (index, hook) in hooks.iter().enumerate() {
            let bad = |reason: String| GateError::BadHook { index, reason };
            let event = HookEvent::parse(&hook.event).ok_or_else(|| {
                bad(format!(
                    "`event` is `{}`; it must be one of UserPromptSubmit, PreToolUse, PostToolUse, Stop",
                    hook.event
                ))
            })?;
            if hook.command.trim().is_empty() {
                return Err(bad("`command` is empty".to_string()));
            }
            if hook.timeout_ms == 0 {
                return Err(bad(
                    "`timeout_ms` is 0; the hook could never finish".to_string()
                ));
            }
            let source = hook
                .matcher
                .as_deref()
                .map(str::trim)
                .filter(|matcher| !matcher.is_empty() && *matcher != "*");
            let matcher = match source {
                None => None,
                Some(source) => Some(Regex::new(&format!("^(?:{source})$")).map_err(|error| {
                    bad(format!(
                        "`matcher` `{source}` is not a usable regular expression: {error}"
                    ))
                })?),
            };
            compiled.push(Compiled {
                index,
                event,
                matcher,
                matcher_source: source.map(str::to_string),
                command: hook.command.clone(),
                timeout: Duration::from_millis(hook.timeout_ms),
            });
        }
        Ok(HookSet { hooks: compiled })
    }

    /// Whether there are no hooks at all.
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// How many hooks would run for this event and tool.
    pub fn count(&self, event: HookEvent, tool: Option<&str>) -> usize {
        self.matching(event, tool).count()
    }

    fn matching<'a>(
        &'a self,
        event: HookEvent,
        tool: Option<&'a str>,
    ) -> impl Iterator<Item = &'a Compiled> {
        self.hooks.iter().filter(move |hook| {
            hook.event == event
                && (!event.has_tool()
                    || match (&hook.matcher, tool) {
                        (None, _) => true,
                        (Some(matcher), Some(tool)) => matcher.is_match(tool),
                        (Some(_), None) => false,
                    })
        })
    }

    /// One line per hook, for the posture report.
    pub fn describe(&self) -> Vec<String> {
        self.hooks
            .iter()
            .map(|hook| {
                let scope = match (&hook.matcher_source, hook.event.has_tool()) {
                    (Some(matcher), true) => format!(" for tools matching `{matcher}`"),
                    (None, true) => " for every tool".to_string(),
                    (_, false) => String::new(),
                };
                format!(
                    "{}{scope}: `{}` (up to {} ms)",
                    hook.event.as_str(),
                    hook.command,
                    hook.timeout.as_millis()
                )
            })
            .collect()
    }

    /// Run every hook for the round's event, in order, stopping at the first block.
    ///
    /// When a `PreToolUse` hook replaces the input and `accept_updates` is set, later hooks see
    /// the replacement as `tool_input`. Otherwise a replacement is refused with a warning, so no
    /// hook ever judges an input other than the one that will run.
    pub async fn run(&self, runner: &dyn ProgramRunner, round: HookRun<'_>) -> HookOutcome {
        let HookRun {
            event,
            tool,
            mut payload,
            env,
            cwd,
            accept_updates,
        } = round;
        let mut outcome = HookOutcome::default();
        payload.insert(
            "hook_event_name".to_string(),
            Value::String(event.as_str().to_string()),
        );
        let name = event.record_name();

        for hook in self.matching(event, tool) {
            let mut variables = env.to_vec();
            variables.push((
                recode_core::names::env_name("HOOK_EVENT"),
                event.as_str().to_string(),
            ));
            let request = RunRequest {
                invocation: Invocation::Shell {
                    command: hook.command.clone(),
                },
                env: variables,
                stdin: Value::Object(payload.clone()).to_string().into_bytes(),
                cwd: cwd.clone(),
                timeout: hook.timeout,
            };
            let result = runner.run(request).await;
            let exit_code = result.as_ref().ok().and_then(|output| output.exit_code);
            let reply = interpret(event, &result);
            let data = json!({
                "index": hook.index,
                "command": hook.command,
                "matcher": hook.matcher_source,
                "exit_code": exit_code,
            });

            if let Some(warning) = &reply.warning {
                let text = format!("{} hook `{}` {warning}", event.as_str(), hook.command);
                outcome.records.push(GateRecord::new(
                    &name,
                    RecordOutcome::Warn,
                    &text,
                    data.clone(),
                ));
                outcome.warnings.push(text);
            }
            if let Some(reason) = reply.block {
                outcome.records.push(GateRecord::block(
                    &name,
                    BlockCode::HookBlock,
                    format!("hook `{}` blocked: {}", hook.command, clip(&reason, 300)),
                    data,
                ));
                outcome.block = Some(HookBlock {
                    reason,
                    command: hook.command.clone(),
                });
                return outcome;
            }
            if let Some(context) = reply.context {
                outcome.context.push(context);
            }
            let mut changed = false;
            if let Some(input) = reply.updated_input {
                if event == HookEvent::PreToolUse && accept_updates {
                    payload.insert("tool_input".to_string(), input.clone());
                    outcome.updated_input = Some(input);
                    outcome.updated_by = Some(hook.command.clone());
                    changed = true;
                } else {
                    let why = if event == HookEvent::PreToolUse {
                        "but this caller cannot re-check changed input; the change was ignored and the original input stands"
                    } else {
                        "which only a PreToolUse hook may do; it was ignored"
                    };
                    let text = format!(
                        "{} hook `{}` sent `updatedInput`, {why}",
                        event.as_str(),
                        hook.command
                    );
                    outcome.records.push(GateRecord::new(
                        &name,
                        RecordOutcome::Warn,
                        &text,
                        data.clone(),
                    ));
                    outcome.warnings.push(text);
                }
            }
            if reply.warning.is_none() {
                let (kind, message) = if changed {
                    (
                        RecordOutcome::Modify,
                        format!("hook `{}` changed the tool input", hook.command),
                    )
                } else {
                    (
                        RecordOutcome::Allow,
                        format!("hook `{}` had no objection", hook.command),
                    )
                };
                outcome
                    .records
                    .push(GateRecord::new(&name, kind, message, data));
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(event: &str, matcher: Option<&str>) -> Hook {
        Hook {
            event: event.to_string(),
            matcher: matcher.map(str::to_string),
            command: format!("hook-{event}"),
            timeout_ms: 1_000,
        }
    }

    #[test]
    fn matchers_cover_the_whole_tool_name() {
        let set = HookSet::new(&[
            hook("PreToolUse", Some("execute_command")),
            hook("PreToolUse", Some("edit_file|write_file")),
            hook("PreToolUse", Some("mcp__.*")),
            hook("PreToolUse", None),
            hook("PreToolUse", Some("*")),
            hook("PreToolUse", Some("")),
            hook("PostToolUse", Some("write")),
            hook("Stop", Some("ignored-for-stop")),
        ])
        .unwrap();
        let pre = |tool: &str| set.count(HookEvent::PreToolUse, Some(tool));
        assert_eq!(pre("execute_command"), 4);
        assert_eq!(pre("execute_command_status"), 3);
        assert_eq!(pre("write_file"), 4);
        assert_eq!(pre("mcp__github__create_issue"), 4);
        assert_eq!(pre("read_file"), 3);
        // `write` must match the whole name, not part of it.
        assert_eq!(set.count(HookEvent::PostToolUse, Some("write_file")), 0);
        assert_eq!(set.count(HookEvent::PostToolUse, Some("write")), 1);
        // Events without a tool ignore the matcher.
        assert_eq!(set.count(HookEvent::Stop, None), 1);
        assert_eq!(set.count(HookEvent::UserPromptSubmit, None), 0);
        assert!(!set.is_empty());
        assert_eq!(set.describe().len(), 8);
        assert!(set.describe()[0].contains("execute_command"));
    }

    #[test]
    fn hooks_that_cannot_be_used_are_refused() {
        let cases = [
            (hook("pre_tool_use", None), "event"),
            (hook("PreToolUse", Some("(unclosed")), "matcher"),
            (
                Hook {
                    command: "  ".into(),
                    ..hook("Stop", None)
                },
                "command",
            ),
            (
                Hook {
                    timeout_ms: 0,
                    ..hook("Stop", None)
                },
                "timeout_ms",
            ),
        ];
        for (bad, needle) in cases {
            let error = HookSet::new(&[hook("Stop", None), bad.clone()])
                .err()
                .unwrap();
            assert!(
                matches!(&error, GateError::BadHook { index: 1, reason } if reason.contains(needle)),
                "{bad:?}: {error}"
            );
        }
    }

    #[test]
    fn event_names_round_trip() {
        for event in HookEvent::ALL {
            assert_eq!(HookEvent::parse(event.as_str()), Some(event));
        }
        assert_eq!(HookEvent::parse("pretooluse"), None);
        assert_eq!(HookEvent::PreToolUse.record_name(), "hook.PreToolUse");
    }
}
