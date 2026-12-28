//! Zero-token startup probe against the local `gemini` CLI and non-secret metadata inspection.

use super::{
    EXECUTABLE_ENV, GeminiAccountInfo, GeminiAgentConfig, GeminiAgentError, GeminiProbeResult,
    default_gemini_plan_models,
};
use recode_gate::programs::{Program, RunError};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::process::Command;

const MAX_META_BYTES: u64 = 256 * 1024;

/// Resolve the `gemini` binary path from `override_path`, `RECODE_GEMINI_PATH`, or `PATH`.
///
/// If an explicit override or `RECODE_GEMINI_PATH` is given and does not exist, this returns
/// [`GeminiAgentError::MissingExecutable`] rather than falling back to `PATH`.
pub fn resolve_executable(override_path: Option<&Path>) -> Result<PathBuf, GeminiAgentError> {
    if let Some(path) = override_path {
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(GeminiAgentError::MissingExecutable)
        };
    }
    if let Ok(env_val) = std::env::var(EXECUTABLE_ENV) {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            return if path.is_file() {
                Ok(path)
            } else {
                Err(GeminiAgentError::MissingExecutable)
            };
        }
    }
    if let Ok(found) = which::which("gemini") {
        return Ok(found);
    }
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home_dir = PathBuf::from(home);
        candidates.push(home_dir.join(".local/bin/gemini"));
        candidates.push(home_dir.join(".npm-global/bin/gemini"));
        candidates.push(home_dir.join(".bun/bin/gemini"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/gemini"));
    candidates.push(PathBuf::from("/usr/local/bin/gemini"));
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or(GeminiAgentError::MissingExecutable)
}

/// Resolve the `.gemini` configuration directory containing non-secret `google_accounts.json`
/// and `settings.json` metadata.
pub fn resolve_gemini_dir(override_home: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = override_home {
        if path.file_name().and_then(|n| n.to_str()) == Some(".gemini")
            || path.join("google_accounts.json").is_file()
            || path.join("settings.json").is_file()
        {
            return Some(path.to_path_buf());
        }
        return Some(path.join(".gemini"));
    }
    if let Some(home) = std::env::var_os("GEMINI_CLI_HOME").filter(|h| !h.is_empty()) {
        let base = PathBuf::from(home);
        if base.file_name().and_then(|n| n.to_str()) == Some(".gemini") {
            return Some(base);
        }
        return Some(base.join(".gemini"));
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".gemini"))
}

fn read_small_json(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_META_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text).ok()
}

/// Read only non-secret account metadata from `<gemini_dir>/google_accounts.json` and
/// `<gemini_dir>/settings.json`. Never reads `oauth_creds.json` or any secret file.
pub fn read_account_metadata(gemini_dir: &Path) -> GeminiAccountInfo {
    let mut info = GeminiAccountInfo::default();

    if let Some(accounts) = read_small_json(&gemini_dir.join("google_accounts.json"))
        && let Some(active) = accounts
            .get("active")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        info.email = Some(active.to_string());
    }

    if let Some(settings) = read_small_json(&gemini_dir.join("settings.json")) {
        let selected = settings
            .get("security")
            .and_then(|s| s.get("auth"))
            .and_then(|a| a.get("selectedType"))
            .and_then(Value::as_str)
            .or_else(|| settings.get("selectedAuthType").and_then(Value::as_str))
            .or_else(|| settings.get("selectedType").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(auth) = selected {
            info.auth_type = Some(auth.to_string());
            let lower = auth.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "oauth-personal" | "login-with-google" | "google_account"
            ) {
                info.subscription_type = Some("Google account".to_string());
            } else if lower == "vertex-ai" {
                info.subscription_type = Some("Vertex AI".to_string());
            }
        }
    }

    info
}

/// Check that the probed Gemini CLI installation is signed in with a Google account or plan.
pub fn validate_probe(result: &GeminiProbeResult) -> Result<(), GeminiAgentError> {
    if result
        .account
        .auth_type
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case("gemini-api-key"))
        && result.account.email.is_none()
    {
        return Err(GeminiAgentError::ApiKeyAuthOnly);
    }
    if !result.account.is_logged_in() {
        return Err(GeminiAgentError::NotLoggedIn);
    }
    Ok(())
}

/// Spawn `gemini --version` (0 model tokens) and inspect non-secret Gemini CLI login metadata.
pub async fn probe(config: &GeminiAgentConfig) -> Result<GeminiProbeResult, GeminiAgentError> {
    let executable = resolve_executable(config.executable.as_deref())?;

    let probe_tmp = config
        .work_dir
        .clone()
        .or_else(|| {
            recode_core::paths::Dirs::from_env()
                .ok()
                .map(|d| d.work_dir())
        })
        .and_then(|work| recode_gate::work_folder(&work, "recode-gemini-probe-").ok());
    let mut cmd = Command::new(&executable);
    cmd.arg("--version")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env("NO_COLOR", "1")
        .env("CI", "true")
        .env("NODE_DISABLE_COMPILE_CACHE", "1")
        .env_remove("NODE_COMPILE_CACHE")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH");
    if let Some(dir) = &probe_tmp {
        cmd.env("TMPDIR", dir.path());
    }
    if let Some(cwd) = config.cwd.as_deref() {
        cmd.current_dir(cwd);
    }
    if let Some(gemini_home) = config.gemini_home.as_deref() {
        cmd.env("GEMINI_CLI_HOME", gemini_home);
    }

    let ended = match Program::listened_to(&mut cmd) {
        Ok(program) => {
            let program = program.killed_at_once();
            program.output_within(&[], config.probe_timeout).await
        }
        Err(error) => Err(error),
    };
    let output = ended.map_err(|error| match error {
        RunError::Timeout { .. } => GeminiAgentError::Timeout {
            seconds: config.probe_timeout.as_secs().max(1),
        },
        error => GeminiAgentError::Spawn {
            message: error.to_string(),
        },
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("gemini --version exited with status {}", output.status)
        } else {
            stderr
        };
        return Err(GeminiAgentError::Protocol { message: detail });
    }

    let stdout_ver = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string);
    let version = stdout_ver.or_else(|| {
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_string)
    });

    let account = resolve_gemini_dir(config.gemini_home.as_deref())
        .map(|dir| read_account_metadata(&dir))
        .unwrap_or_default();

    Ok(GeminiProbeResult {
        version,
        account,
        models: default_gemini_plan_models(),
    })
}
