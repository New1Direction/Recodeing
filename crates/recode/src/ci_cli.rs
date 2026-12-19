//! Self-healing CI loop (`recode ci status | fix`).
//!
//! Inspects GitHub Actions workflow runs for the current branch via `gh`, extracts bounded
//! high-signal compiler/test failure blocks (`<= 10 KiB`, ANSI/timestamp stripped and redacted),
//! repairs the failure inside Recodeing's OS sandbox with `--lock-tests`, and verifies via
//! `recode proof` before committing or pushing.

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_EXTRACTED_LOG_BYTES: usize = 10 * 1024;

#[derive(Debug, Args)]
pub(crate) struct CiArgs {
    #[command(subcommand)]
    pub(crate) action: Action,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Inspect recent GitHub Actions runs on the current branch (or `--branch`).
    Status {
        /// Repository root (defaults to current working directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Branch name override (defaults to current `git rev-parse --abbrev-ref HEAD`).
        #[arg(long)]
        branch: Option<String>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Fetch failed GitHub Actions logs, repair inside the OS sandbox, and verify with `recode proof`.
    Fix {
        /// Repository root (defaults to current working directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Explicit workflow run ID (defaults to the latest failed run on the current branch).
        #[arg(long)]
        run: Option<u64>,
        /// Local verification command for `recode proof --verify` (`auto` or shell command).
        #[arg(long, default_value = "auto")]
        verify: String,
        /// Optional provider override (`anthropic`, `claude-agent`, `chatgpt`, `openai`, `gemini`, `deepseek`, `openrouter`).
        #[arg(long)]
        provider: Option<String>,
        /// Optional explicit model ID.
        #[arg(long)]
        model: Option<String>,
        /// Maximum model requests for the repair run.
        #[arg(long, default_value_t = 25)]
        max_requests: u32,
        /// Lock existing test/verifier files with SHA-256 integrity checks during repair (default: true).
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        lock_tests: bool,
        /// Commit and push the verified fix with a `[recode-autofix:<run_id>]` loop-breaker tag.
        #[arg(long)]
        push: bool,
        /// Extract and print the high-signal failure digest without invoking a model.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct GhWorkflowRun {
    #[serde(rename = "databaseId")]
    pub(crate) database_id: u64,
    #[serde(rename = "workflowName", default)]
    pub(crate) workflow_name: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) conclusion: Option<String>,
    #[serde(rename = "headSha", default)]
    pub(crate) head_sha: String,
    #[serde(default)]
    pub(crate) url: String,
}

fn resolve_project(project: Option<PathBuf>) -> Result<PathBuf> {
    let raw = match project {
        Some(p) => p,
        None => std::env::current_dir().context("cannot determine current directory")?,
    };
    Ok(std::fs::canonicalize(&raw).unwrap_or(raw))
}

fn current_branch(project: &Path) -> Result<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(project)
        .output()
        .context("failed to run git rev-parse")?;
    if !out.status.success() {
        bail!("not inside a Git repository ({})", project.display());
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if branch.is_empty() || branch == "HEAD" {
        bail!("HEAD is detached; pass `--branch <name>` or `--run <id>` explicitly");
    }
    Ok(branch)
}

fn list_branch_runs(project: &Path, branch: &str) -> Result<Vec<GhWorkflowRun>> {
    let out = Command::new("gh")
        .args([
            "run",
            "list",
            "--branch",
            branch,
            "--limit",
            "10",
            "--json",
            "databaseId,workflowName,status,conclusion,headSha,url",
        ])
        .current_dir(project)
        .output()
        .context("failed to execute `gh run list` (install GitHub CLI and run `gh auth login`)")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        bail!("`gh run list` failed: {err}");
    }
    serde_json::from_slice(&out.stdout).context("could not parse `gh run list` JSON")
}

fn fetch_failed_log(project: &Path, run_id: u64) -> Result<String> {
    let id_str = run_id.to_string();
    let out = Command::new("gh")
        .args(["run", "view", &id_str, "--log-failed"])
        .current_dir(project)
        .output()
        .context("failed to execute `gh run view --log-failed`")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        bail!("`gh run view {run_id} --log-failed` failed: {err}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn strip_ansi_and_timestamp(line: &str) -> String {
    let mut clean = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i += 2;
            while i < bytes.len() && !bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            i += 1;
            continue;
        }
        if let Some(ch) = line[i..].chars().next() {
            clean.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    // Strip GitHub Actions `job\tstep\t2026-12-19T16:40:47.1234567Z ` prefix when present
    if let Some(idx) = clean.find("Z ")
        && idx <= 96
        && clean[..idx].contains("202")
    {
        let job_prefix = clean.split('\t').next().unwrap_or("").trim();
        let body = &clean[idx + 2..];
        if !job_prefix.is_empty() && clean.contains('\t') {
            return format!("[{job_prefix}] {body}");
        }
        return body.to_owned();
    }
    clean
}

fn is_high_signal_line(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    [
        "error",
        "failed",
        "failure",
        "panic",
        "assertion",
        "##[error]",
        "✖",
        "traceback",
        "undefined",
        "mismatch",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

/// Extracts high-signal compiler/test failure windows + tail output within `max_bytes`.
pub(crate) fn extract_high_signal_failure_log(raw: &str, max_bytes: usize) -> String {
    let cleaned: Vec<String> = raw
        .lines()
        .map(strip_ansi_and_timestamp)
        .filter(|l| !l.trim().is_empty())
        .collect();
    if cleaned.is_empty() {
        return "(no failed step log lines returned by GitHub Actions)".into();
    }

    let mut selected = vec![false; cleaned.len()];
    for (idx, line) in cleaned.iter().enumerate() {
        if is_high_signal_line(line) {
            let start = idx.saturating_sub(2);
            let end = (idx + 6).min(cleaned.len());
            for flag in &mut selected[start..end] {
                *flag = true;
            }
        }
    }
    // Always keep the final 45 lines where test summaries and exit codes appear
    let tail_start = cleaned.len().saturating_sub(45);
    for flag in &mut selected[tail_start..] {
        *flag = true;
    }

    let mut out = String::new();
    let mut skipping = false;
    for (idx, keep) in selected.iter().copied().enumerate() {
        if keep {
            skipping = false;
            out.push_str(&cleaned[idx]);
            out.push('\n');
        } else if !skipping {
            skipping = true;
            out.push_str("  ...\n");
        }
    }

    let redacted = redact_string(&out).0;
    if redacted.len() <= max_bytes {
        return redacted;
    }
    let mut start = redacted.len() - max_bytes;
    while !redacted.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "[earlier CI log lines omitted; showing high-signal tail ({max_bytes} B)]\n{}",
        &redacted[start..]
    )
}

pub(crate) fn run(args: CiArgs) -> Result<()> {
    match args.action {
        Action::Status {
            project,
            branch,
            json,
        } => {
            let root = resolve_project(project)?;
            let target_branch = match branch {
                Some(b) => b,
                None => current_branch(&root)?,
            };
            let runs = list_branch_runs(&root, &target_branch)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&runs)?);
            } else if runs.is_empty() {
                println!("No GitHub Actions runs found for branch `{target_branch}`.");
            } else {
                println!("Recent GitHub Actions runs on `{target_branch}`:");
                for r in &runs {
                    let verdict = r.conclusion.as_deref().unwrap_or(&r.status);
                    let sha = &r.head_sha[..7.min(r.head_sha.len())];
                    println!(
                        "  #{}  {:<10}  {:<24}  ({})  {}",
                        r.database_id, verdict, r.workflow_name, sha, r.url
                    );
                }
            }
            Ok(())
        }
        Action::Fix {
            project,
            run,
            verify,
            provider,
            model,
            max_requests,
            lock_tests,
            push,
            dry_run,
        } => {
            let root = resolve_project(project)?;
            let run_id = match run {
                Some(id) => id,
                None => {
                    let branch = current_branch(&root)?;
                    let runs = list_branch_runs(&root, &branch)?;
                    runs.into_iter()
                        .find(|r| r.conclusion.as_deref() == Some("failure"))
                        .map(|r| r.database_id)
                        .with_context(|| {
                            format!("no failed GitHub Actions run found on branch `{branch}`")
                        })?
                }
            };
            let raw_log = fetch_failed_log(&root, run_id)?;
            let excerpt = extract_high_signal_failure_log(&raw_log, MAX_EXTRACTED_LOG_BYTES);

            if dry_run {
                println!("Target failed GitHub Actions run: #{run_id}");
                println!(
                    "--- Extracted High-Signal Failure Digest ({} B) ---",
                    excerpt.len()
                );
                println!("{excerpt}");
                return Ok(());
            }

            let exe = std::env::current_exe().context("cannot locate current recode executable")?;
            let prompt = format!(
                "GitHub Actions run #{run_id} failed on this branch. Diagnose the root cause from the failed CI log excerpt below, fix the implementation without weakening tests, and run targeted local checks:\n\n```text\n{excerpt}\n```"
            );
            let mut cmd = Command::new(&exe);
            cmd.current_dir(&root).args([
                "--gate",
                "dev",
                "--booth",
                "required",
                "--no-push",
                "--verify-before-done",
                "--max-requests",
                &max_requests.to_string(),
            ]);
            if lock_tests {
                cmd.arg("--lock-tests");
            }
            if let Some(p) = &provider {
                cmd.args(["--provider", p]);
            }
            if let Some(m) = &model {
                cmd.args(["--model", m]);
            }
            cmd.args(["-x", &prompt]);

            println!("Repairing failed CI run #{run_id} inside OS sandbox...");
            let status = cmd
                .status()
                .context("failed to run sandboxed recode repair")?;
            if !status.success() {
                bail!("sandboxed CI repair exited non-zero");
            }

            println!("Verifying repair with `recode proof --verify {verify}`...");
            let proof = Command::new(&exe)
                .current_dir(&root)
                .args(["proof", "--verify", &verify])
                .status()
                .context("failed to run `recode proof`")?;
            if !proof.success() {
                bail!("post-repair `recode proof` verification failed; nothing was committed");
            }

            if push {
                let dirty = Command::new("git")
                    .args(["status", "--porcelain"])
                    .current_dir(&root)
                    .output()?;
                if dirty.stdout.is_empty() {
                    println!("No working-tree changes to commit.");
                    return Ok(());
                }
                let msg = format!(
                    "fix(ci): repair GitHub Actions run #{run_id} [recode-autofix:{run_id}]"
                );
                let add = Command::new("git")
                    .args(["add", "-A"])
                    .current_dir(&root)
                    .status()?;
                if !add.success() {
                    bail!("`git add -A` failed");
                }
                let commit = Command::new("git")
                    .args(["commit", "-m", &msg])
                    .current_dir(&root)
                    .status()?;
                if !commit.success() {
                    bail!("`git commit` failed");
                }
                let pushed = Command::new("git")
                    .args(["push", "origin", "HEAD"])
                    .current_dir(&root)
                    .status()?;
                if !pushed.success() {
                    bail!("`git push` failed");
                }
                println!("Pushed verified CI repair commit: {msg}");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_error_windows_strips_ansi_timestamps_and_bounds_size() {
        let mut noisy = String::new();
        for i in 0..300 {
            noisy.push_str(&format!(
                "fast-checks\tRun tests\t2026-12-19T16:40:47.0000000Z \x1b[32mcompiling crate_{i}\x1b[0m\n"
            ));
        }
        noisy.push_str(
            "fast-checks\tRun tests\t2026-12-19T16:41:00.0000000Z \x1b[31merror[E0308]: mismatched types in src/router.rs:42\x1b[0m\n",
        );
        noisy.push_str(
            "fast-checks\tRun tests\t2026-12-19T16:41:01.0000000Z   expected `u64`, found `&str`\n",
        );
        let excerpt = extract_high_signal_failure_log(&noisy, 2048);
        assert!(excerpt.len() <= 2200);
        assert!(
            excerpt.contains("[fast-checks] error[E0308]: mismatched types in src/router.rs:42")
        );
        assert!(excerpt.contains("expected `u64`, found `&str`"));
        assert!(!excerpt.contains("\x1b["));
    }
}
