//! Claude plan (`claude-agent`) provider: run the user's local Claude Code CLI (`claude auth login`)
//! as a sandboxed, isolated model harness over its `--output-format stream-json --input-format stream-json`
//! NDJSON control protocol.
//!
//! Recodeing never reads, copies, stores, or scrapes Claude OAuth tokens or
//! `~/.claude/.credentials.json`, and never falls back silently to `ANTHROPIC_API_KEY`. Claude Code's
//! own built-in tools, settings, memory, hooks, and auto-compaction are disabled; Recodeing's tools
//! are offered through Claude Code's SDK MCP server protocol (`sdkMcpServers` / `mcp_message`).
//!
//! # Limits
//!
//! - Requires a local `claude` binary (`>= 2.1.248`) already signed in via `claude auth login`.
//! - Never works in hosted/remote environments without a local `claude` binary.
//! - Costs use model list prices when the counts are complete. Plan charges are unknown.
//! - `temperature`, `top_p`, `top_k`, and stop sequences are not forwarded.

mod cut;
pub mod probe;
pub mod process;
pub mod protocol;
pub mod provider;
mod refusal;
mod result_error;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

pub use probe::{probe, resolve_executable};
pub use provider::ClaudeAgentProvider;

use crate::offers;
use crate::owner_file;
use crate::plan_list::Refreshed;
use recode_core::paths::Dirs;
use recode_core::{Coded, LlmError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The connection and provider id.
pub const CONNECTION: &str = "claude-agent";
/// The wire family name stored in `Origin::family`.
pub const FAMILY: &str = "claude-agent";
/// Minimum Claude Code version required for isolated verbatim streaming.
pub const MINIMUM_VERSION: &str = "2.1.248";
/// Environment variable that overrides the `claude` binary path.
pub const EXECUTABLE_ENV: &str = "RECODE_CLAUDE_PATH";
/// SDK MCP server name exposed to Claude Code.
pub const MCP_SERVER_NAME: &str = "recode";
/// Tool name prefix Claude Code uses when invoking tools from our SDK MCP server.
pub const TOOL_PREFIX: &str = "mcp__recode__";
/// Format tag written to `claude-agent.json`.
pub const STATE_FORMAT: &str = "recode-claude-agent@v1";

const MAX_STATE_BYTES: u64 = 512 * 1024;
const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Configuration for [`ClaudeAgentProvider`] and [`probe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeAgentConfig {
    /// Explicit path to the `claude` binary; otherwise checks `RECODE_CLAUDE_PATH` and `PATH`.
    pub executable: Option<PathBuf>,
    /// Working directory passed to the spawned `claude` process.
    pub cwd: Option<PathBuf>,
    /// Maximum wait for the zero-token `initialize` probe handshake.
    pub probe_timeout: Duration,
}

impl Default for ClaudeAgentConfig {
    fn default() -> Self {
        Self {
            executable: None,
            cwd: None,
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }
}

/// Non-secret account metadata reported by `claude`'s `initialize` control response.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAccountInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_source: Option<String>,
}

impl ClaudeAccountInfo {
    /// Whether `claude` reported an active login (subscription, OAuth, or key source).
    pub fn is_logged_in(&self) -> bool {
        let non_none = |val: Option<&str>| val.is_some_and(|s| !s.trim().is_empty() && s != "none");
        self.email.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self
                .subscription_type
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || non_none(self.api_key_source.as_deref())
            || non_none(self.token_source.as_deref())
    }

    /// Best human-readable label for display in the dashboard (`email` or `subscription_type`).
    pub fn display_account(&self) -> Option<String> {
        self.email
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.subscription_type
                    .clone()
                    .filter(|s| !s.trim().is_empty())
            })
    }
}

/// One model advertised by `claude`'s `initialize` control response.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeModelInfo {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub supported_effort_levels: Vec<String>,
}

/// Result of a zero-token [`probe`] against the local `claude` binary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeProbeResult {
    pub version: Option<String>,
    pub account: ClaudeAccountInfo,
    pub models: Vec<ClaudeModelInfo>,
}

/// Non-secret connection state persisted to `claude-agent.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeAgentState {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub account: ClaudeAccountInfo,
    #[serde(default)]
    pub models: Vec<ClaudeModelInfo>,
}

/// Atomic reader/writer for `claude-agent.json` (non-secret metadata only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateStore {
    path: PathBuf,
}

impl StateStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load persisted state; returns disabled default when the file does not exist yet.
    pub fn load(&self) -> Result<ClaudeAgentState, ClaudeAgentError> {
        let metadata = match std::fs::metadata(&self.path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ClaudeAgentState::default());
            }
            Err(err) => {
                return Err(ClaudeAgentError::State {
                    message: format!("cannot stat state file: {err}"),
                });
            }
        };
        if metadata.len() > MAX_STATE_BYTES {
            return Err(ClaudeAgentError::State {
                message: "state file is too large".to_string(),
            });
        }
        let text = std::fs::read_to_string(&self.path).map_err(|err| ClaudeAgentError::State {
            message: format!("cannot read state file: {err}"),
        })?;
        let state: ClaudeAgentState =
            serde_json::from_str(&text).map_err(|err| ClaudeAgentError::State {
                message: format!("state file is not valid JSON: {err}"),
            })?;
        if !state.format.is_empty() && state.format != STATE_FORMAT {
            return Err(ClaudeAgentError::State {
                message: format!("unknown state format `{}`", state.format),
            });
        }
        Ok(state)
    }

    /// Atomically write `state` to disk.
    pub fn save(&self, state: &ClaudeAgentState) -> Result<(), ClaudeAgentError> {
        let mut out = state.clone();
        out.format = STATE_FORMAT.to_string();
        let text = serde_json::to_string_pretty(&out).map_err(|err| ClaudeAgentError::State {
            message: format!("cannot serialize state: {err}"),
        })?;
        owner_file::replace(&self.path, text.as_bytes()).map_err(|err| ClaudeAgentError::State {
            message: format!("cannot write state file: {err}"),
        })
    }

    /// Remove the state file if it exists.
    pub fn clear(&self) -> Result<(), ClaudeAgentError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(ClaudeAgentError::State {
                message: format!("cannot remove state file: {err}"),
            }),
        }
    }
}

/// Asks a connected plan's `claude` again who is signed in and which models it has, and saves that
/// when it differs. Nothing is started for a plan that is not connected. When the ask fails, what was
/// saved stays; a program that names no model keeps the models it named before.
pub async fn refresh(
    store: &StateStore,
    config: &ClaudeAgentConfig,
) -> Result<Refreshed, ClaudeAgentError> {
    if !store.load()?.enabled {
        return Ok(Refreshed::NotConnected);
    }
    let said = probe(config).await?;
    probe::validate_probe(&said)?;
    // Read again: the person may have disconnected the plan while the program answered.
    let saved = store.load()?;
    if !saved.enabled {
        return Ok(Refreshed::NotConnected);
    }
    let mut now = saved.clone();
    now.version = said.version.or(now.version);
    now.account = said.account;
    if !said.models.is_empty() {
        now.models = said.models;
    }
    if now == saved {
        return Ok(Refreshed::Unchanged);
    }
    store.save(&now)?;
    Ok(Refreshed::Changed)
}

/// The models `claude` named when it was last asked. None when it never was, or when that cannot be
/// read: the connection works without them.
pub fn saved_models(dirs: Option<&Dirs>) -> Vec<ClaudeModelInfo> {
    let state = dirs.map(|dirs| StateStore::new(dirs.claude_agent_state_file()).load());
    match state {
        Some(Ok(state)) => state.models,
        Some(Err(_)) | None => Vec::new(),
    }
}

/// The model that `name` stands for: what `claude` said (`opus` is `claude-opus-5-6`), or `name` itself
/// when it said nothing about it.
pub fn model_behind<'a>(name: &'a str, said: &'a [ClaudeModelInfo]) -> &'a str {
    said.iter()
        .find(|model| model.value.eq_ignore_ascii_case(name))
        .and_then(|model| model.resolved_model.as_deref())
        .filter(|resolved| !resolved.trim().is_empty())
        .unwrap_or(name)
}

/// `name` without its variant: `opus` for `opus[1m]`.
fn without_variant(name: &str) -> &str {
    name.split('[').next().unwrap_or(name).trim()
}

/// The full name of the model that `model` means to the program: what the program itself said, and
/// only when it said nothing the newest one known here.
pub(crate) fn full_name<'a>(model: &'a str, said: &'a [ClaudeModelInfo]) -> &'a str {
    let base = without_variant(model);
    let told = said
        .iter()
        .find(|entry| without_variant(&entry.value).eq_ignore_ascii_case(base))
        .and_then(|entry| entry.resolved_model.as_deref())
        .map(without_variant)
        .filter(|name| !name.is_empty());
    told.or_else(|| offers::claude_plan_name(base))
        .unwrap_or(base)
}

/// Errors from probing, launching, or communicating with the local `claude` CLI.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ClaudeAgentError {
    #[error(
        "Claude Code CLI (`claude`) was not found on PATH. Install Claude Code and run `claude auth login`, or set {EXECUTABLE_ENV}"
    )]
    MissingExecutable,
    #[error("Claude Code {found} is too old; {minimum} or later is required. Run `claude update`")]
    OutdatedVersion { found: String, minimum: String },
    #[error("Claude Code is not logged in. Run `claude auth login` in a terminal")]
    NotLoggedIn,
    #[error("failed to start Claude Code CLI: {message}")]
    Spawn { message: String },
    #[error("Claude Code CLI protocol error: {message}")]
    Protocol { message: String },
    #[error("Claude Code CLI did not respond within {seconds}s")]
    Timeout { seconds: u64 },
    #[error("Claude plan state error: {message}")]
    State { message: String },
}

impl Coded for ClaudeAgentError {
    fn code(&self) -> &'static str {
        match self {
            Self::MissingExecutable => "claude_missing",
            Self::OutdatedVersion { .. } => "claude_outdated",
            Self::NotLoggedIn => "not_logged_in",
            Self::Spawn { .. } => "claude_spawn_failed",
            Self::Protocol { .. } => "claude_protocol_error",
            Self::Timeout { .. } => "timeout",
            Self::State { .. } => "claude_state_error",
        }
    }
}

impl ClaudeAgentError {
    /// Convert into [`LlmError`] for callers inside `Provider::stream`.
    pub fn into_llm_error(self) -> LlmError {
        match self {
            Self::MissingExecutable | Self::NotLoggedIn | Self::OutdatedVersion { .. } => {
                LlmError::NoCredentials {
                    connection: CONNECTION.to_string(),
                    hint: self.to_string(),
                }
            }
            Self::Timeout { seconds } => LlmError::Timeout {
                connection: CONNECTION.to_string(),
                idle_ms: seconds.saturating_mul(1000),
            },
            Self::Spawn { message } | Self::Protocol { message } | Self::State { message } => {
                LlmError::Stream { message }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn state_store_roundtrip_and_clear() {
        let dir = TempDir::new().unwrap();
        let store = StateStore::new(dir.path().join("claude-agent.json"));
        assert!(!store.load().unwrap().enabled);

        let state = ClaudeAgentState {
            format: String::new(),
            enabled: true,
            version: Some("2.1.333".into()),
            account: ClaudeAccountInfo {
                email: Some("user@example.com".into()),
                subscription_type: Some("Claude Max".into()),
                ..ClaudeAccountInfo::default()
            },
            models: vec![ClaudeModelInfo {
                value: "opus".into(),
                resolved_model: Some("claude-opus-5-5".into()),
                display_name: "Opus 5.5".into(),
                description: None,
                supported_effort_levels: vec!["low".into(), "medium".into(), "high".into()],
            }],
        };
        store.save(&state).unwrap();
        let loaded = store.load().unwrap();
        assert!(loaded.enabled);
        assert_eq!(loaded.format, STATE_FORMAT);
        assert_eq!(
            loaded.account.display_account().as_deref(),
            Some("user@example.com")
        );
        assert_eq!(loaded.models.len(), 1);

        store.clear().unwrap();
        assert!(!store.load().unwrap().enabled);
    }

    #[test]
    fn account_login_detection() {
        let empty = ClaudeAccountInfo::default();
        assert!(!empty.is_logged_in());

        let none_source = ClaudeAccountInfo {
            token_source: Some("none".into()),
            api_key_source: Some("none".into()),
            ..ClaudeAccountInfo::default()
        };
        assert!(!none_source.is_logged_in());

        let sub = ClaudeAccountInfo {
            subscription_type: Some("Claude Max".into()),
            ..ClaudeAccountInfo::default()
        };
        assert!(sub.is_logged_in());
    }
}
