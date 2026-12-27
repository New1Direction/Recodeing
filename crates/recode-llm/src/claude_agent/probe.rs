//! Zero-token startup probe against the local `claude` CLI.

use super::protocol::{
    SystemPromptMode, apply_isolation_env, build_initialize_request, build_spawn_args,
    version_at_least,
};
use super::{
    ClaudeAccountInfo, ClaudeAgentConfig, ClaudeAgentError, ClaudeModelInfo, ClaudeProbeResult,
    EXECUTABLE_ENV, MINIMUM_VERSION,
};
use recode_gate::programs::Program;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

/// Resolve the `claude` binary path from `override_path`, `RECODE_CLAUDE_PATH`, or `PATH`.
///
/// If an explicit override or `RECODE_CLAUDE_PATH` is given and does not exist, this returns
/// [`ClaudeAgentError::MissingExecutable`] rather than falling back to `PATH`.
pub fn resolve_executable(override_path: Option<&Path>) -> Result<PathBuf, ClaudeAgentError> {
    if let Some(path) = override_path {
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(ClaudeAgentError::MissingExecutable)
        };
    }
    if let Ok(env_val) = std::env::var(EXECUTABLE_ENV) {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            return if path.is_file() {
                Ok(path)
            } else {
                Err(ClaudeAgentError::MissingExecutable)
            };
        }
    }
    if let Ok(found) = which::which("claude") {
        return Ok(found);
    }
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home_dir = PathBuf::from(home);
        candidates.push(home_dir.join(".local/bin/claude"));
        candidates.push(home_dir.join(".claude/local/claude"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/claude"));
    candidates.push(PathBuf::from("/usr/local/bin/claude"));
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or(ClaudeAgentError::MissingExecutable)
}

/// Parse the `response` object inside `claude`'s `initialize` `control_response`.
pub(crate) fn parse_initialize_response(
    resp: &Value,
) -> Result<ClaudeProbeResult, ClaudeAgentError> {
    let subtype = resp
        .get("response")
        .and_then(|r| r.get("subtype"))
        .and_then(Value::as_str);
    if subtype == Some("error") {
        let msg = resp
            .get("response")
            .and_then(|r| r.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("Claude Code initialization failed");
        return Err(ClaudeAgentError::Protocol {
            message: msg.to_string(),
        });
    }
    let payload = resp
        .get("response")
        .and_then(|r| r.get("response"))
        .ok_or_else(|| ClaudeAgentError::Protocol {
            message: "initialize control_response missing response payload".to_string(),
        })?;

    let version = payload
        .get("claude_code_version")
        .and_then(Value::as_str)
        .map(str::to_string);

    let account = payload
        .get("account")
        .cloned()
        .map(serde_json::from_value::<ClaudeAccountInfo>)
        .transpose()
        .map_err(|err| ClaudeAgentError::Protocol {
            message: format!("invalid account payload in initialize response: {err}"),
        })?
        .unwrap_or_default();

    let models = payload
        .get("models")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<ClaudeModelInfo>(item.clone()).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(ClaudeProbeResult {
        version,
        account,
        models,
    })
}

/// Check that the probed version meets [`MINIMUM_VERSION`] and that the account is signed in.
pub fn validate_probe(result: &ClaudeProbeResult) -> Result<(), ClaudeAgentError> {
    match result.version.as_deref() {
        Some(ver) if version_at_least(ver, MINIMUM_VERSION) => {}
        Some(ver) => {
            return Err(ClaudeAgentError::OutdatedVersion {
                found: ver.to_string(),
                minimum: MINIMUM_VERSION.to_string(),
            });
        }
        None => {
            return Err(ClaudeAgentError::OutdatedVersion {
                found: "unknown".to_string(),
                minimum: MINIMUM_VERSION.to_string(),
            });
        }
    }
    if !result.account.is_logged_in() {
        return Err(ClaudeAgentError::NotLoggedIn);
    }
    Ok(())
}

/// Spawn `claude`, send only the `initialize` control request (0 model tokens), read version,
/// account status, and model list, then terminate the child process immediately.
pub async fn probe(config: &ClaudeAgentConfig) -> Result<ClaudeProbeResult, ClaudeAgentError> {
    let executable = resolve_executable(config.executable.as_deref())?;
    let mut cmd = Command::new(&executable);
    cmd.args(build_spawn_args(None, None, false));
    apply_isolation_env(&mut cmd);
    if let Some(cwd) = &config.cwd {
        cmd.current_dir(cwd);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let program =
        Program::start(&mut cmd, Stdio::piped()).map_err(|err| ClaudeAgentError::Spawn {
            message: err.to_string(),
        })?;
    let mut program = program.killed_at_once();

    let mut stdin = program
        .take_stdin()
        .ok_or_else(|| ClaudeAgentError::Spawn {
            message: "claude stdin pipe unavailable".to_string(),
        })?;
    let stdout = program
        .take_stdout()
        .ok_or_else(|| ClaudeAgentError::Spawn {
            message: "claude stdout pipe unavailable".to_string(),
        })?;

    let req_id = "probe-init";
    let init_line = serde_json::to_string(&build_initialize_request(
        req_id,
        &SystemPromptMode::Probe,
        &[],
    ))
    .map_err(|err| ClaudeAgentError::Protocol {
        message: err.to_string(),
    })?;

    stdin
        .write_all(format!("{init_line}\n").as_bytes())
        .await
        .map_err(|err| ClaudeAgentError::Spawn {
            message: format!("failed writing initialize request: {err}"),
        })?;
    stdin.flush().await.map_err(|err| ClaudeAgentError::Spawn {
        message: format!("failed flushing initialize request: {err}"),
    })?;

    let mut lines = BufReader::new(stdout).lines();
    let timeout = config.probe_timeout;

    let result = tokio::time::timeout(timeout, async {
        while let Some(line) =
            lines
                .next_line()
                .await
                .map_err(|err| ClaudeAgentError::Protocol {
                    message: format!("failed reading probe stdout: {err}"),
                })?
        {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if value.get("type").and_then(Value::as_str) == Some("control_response")
                && value
                    .get("response")
                    .and_then(|r| r.get("request_id"))
                    .and_then(Value::as_str)
                    == Some(req_id)
            {
                return parse_initialize_response(&value);
            }
        }
        Err(ClaudeAgentError::Protocol {
            message: "claude exited before answering initialize".to_string(),
        })
    })
    .await
    .map_err(|_| ClaudeAgentError::Timeout {
        seconds: timeout.as_secs(),
    })?;

    drop(stdin);
    program.stop().await;
    result
}
