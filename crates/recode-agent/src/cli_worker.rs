//! External CLI worker bridge (`claude`, `codex`) operating inside isolated temporary snapshots.
//!
//! External CLI processes run with `current_dir` pinned to the temporary snapshot workspace —
//! never directly against the live project directory — so any edits produced by the CLI flow back
//! through Recodeing's bounded diff review before touching user files.

use crate::budget::{RunBudget, SpendTarget, end_claim, track};
use crate::check_run::cancelled;
use crate::{AgentError, clean_text};
use recode_core::CancellationToken;
use recode_gate::programs::{self, RunError};
use recode_tools::HeldFolder;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Output;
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

/// A helper's use of an external program. That says no cost, so once it has started, what the run and its take have
/// cost is unknown.
pub(crate) struct Unmetered<'a> {
    pub(crate) config: &'a ExternalCliWorkerConfig,
    pub(crate) budget: &'a RunBudget,
    /// The take to keep it with.
    pub(crate) spend: Option<&'a SpendTarget>,
    pub(crate) cancel: Option<&'a CancellationToken>,
}

impl Unmetered<'_> {
    /// What the program says to `task`, in the folder `workdir`.
    pub(crate) async fn run(
        &self,
        workdir: &Path,
        task: &str,
        read_only: bool,
    ) -> Result<String, AgentError> {
        let mut claim = match self.spend {
            Some(target) => Some(track(target).await?),
            None => None,
        };
        // From here on a turn that is given up leaves an unknown cost as well: both say so when they are dropped.
        let mut live = UnknownCost(Some(self.budget));
        if let Some(claim) = &mut claim {
            claim.mark_sent();
        }
        let said = match run_cli_worker(self.config, workdir, task, read_only, self.cancel).await {
            Ok(said) => said,
            Err(why) => {
                live.0 = None;
                if let Some(claim) = claim {
                    claim.release().await?;
                }
                return Err(AgentError::Stop(why));
            }
        };
        drop(live);
        end_claim(claim, false, None).await?;
        said.map_err(AgentError::Stop)
    }
}

/// Makes the cost of a run unknown when it is dropped, unless there is no budget in it any more.
struct UnknownCost<'a>(Option<&'a RunBudget>);

impl Drop for UnknownCost<'_> {
    fn drop(&mut self) {
        if let Some(budget) = self.0 {
            // Fails only for a budget that cannot be read any more, and that one refuses the next request.
            let _ = budget.record_elsewhere(None, None);
        }
    }
}

/// Execute an external CLI worker inside `workdir` (`current_dir`), returning bounded cleaned text, or why there is none.
/// The outer error is for a program that never started.
async fn run_cli_worker(
    cfg: &ExternalCliWorkerConfig,
    workdir: &Path,
    task: &str,
    read_only: bool,
    cancel: Option<&CancellationToken>,
) -> Result<Result<String, String>, String> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err("cancelled before starting external CLI worker".into());
    }
    let held = HeldFolder::open(workdir)?;
    let mut cmd = command_for(cfg, task, read_only)?;
    cmd.current_dir(&held);

    let name = cfg.kind.display_name();
    let limit = Duration::from_secs(cfg.timeout_secs.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS));
    let output = programs::output_unless(&mut cmd, cancelled(cancel), limit).await;
    Ok(match output {
        Ok(Some(output)) => printed(name, &output),
        Ok(None) => Err("cancelled while external CLI worker ran".into()),
        Err(RunError::Spawn { reason, .. }) => {
            return Err(format!("failed to launch {name}: {reason}"));
        }
        Err(RunError::Timeout { .. }) => {
            Err(format!("{name} timed out after {}s", limit.as_secs()))
        }
        Err(RunError::Io { reason, .. }) => {
            Err(format!("{name} failed while waiting for output: {reason}"))
        }
    })
}

fn command_for(
    cfg: &ExternalCliWorkerConfig,
    task: &str,
    read_only: bool,
) -> Result<Command, String> {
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
    Ok(cmd)
}

/// The text that the program `name` printed, or how it failed.
fn printed(name: &str, output: &Output) -> Result<String, String> {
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
    if output.status.success() {
        return Ok(cleaned);
    }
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
    Err(format!("{name} exited with status {code_label}: {detail}"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// The commands of another agent can put a link in the place of the folder.
    #[tokio::test]
    async fn no_outside_worker_starts_behind_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (place, other) = (dir.path().join("place"), dir.path().join("other"));
        fs::create_dir(&other).unwrap();
        symlink(&other, &place).unwrap();
        let worker = dir.path().join("worker");
        fs::write(&worker, "#!/bin/sh\ntouch ran\n").unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
        let mut settings = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
        settings.binary_override = Some(worker);

        let started = run_cli_worker(&settings, &place, "a task", false, None).await;

        let refused = started.unwrap_err();
        assert!(refused.contains("is not where it was"), "{refused}");
        assert!(!other.join("ran").exists());
    }
}
