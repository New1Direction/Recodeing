//! Tools: what the model can call, and what comes back.

use crate::content::Part;
use crate::host::Host;
use crate::ids::{RunId, TakeId};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// What running a tool can change. Decides what happens when a call is interrupted: read-only
/// calls are simply run again; an effect whose outcome is unknown is never repeated on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Changes nothing outside the conversation.
    ReadOnly,
    /// Changes something, and doing it twice leaves the same state as doing it once.
    IdempotentEffect,
    /// Changes something, and doing it twice is different from doing it once.
    NonIdempotentEffect,
}

/// Where a tool comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolSource {
    Builtin,
    /// An MCP server. The tool's name is `mcp__<server>__<tool>`.
    Mcp {
        server: String,
    },
    /// An executable in a rack directory. The tool's name is `rack__<name>`.
    Rack {
        path: String,
    },
    /// Registered by a pedal. The tool's name is `pedal__<pedal>__<tool>`.
    Pedal {
        pedal: String,
    },
}

/// A tool as the model sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// `^[a-zA-Z0-9_-]{1,64}$`.
    pub name: String,
    /// Shown to the model. Says what the tool does, when to use it, and what comes back.
    pub description: String,
    /// JSON Schema for the input object. `type` is `object`.
    pub input_schema: Value,
    pub effect: Effect,
    pub source: ToolSource,
    /// Deferred tools are not sent to the model up front; it finds them with `find_tools`.
    #[serde(default)]
    pub deferred: bool,
}

impl ToolSpec {
    pub fn builtin(name: &str, description: &str, input_schema: Value, effect: Effect) -> Self {
        Self {
            name: name.to_string(),
            description: description.to_string(),
            input_schema,
            effect,
            source: ToolSource::Builtin,
            deferred: false,
        }
    }
}

/// Whether `name` is usable as a tool name on every provider.
pub fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A request from the model to run a tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// A richer view of a result for front ends. The model never sees this.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Display {
    /// A file changed.
    Diff {
        path: String,
        unified: String,
        added: u32,
        removed: u32,
    },
    /// A command ran.
    Command {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// Still running in the background under this pid.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background_pid: Option<i64>,
        #[serde(default)]
        timed_out: bool,
    },
    /// Search results: `path:line` locations.
    Matches {
        count: u32,
        files: u32,
        truncated: bool,
    },
    /// An overdub's report.
    Overdub { description: String, ok: bool },
    /// Text that should be rendered as Markdown.
    Markdown { text: String },
}

/// What a tool returns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// What the model reads.
    pub parts: Vec<Part>,
    /// The tool failed. The model is told so and can try something else.
    #[serde(default)]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Display>,
    /// Small machine-readable facts for the tape and for line out (exit code, bytes written, file
    /// hashes). Never secrets, never large payloads.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            parts: vec![Part::text(text)],
            is_error: false,
            display: None,
            data: Value::Null,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            parts: vec![Part::text(text)],
            is_error: true,
            display: None,
            data: Value::Null,
        }
    }

    pub fn with_display(mut self, display: Display) -> Self {
        self.display = Some(display);
        self
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = data;
        self
    }

    /// The text parts joined with newlines.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for part in &self.parts {
            if let Part::Text { text } = part {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }
}

/// Live output from a running tool, for front ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolProgress {
    Stdout {
        chunk: String,
    },
    Stderr {
        chunk: String,
    },
    /// A short status line, for example `searched 1,204 files`.
    Status {
        text: String,
    },
}

/// Everything a tool is given when it runs.
#[derive(Clone)]
pub struct ToolCx {
    pub take: TakeId,
    pub run: RunId,
    /// The id of this call, as the model issued it.
    pub call_id: String,
    /// The working directory for this turn. Absolute.
    pub cwd: PathBuf,
    /// Directories the agent may work in. The first is the project root. Absolute and canonical.
    pub roots: Vec<PathBuf>,
    /// Cancelled when the user cuts the turn. Tools must stop promptly and return.
    pub cancel: CancellationToken,
    /// The agent running this tool.
    pub host: Arc<dyn Host>,
    /// How many overdubs deep this call is. `0` is the main agent.
    pub depth: u8,
}

impl ToolCx {
    /// Send live output to whoever is watching.
    pub fn progress(&self, update: ToolProgress) {
        self.host.progress(&self.call_id, update);
    }
}

/// What a call will touch, as far as the tool can tell from its input before running. The gate
/// rules on these facts, so a tool that writes files or runs commands must report them honestly.
/// Tools from outside (MCP, rack, pedals) report nothing, and the gate treats them as unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallFacts {
    /// Files or directories the call will read. Absolute.
    #[serde(default)]
    pub reads: Vec<PathBuf>,
    /// Files the call will create, change or delete. Absolute.
    #[serde(default)]
    pub writes: Vec<PathBuf>,
    /// A shell command the call will run, exactly as it will be passed to the shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The directory that command will run in. Absolute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_cwd: Option<PathBuf>,
    /// URLs the call will fetch.
    #[serde(default)]
    pub urls: Vec<String>,
    /// The call asks to run its command outside the sandbox. The caller sets it only when the
    /// command would otherwise run confined; the gate then puts the question to the person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside_sandbox: bool,
}

/// Something the model can call.
#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;

    /// What this call will touch. `cwd` is the turn's working directory, for resolving relative
    /// paths. Must be cheap and must not have effects. The default reports nothing.
    fn facts(&self, _input: &Value, _cwd: &Path) -> CallFacts {
        CallFacts::default()
    }

    /// Run the tool. Never panics and never returns a Rust error: every failure becomes a
    /// [`ToolOutput`] with `is_error` set and a message the model can act on. The input has
    /// already passed the gate; the tool still validates it against its own schema.
    async fn call(&self, input: Value, cx: &ToolCx) -> ToolOutput;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_names_are_checked() {
        assert!(valid_tool_name("execute_command"));
        assert!(valid_tool_name("mcp__github__issue-read"));
        assert!(!valid_tool_name(""));
        assert!(!valid_tool_name("has space"));
        assert!(!valid_tool_name("dots.are.out"));
        assert!(!valid_tool_name(&"x".repeat(65)));
    }

    #[test]
    fn effect_uses_the_long_names_on_the_wire() {
        assert_eq!(
            serde_json::to_string(&Effect::NonIdempotentEffect).unwrap(),
            "\"non_idempotent_effect\""
        );
        assert_eq!(
            serde_json::to_string(&Effect::ReadOnly).unwrap(),
            "\"read_only\""
        );
    }

    #[test]
    fn output_helpers() {
        let output = ToolOutput::ok("done").with_data(json!({"exit_code": 0}));
        assert!(!output.is_error);
        assert_eq!(output.text(), "done");
        let value = serde_json::to_value(&output).unwrap();
        assert_eq!(value["data"]["exit_code"], 0);
        assert!(value.get("display").is_none());
        assert!(ToolOutput::error("no").is_error);
    }
}
