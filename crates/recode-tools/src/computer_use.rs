//! Capability-gated Background macOS Computer Use.
//!
//! Fail-closed OFF by default: requires explicit owner opt-in persisted in
//! `<data_dir>/computer-use.json` (or `RECODE_COMPUTER_USE=1`) before inspecting or capturing
//! background windows. Never hijacks foreground focus or global pointer state — uses targeted
//! CGWindowID capture (`screencapture -l <id> -x -o`) and strict argv-only app validation.

use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const MAX_ALLOWED_APPS: usize = 32;
const MAX_CMD_OUTPUT_BYTES: u64 = 512 * 1024;
const OSASCRIPT_TIMEOUT: Duration = Duration::from_secs(8);
const SCREENCAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

fn run_bounded(cmd: &mut Command, timeout: Duration) -> Result<Output, ComputerUseError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| ComputerUseError::CommandFailed(e.to_string()))?;
    // Drain stdout/stderr concurrently so large outputs never block on OS pipe buffers.
    let stdout_handle = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.take(MAX_CMD_OUTPUT_BYTES).read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err.take(MAX_CMD_OUTPUT_BYTES).read_to_end(&mut buf);
            buf
        })
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ComputerUseError::CommandFailed(format!(
                        "timed out after {}s",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ComputerUseError::CommandFailed(e.to_string()));
            }
        }
    };
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Typed coded error for capability-gated background computer use.
#[derive(Debug, thiserror::Error)]
pub enum ComputerUseError {
    #[error("background computer use is disabled; opt in explicitly in settings first")]
    Disabled,
    #[error("background computer use is only supported on macOS")]
    UnsupportedPlatform,
    #[error("invalid computer use parameter: {0}")]
    InvalidInput(String),
    #[error("computer use IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("computer use command failed: {0}")]
    CommandFailed(String),
}

impl Coded for ComputerUseError {
    fn code(&self) -> &'static str {
        match self {
            Self::Disabled => "computer_use_disabled",
            Self::UnsupportedPlatform => "computer_use_unsupported_platform",
            Self::InvalidInput(_) => "computer_use_invalid_input",
            Self::Io(_) => "computer_use_io",
            Self::CommandFailed(_) => "computer_use_command_failed",
        }
    }
}

/// Persisted owner opt-in configuration (`<data_dir>/computer-use.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputerUseConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub allowed_apps: Vec<String>,
}

/// Metadata describing one discoverable desktop window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSummary {
    pub app: String,
    pub title: String,
    pub window_id: u32,
}

fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("computer-use.json")
}

/// Reads the persisted opt-in config (defaults to `enabled: false`).
pub fn load_config(data_dir: &Path) -> ComputerUseConfig {
    let mut cfg: ComputerUseConfig = fs::read(config_path(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if std::env::var("RECODE_COMPUTER_USE").ok().as_deref() == Some("1") {
        cfg.enabled = true;
    }
    cfg
}

/// Saves owner opt-in configuration with owner-only `0600` permissions.
pub fn save_config(data_dir: &Path, cfg: &ComputerUseConfig) -> Result<(), ComputerUseError> {
    if cfg.allowed_apps.len() > MAX_ALLOWED_APPS {
        return Err(ComputerUseError::InvalidInput(format!(
            "at most {MAX_ALLOWED_APPS} allowed applications supported"
        )));
    }
    for app in &cfg.allowed_apps {
        validate_app_name(app)?;
    }
    fs::create_dir_all(data_dir)?;
    let path = config_path(data_dir);
    let bytes = serde_json::to_vec_pretty(cfg)
        .map_err(|e| ComputerUseError::InvalidInput(e.to_string()))?;
    fs::write(&path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Validates a macOS application name (alphanumeric, spaces, `.`, `-`, `_`; 1..=64 chars).
pub fn validate_app_name(name: &str) -> Result<String, ComputerUseError> {
    let trimmed = name.trim();
    let ok = !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'-' | b'_'));
    if !ok {
        return Err(ComputerUseError::InvalidInput(format!(
            "invalid application name `{name}`"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Checks platform support and explicit opt-in state.
pub fn ensure_enabled(data_dir: &Path) -> Result<ComputerUseConfig, ComputerUseError> {
    let cfg = load_config(data_dir);
    if !cfg.enabled {
        return Err(ComputerUseError::Disabled);
    }
    if !cfg!(target_os = "macos") {
        return Err(ComputerUseError::UnsupportedPlatform);
    }
    Ok(cfg)
}

/// Lists background desktop windows without activating or focusing them.
pub fn list_windows(data_dir: &Path) -> Result<Vec<WindowSummary>, ComputerUseError> {
    let cfg = ensure_enabled(data_dir)?;
    let script = r#"
tell application "System Events"
  set out to ""
  repeat with p in (every application process whose background only is false)
    set pname to name of p
    try
      repeat with w in (windows of p)
        set wid to 0
        try
          set wid to value of attribute "AXWindowNumber" of w
        end try
        set out to out & pname & tab & (name of w) & tab & (wid as string) & linefeed
      end repeat
    end try
  end repeat
  return out
end tell
"#;
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args(["-e", script]);
    let output = run_bounded(&mut cmd, OSASCRIPT_TIMEOUT)?;
    if !output.status.success() {
        return Err(ComputerUseError::CommandFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let mut windows = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let app = parts[0].trim().to_owned();
        if !cfg.allowed_apps.is_empty()
            && !cfg
                .allowed_apps
                .iter()
                .any(|a| a.eq_ignore_ascii_case(&app))
        {
            continue;
        }
        let title = recode_tape::redact::redact_string(parts[1].trim()).0;
        let window_id = parts[2].trim().parse::<u32>().unwrap_or(0);
        if window_id == 0 {
            continue;
        }
        windows.push(WindowSummary {
            app,
            title,
            window_id,
        });
    }
    Ok(windows)
}

/// Captures one specific macOS window by CGWindowID into `out_png` silently in the background
/// (`screencapture -l <id> -x -o`), without stealing foreground focus.
pub fn capture_window_png(
    data_dir: &Path,
    window_id: u32,
    out_png: &Path,
) -> Result<Vec<u8>, ComputerUseError> {
    let cfg = ensure_enabled(data_dir)?;
    if window_id == 0 {
        return Err(ComputerUseError::InvalidInput(
            "window_id must be a positive CGWindowID".to_owned(),
        ));
    }
    if !cfg.allowed_apps.is_empty() {
        let allowed = list_windows(data_dir)?;
        if !allowed.iter().any(|w| w.window_id == window_id) {
            return Err(ComputerUseError::InvalidInput(format!(
                "window_id {window_id} does not belong to an allowed application"
            )));
        }
    }
    let mut cmd = Command::new("/usr/sbin/screencapture");
    cmd.args(["-l", &window_id.to_string(), "-x", "-o"])
        .arg(out_png);
    let output = run_bounded(&mut cmd, SCREENCAPTURE_TIMEOUT)?;
    if !output.status.success() {
        return Err(ComputerUseError::CommandFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(fs::read(out_png)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fail_closed_disabled_by_default_and_validates_app_names() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = load_config(tmp.path());
        assert!(!cfg.enabled);
        assert_eq!(
            ensure_enabled(tmp.path()).unwrap_err().code(),
            "computer_use_disabled"
        );
        assert!(validate_app_name("Safari").is_ok());
        assert!(validate_app_name("Visual Studio Code").is_ok());
        assert!(validate_app_name("bad; rm -rf /").is_err());

        save_config(
            tmp.path(),
            &ComputerUseConfig {
                enabled: true,
                allowed_apps: vec!["Safari".to_owned()],
            },
        )
        .unwrap();
        let reloaded = load_config(tmp.path());
        assert!(reloaded.enabled);
        assert_eq!(reloaded.allowed_apps, vec!["Safari"]);
    }
}
