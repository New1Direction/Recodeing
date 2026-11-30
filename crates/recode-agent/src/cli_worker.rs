//! External CLI worker bridge (`claude`, `codex`) operating inside isolated temporary snapshots.
//!
//! External CLI processes run with `current_dir` pinned to the temporary snapshot workspace —
//! never directly against the live project directory — so any edits produced by the CLI flow back
//! through Recodeing's bounded diff review before touching user files.

use crate::clean_text;
use recode_core::CancellationToken;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MIN_TIMEOUT_SECS: u64 = 5;
const MAX_TIMEOUT_SECS: u64 = 300;
const MAX_OUTPUT_BYTES: usize = 16 * 1024;

/// Supported external CLI agent runtimes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalCliKind {
    Claude,
    Codex,
}

impl ExternalCliKind {
    /// Parse `"claude"` or `"codex"` (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    /// Canonical CLI identifier and executable name.
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    /// Human-readable runtime label.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code CLI",
            Self::Codex => "Codex CLI",
        }
    }
}

/// Configuration for routing delegated sub-agent tasks through an external CLI runtime.
#[derive(Clone, Debug)]
pub struct ExternalCliWorkerConfig {
    pub kind: ExternalCliKind,
    pub binary_override: Option<PathBuf>,
    pub timeout_secs: u64,
}

impl ExternalCliWorkerConfig {
    /// Construct a default worker config for the named CLI runtime.
    pub fn new(kind: ExternalCliKind) -> Self {
        Self {
            kind,
            binary_override: None,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
        }
    }
}

/// Availability info for one external CLI runtime on this machine.
#[derive(Clone, Debug, Serialize)]
pub struct ExternalCliStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub installed: bool,
    pub binary_path: Option<String>,
}

/// Probe `PATH` for supported external CLI agent binaries (`claude`, `codex`).
pub fn detect_installed_clis() -> Vec<ExternalCliStatus> {
    [ExternalCliKind::Claude, ExternalCliKind::Codex]
        .into_iter()
        .map(|kind| {
            let found = which::which(kind.id()).ok();
            ExternalCliStatus {
                id: kind.id(),
                name: kind.display_name(),
                installed: found.is_some(),
                binary_path: found.map(|p| p.to_string_lossy().into_owned()),
            }
        })
        .collect()
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!(
        "{}\n...[output truncated to {} bytes]",
        &text[..end],
        max_bytes
    )
}

/// Execute an external CLI worker inside `workdir` (`current_dir`), returning bounded cleaned text.
pub async fn run_cli_worker(
    cfg: &ExternalCliWorkerConfig,
    workdir: &Path,
    task: &str,
    read_only: bool,
    cancel: Option<&CancellationToken>,
) -> Result<String, String> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err("cancelled before starting external CLI worker".into());
    }

    let binary = match &cfg.binary_override {
        Some(path) => path.clone(),
        None => which::which(cfg.kind.id()).map_err(|_| {
            format!(
                "{} binary `{}` was not found in PATH",
                cfg.kind.display_name(),
                cfg.kind.id()
            )
        })?,
    };

    let mut cmd = Command::new(&binary);
    match cfg.kind {
        ExternalCliKind::Claude => {
            cmd.arg("-p").arg(task).arg("--output-format").arg("text");
            if read_only {
                cmd.arg("--permission-mode").arg("plan");
            }
        }
        ExternalCliKind::Codex => {
            cmd.arg("exec")
                .arg("--skip-git-repo-check")
                .arg("--sandbox")
                .arg(if read_only {
                    "read-only"
                } else {
                    "workspace-write"
                })
                .arg(task);
        }
    }

    cmd.current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = cmd
        .spawn()
        .map_err(|err| format!("failed to launch {}: {err}", cfg.kind.display_name()))?;

    let timeout_dur =
        Duration::from_secs(cfg.timeout_secs.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS));
    let output_fut = child.wait_with_output();
    let result = if let Some(tok) = cancel {
        tokio::select! {
            _ = tok.cancelled() => return Err("cancelled while external CLI worker ran".into()),
            timed = tokio::time::timeout(timeout_dur, output_fut) => timed,
        }
    } else {
        tokio::time::timeout(timeout_dur, output_fut).await
    };

    let output = result
        .map_err(|_| {
            format!(
                "{} timed out after {}s",
                cfg.kind.display_name(),
                timeout_dur.as_secs()
            )
        })?
        .map_err(|err| {
            format!(
                "{} failed while waiting for output: {err}",
                cfg.kind.display_name()
            )
        })?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = match (stdout.trim(), stderr.trim()) {
        ("", "") => String::new(),
        (out, "") => out.to_owned(),
        ("", err) => err.to_owned(),
        (out, err) => format!("{out}\n\n[stderr]\n{err}"),
    };
    let clipped = truncate_utf8(&combined, MAX_OUTPUT_BYTES);
    let cleaned = clean_text(&clipped).map_err(|err| err.to_string())?;

    if !output.status.success() {
        let code_label = output
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".into());
        let detail = if cleaned.is_empty() {
            "no diagnostic output".to_string()
        } else {
            cleaned
        };
        return Err(format!(
            "{} exited with status {code_label}: {detail}",
            cfg.kind.display_name()
        ));
    }

    Ok(cleaned)
}
