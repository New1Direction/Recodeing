//! Gemini plan (`gemini-agent`) provider: run the user's local Gemini CLI (`gemini`) over its
//! `--output-format stream-json` NDJSON interface with an ephemeral localhost Streamable HTTP
//! MCP bridge.
//!
//! Recodeing never reads, copies, stores, or scrapes Google OAuth tokens or
//! `~/.gemini/oauth_creds.json`, and never falls back silently to `GEMINI_API_KEY` or
//! `GOOGLE_API_KEY`. Gemini CLI's built-in core tools are disabled (`tools.core = []`);
//! Recodeing's tools are offered exclusively over the authenticated localhost MCP server.
//!
//! # Limits
//!
//! - Requires a local `gemini` CLI (`@google/gemini-cli`) signed in with a Google account or
//!   Vertex / Cloud credentials (not API-key-only auth).
//! - Never works in hosted/remote environments without a local `gemini` binary.
//! - Cost is shown as unknown (`None`) because usage is billed under the user's Gemini plan.

pub mod mcp_bridge;
pub mod probe;
pub mod process;
pub mod protocol;
pub mod provider;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

pub use probe::{probe, resolve_executable};
pub use provider::GeminiAgentProvider;

use recode_core::{Coded, LlmError};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The connection and provider id.
pub const CONNECTION: &str = "gemini-agent";
/// The wire family name stored in `Origin::family`.
pub const FAMILY: &str = "gemini-agent";
/// Environment variable that overrides the `gemini` binary path.
pub const EXECUTABLE_ENV: &str = "RECODE_GEMINI_PATH";
/// MCP server name exposed to Gemini CLI.
pub const MCP_SERVER_NAME: &str = "recode";
/// Tool name prefix Gemini CLI uses when invoking tools from our MCP server.
pub const TOOL_PREFIX: &str = "mcp_recode_";
/// Format tag written to `gemini-agent.json`.
pub const STATE_FORMAT: &str = "recode-gemini-agent@v1";

const MAX_STATE_BYTES: u64 = 512 * 1024;
const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Configuration for [`GeminiAgentProvider`] and [`probe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeminiAgentConfig {
    /// Explicit path to the `gemini` binary; otherwise checks `RECODE_GEMINI_PATH` and `PATH`.
    pub executable: Option<PathBuf>,
    /// Working directory passed to the spawned `gemini` process.
    pub cwd: Option<PathBuf>,
    /// Optional `.gemini` config home override (for deterministic tests).
    pub gemini_home: Option<PathBuf>,
    /// Maximum wait for `--version` probe execution.
    pub probe_timeout: Duration,
}

impl Default for GeminiAgentConfig {
    fn default() -> Self {
        Self {
            executable: None,
            cwd: None,
            gemini_home: None,
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }
}

/// Non-secret account metadata read from Gemini CLI's `google_accounts.json` and `settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiAccountInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_type: Option<String>,
}

impl GeminiAccountInfo {
    /// Whether Gemini CLI reports an active non-API-key Google / subscription login.
    pub fn is_logged_in(&self) -> bool {
        let non_empty = |val: Option<&str>| val.is_some_and(|s| !s.trim().is_empty());
        if non_empty(self.email.as_deref()) || non_empty(self.subscription_type.as_deref()) {
            return true;
        }
        matches!(
            self.auth_type
                .as_deref()
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some(
                "oauth-personal"
                    | "login-with-google"
                    | "google_account"
                    | "vertex-ai"
                    | "cloud-shell"
                    | "compute-default-credentials"
            )
        )
    }

    /// Best human-readable label for display in the dashboard (`email`, `subscription_type`, or friendly `auth_type`).
    pub fn display_account(&self) -> Option<String> {
        self.email
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.subscription_type
                    .clone()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                let auth = self.auth_type.as_deref()?.trim().to_ascii_lowercase();
                match auth.as_str() {
                    "oauth-personal" | "login-with-google" | "google_account" => {
                        Some("Google account".to_string())
                    }
                    "vertex-ai" => Some("Vertex AI".to_string()),
                    "cloud-shell" | "compute-default-credentials" => {
                        Some("Google Cloud".to_string())
                    }
                    _ => None,
                }
            })
    }
}

/// One model offered through Gemini CLI (`gemini-agent`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiModelInfo {
    pub value: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Default model list surfaced for a connected Gemini plan (`gemini-agent`).
pub fn default_gemini_plan_models() -> Vec<GeminiModelInfo> {
    vec![
        GeminiModelInfo {
            value: "gemini-4-neon".to_string(),
            display_name: "Gemini 4 Neon".to_string(),
            description: Some("Frontier reasoning via Gemini CLI".to_string()),
        },
        GeminiModelInfo {
            value: "gemini-4-hydrogen".to_string(),
            display_name: "Gemini 4 Hydrogen".to_string(),
            description: Some("Balanced fast Gemini 4".to_string()),
        },
        GeminiModelInfo {
            value: "gemini-2.5-pro".to_string(),
            display_name: "Gemini 2.5 Pro".to_string(),
            description: Some("Gemini 2.5 Pro via Gemini CLI".to_string()),
        },
        GeminiModelInfo {
            value: "gemini-2.5-flash".to_string(),
            display_name: "Gemini 2.5 Flash".to_string(),
            description: Some("Fast everyday Gemini".to_string()),
        },
        GeminiModelInfo {
            value: "auto".to_string(),
            display_name: "Gemini Auto".to_string(),
            description: Some("Automatic Gemini CLI model routing".to_string()),
        },
    ]
}

/// Result of a zero-token [`probe`] against the local `gemini` binary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeminiProbeResult {
    pub version: Option<String>,
    pub account: GeminiAccountInfo,
    pub models: Vec<GeminiModelInfo>,
}

/// Non-secret connection state persisted to `gemini-agent.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeminiAgentState {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub account: GeminiAccountInfo,
    #[serde(default)]
    pub models: Vec<GeminiModelInfo>,
}

/// Atomic reader/writer for `gemini-agent.json` (non-secret metadata only).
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
    pub fn load(&self) -> Result<GeminiAgentState, GeminiAgentError> {
        let metadata = match std::fs::metadata(&self.path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(GeminiAgentState::default());
            }
            Err(err) => {
                return Err(GeminiAgentError::State {
                    message: format!("cannot stat state file: {err}"),
                });
            }
        };
        if metadata.len() > MAX_STATE_BYTES {
            return Err(GeminiAgentError::State {
                message: "state file is too large".to_string(),
            });
        }
        let text = std::fs::read_to_string(&self.path).map_err(|err| GeminiAgentError::State {
            message: format!("cannot read state file: {err}"),
        })?;
        let state: GeminiAgentState =
            serde_json::from_str(&text).map_err(|err| GeminiAgentError::State {
                message: format!("state file is not valid JSON: {err}"),
            })?;
        if !state.format.is_empty() && state.format != STATE_FORMAT {
            return Err(GeminiAgentError::State {
                message: format!("unknown state format `{}`", state.format),
            });
        }
        Ok(state)
    }

    /// Atomically write `state` to disk with `0600` permissions.
    pub fn save(&self, state: &GeminiAgentState) -> Result<(), GeminiAgentError> {
        let parent = self.path.parent().ok_or_else(|| GeminiAgentError::State {
            message: "state path has no parent directory".to_string(),
        })?;
        if !parent.is_dir() {
            std::fs::create_dir_all(parent).map_err(|err| GeminiAgentError::State {
                message: format!("cannot create state directory: {err}"),
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut out = state.clone();
        out.format = STATE_FORMAT.to_string();
        let text = serde_json::to_string_pretty(&out).map_err(|err| GeminiAgentError::State {
            message: format!("cannot serialize state: {err}"),
        })?;
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("gemini-agent.json");
        let tmp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
        let write_res = write_owner_only(&tmp, text.as_bytes())
            .and_then(|()| std::fs::rename(&tmp, &self.path));
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(GeminiAgentError::State {
                message: format!("cannot write state file: {err}"),
            });
        }
        Ok(())
    }

    /// Remove the state file if it exists.
    pub fn clear(&self) -> Result<(), GeminiAgentError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(GeminiAgentError::State {
                message: format!("cannot remove state file: {err}"),
            }),
        }
    }
}

fn write_owner_only(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file: File = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Errors from probing, launching, or communicating with the local `gemini` CLI.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GeminiAgentError {
    #[error(
        "Gemini CLI (`gemini`) was not found on PATH. Install with `npm install -g @google/gemini-cli` and run `gemini` to sign in with Google, or set {EXECUTABLE_ENV}"
    )]
    MissingExecutable,
    #[error(
        "Gemini CLI is not signed in with a Google account. Run `gemini` in a terminal and choose \"Login with Google\""
    )]
    NotLoggedIn,
    #[error(
        "Gemini CLI is configured for API-key auth only (`gemini-api-key`). Run `gemini` and run `/auth` to sign in with your Google account, or connect an API key under Gemini instead"
    )]
    ApiKeyAuthOnly,
    #[error("failed to start Gemini CLI: {message}")]
    Spawn { message: String },
    #[error("Gemini CLI protocol error: {message}")]
    Protocol { message: String },
    #[error("Gemini CLI did not respond within {seconds}s")]
    Timeout { seconds: u64 },
    #[error("Gemini plan state error: {message}")]
    State { message: String },
}

impl Coded for GeminiAgentError {
    fn code(&self) -> &'static str {
        match self {
            Self::MissingExecutable => "gemini_missing",
            Self::NotLoggedIn => "not_logged_in",
            Self::ApiKeyAuthOnly => "api_key_auth_only",
            Self::Spawn { .. } => "gemini_spawn_failed",
            Self::Protocol { .. } => "gemini_protocol_error",
            Self::Timeout { .. } => "timeout",
            Self::State { .. } => "gemini_state_error",
        }
    }
}

impl GeminiAgentError {
    /// Convert into [`LlmError`] for callers inside `Provider::stream`.
    pub fn into_llm_error(self) -> LlmError {
        match self {
            Self::MissingExecutable | Self::NotLoggedIn | Self::ApiKeyAuthOnly => {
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
        let store = StateStore::new(dir.path().join("gemini-agent.json"));
        assert!(!store.load().unwrap().enabled);

        let state = GeminiAgentState {
            format: String::new(),
            enabled: true,
            version: Some("0.22.0".into()),
            account: GeminiAccountInfo {
                email: Some("person@gmail.com".into()),
                auth_type: Some("oauth-personal".into()),
                subscription_type: Some("Google account".into()),
            },
            models: default_gemini_plan_models(),
        };
        store.save(&state).unwrap();
        let loaded = store.load().unwrap();
        assert!(loaded.enabled);
        assert_eq!(loaded.format, STATE_FORMAT);
        assert_eq!(
            loaded.account.display_account().as_deref(),
            Some("person@gmail.com")
        );
        assert!(loaded.models.iter().any(|m| m.value == "gemini-4-neon"));

        store.clear().unwrap();
        assert!(!store.load().unwrap().enabled);
    }

    #[test]
    fn account_login_detection_rejects_empty_and_api_key_only() {
        assert!(!GeminiAccountInfo::default().is_logged_in());

        let api_key_only = GeminiAccountInfo {
            auth_type: Some("gemini-api-key".into()),
            ..GeminiAccountInfo::default()
        };
        assert!(!api_key_only.is_logged_in());

        let oauth = GeminiAccountInfo {
            auth_type: Some("oauth-personal".into()),
            ..GeminiAccountInfo::default()
        };
        assert!(oauth.is_logged_in());
        assert_eq!(oauth.display_account().as_deref(), Some("Google account"));

        let email_only = GeminiAccountInfo {
            email: Some("dev@example.com".into()),
            ..GeminiAccountInfo::default()
        };
        assert!(email_only.is_logged_in());
        assert_eq!(
            email_only.display_account().as_deref(),
            Some("dev@example.com")
        );
    }
}
