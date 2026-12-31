//! Self-healing CI loop (`recode ci status | fix`).
//!
//! Inspects GitHub Actions workflow runs for the current branch via `gh`, extracts bounded
//! high-signal compiler/test failure blocks (`<= 10 KiB`, ANSI/timestamp stripped and redacted),
//! repairs the failure inside Recodeing's OS sandbox with `--lock-tests`, and verifies via
//! `recode proof` before committing or pushing.

use crate::interrupts::Parts;
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use recode_gate::programs::Program;
use recode_tape::checkout::{
    self,
    everything::{Found, LIST_STAGED, STAGE_EVERYTHING},
};
use recode_tape::outgoing;
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    Fix(FixArgs),
}

#[derive(Debug, Args)]
pub(crate) struct FixArgs {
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

/// Whether everything in the repository around `root` can be committed, by the rules of Ship.
fn look_before_commit(root: &Path) -> Result<Everything> {
    let top = checkout::git(root, &["rev-parse", "--show-toplevel"]).map_err(anyhow::Error::msg)?;
    let top = PathBuf::from(top.trim_end_matches(['\r', '\n']));
    let found = Found::look(&top, None).map_err(anyhow::Error::msg)?;
    found.refuse(false)?;
    Ok(Everything { top, found })
}

struct Everything {
    top: PathBuf,
    found: Found,
}

/// Puts everything into Git's index. Gives the folder to commit in, and `None` when there is nothing to commit.
fn stage_repair(root: &Path) -> Result<Option<PathBuf>> {
    // Looked at again: the repair can have made a repository of its own.
    let Everything { top, found } = look_before_commit(root).context("nothing was committed")?;
    let git = |args: &[&str]| {
        let done = checkout::git(&top, args);
        done.map_err(|why| anyhow::anyhow!("`git {}` failed: {why}", args[0]))
    };
    for step in STAGE_EVERYTHING {
        git(step)?;
    }
    if !found.left_out().is_empty() {
        eprintln!("{}", found.left_out().trim());
    }
    let is_empty = git(LIST_STAGED)?.is_empty();
    Ok((!is_empty).then_some(top))
}

/// Push the repair that was just committed, and with it any earlier commit that `origin` does not have.
fn push_repair(root: &Path) -> Result<()> {
    outgoing::check(root, "HEAD", "origin")?.send()?;
    Ok(())
}

fn current_branch(project: &Path) -> Result<String> {
    let out = checkout::git_command()
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(project)
        .output()
        .context("failed to run git rev-parse")?;
    if !out.status.success() {
        bail!(
            "{} is not the folder of a GitHub project, so there are no checks to look up",
            project.display()
        );
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if branch.is_empty() || branch == "HEAD" {
        bail!("HEAD is detached; pass `--branch <name>` or `--run <id>` explicitly");
    }
    Ok(branch)
}

fn list_branch_runs(project: &Path, branch: &str) -> Result<Vec<GhWorkflowRun>> {
    let out = checkout::command_with_git("gh")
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
    let out = checkout::command_with_git("gh")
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

pub(crate) async fn run(args: CiArgs) -> Result<()> {
    match args.action {
        Action::Status {
            project,
            branch,
            json,
        } => status(project, branch, json),
        Action::Fix(how) => fix(how).await,
    }
}

fn status(project: Option<PathBuf>, branch: Option<String>, json: bool) -> Result<()> {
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

/// The number of the run to repair: the newest failed one of the branch, unless one was named.
fn failed_run(root: &Path, named: Option<u64>) -> Result<u64> {
    if let Some(id) = named {
        return Ok(id);
    }
    let branch = current_branch(root)?;
    let runs = list_branch_runs(root, &branch)?;
    let failed = runs
        .into_iter()
        .find(|run| run.conclusion.as_deref() == Some("failure"));
    failed
        .map(|run| run.database_id)
        .with_context(|| format!("no failed GitHub Actions run found on branch `{branch}`"))
}

/// This program again, for one turn that repairs what `excerpt` of the log is about.
fn repair(how: &FixArgs, exe: &Path, root: &Path, run_id: u64, excerpt: &str) -> Command {
    let prompt = format!(
        "GitHub Actions run #{run_id} failed on this branch. Diagnose the root cause from the failed CI log excerpt below, fix the implementation without weakening tests, and run targeted local checks:\n\n```text\n{excerpt}\n```"
    );
    let mut command = Command::new(exe);
    command.current_dir(root).args([
        "--gate",
        "dev",
        "--booth",
        "required",
        "--no-push",
        "--verify-before-done",
        "--max-requests",
        &how.max_requests.to_string(),
    ]);
    if how.lock_tests {
        command.arg("--lock-tests");
    }
    if let Some(provider) = &how.provider {
        command.args(["--provider", provider]);
    }
    if let Some(model) = &how.model {
        command.args(["--model", model]);
    }
    command.args(["-x", &prompt]);
    command
}

async fn fix(how: FixArgs) -> Result<()> {
    let root = resolve_project(how.project.clone())?;
    let run_id = failed_run(&root, how.run)?;
    let raw_log = fetch_failed_log(&root, run_id)?;
    let excerpt = extract_high_signal_failure_log(&raw_log, MAX_EXTRACTED_LOG_BYTES);

    if how.dry_run {
        println!("Target failed GitHub Actions run: #{run_id}");
        println!(
            "--- Extracted High-Signal Failure Digest ({} B) ---",
            excerpt.len()
        );
        println!("{excerpt}");
        return Ok(());
    }

    if how.push {
        // Before the model is paid for a repair that could not go out.
        look_before_commit(&root).context("nothing was repaired: it could not be committed")?;
    }

    let exe = std::env::current_exe().context("cannot locate current recode executable")?;
    let mut parts = Parts::listen()?;
    println!("Repairing failed CI run #{run_id} inside OS sandbox...");
    let mut repair = repair(&how, &exe, &root, run_id, &excerpt).into();
    if !parts.run_here(&mut repair).await?.success() {
        bail!("sandboxed CI repair exited non-zero");
    }

    let verify = &how.verify;
    println!("Verifying repair with `recode proof --verify {verify}`...");
    let mut proof = tokio::process::Command::new(&exe);
    proof.current_dir(&root).args(["proof", "--verify", verify]);
    // In a group of its own: it does not listen, and what it runs is stopped with it.
    let mut proof =
        Program::start(&mut proof, Stdio::null()).context("failed to run `recode proof`")?;
    if !parts.run(proof.wait()).await??.success() {
        bail!("post-repair `recode proof` verification failed; nothing was committed");
    }

    if how.push {
        publish(&mut parts, root, run_id).await?;
    }
    Ok(())
}

/// Commits the repair and pushes it. Once the end was asked for, the step that runs is the last one.
async fn publish(parts: &mut Parts, root: PathBuf, run_id: u64) -> Result<()> {
    let message = format!("fix(ci): repair GitHub Actions run #{run_id} [recode-autofix:{run_id}]");
    let place = root.clone();
    let staged = tokio::task::spawn_blocking(move || stage_repair(&place));
    let Some(top) = parts.run(staged).await??? else {
        println!("No working-tree changes to commit.");
        return Ok(());
    };
    // Its hooks can have something to say, and a key can ask for its passphrase.
    let mut commit = tokio::process::Command::from(checkout::git_command());
    commit.args(["commit", "-m", &message]).current_dir(&top);
    if !parts.run_here(&mut commit).await?.success() {
        bail!("`git commit` failed");
    }
    let push = tokio::task::spawn_blocking(move || push_repair(&root));
    parts.run(push).await???;
    println!("Pushed verified CI repair commit: {message}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::Coded;

    /// What [`publish`] does before it pushes. `false` when there is nothing to commit.
    fn commit_repair(root: &Path, message: &str) -> Result<bool> {
        let Some(top) = stage_repair(root)? else {
            return Ok(false);
        };
        checkout::git(&top, &["commit", "-m", message]).map_err(anyhow::Error::msg)?;
        Ok(true)
    }

    #[test]
    fn a_repair_with_a_key_in_it_is_not_pushed() {
        let top = tempfile::tempdir().unwrap();
        let (root, bare) = (top.path().join("work"), top.path().join("origin.git"));
        let git = |folder: &Path, args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            let command = Command::new("git")
                .current_dir(folder)
                .args(who)
                .args(args)
                .output();
            let output = command.unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "git {args:?}: {error}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        let commit = |name: &str, text: &str| {
            std::fs::write(root.join(name), text).unwrap();
            git(&root, &["add", "-A"]);
            git(&root, &["commit", "-q", "--no-gpg-sign", "-m", "repair"]);
        };
        git(top.path(), &["init", "-q", "-b", "main", "work"]);
        git(top.path(), &["init", "-q", "--bare", "origin.git"]);
        git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
        commit("app.js", "start()\n");
        push_repair(&root).unwrap();
        let pushed = git(&root, &["rev-parse", "HEAD"]);
        assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), pushed);

        let key = format!("sk-ant-api03-{}", "A".repeat(48));
        git(&root, &["switch", "-q", "-c", &key]);
        let error = push_repair(&root).unwrap_err();
        assert!(!error.to_string().contains(&key), "{error}");
        assert!(!git(&bare, &["for-each-ref"]).contains(&key));
        git(&root, &["switch", "-q", "main"]);

        commit("app.js", &format!("start('{key}')\n"));
        let error = push_repair(&root).unwrap_err();
        let refused = error.downcast_ref::<outgoing::OutgoingError>().unwrap();
        assert_eq!(refused.code(), "outgoing_credential", "{error}");
        assert!(!error.to_string().contains(&key), "{error}");
        assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), pushed);
    }

    #[test]
    fn a_repair_in_a_repository_of_its_own_is_not_committed_as_a_link() {
        let top = tempfile::tempdir().unwrap();
        let git = |folder: &Path, args: &[&str]| {
            let mut command = Command::new("git");
            let done = command.args(args).current_dir(folder).output().unwrap();
            assert!(done.status.success(), "git {args:?}");
            String::from_utf8(done.stdout).unwrap()
        };
        git(top.path(), &["init", "-q", "-b", "main"]);
        git(top.path(), &["config", "user.name", "t"]);
        git(top.path(), &["config", "user.email", "t@example.invalid"]);
        std::fs::write(top.path().join("app.js"), "start()\n").unwrap();
        commit_repair(top.path(), "repair").unwrap();

        std::fs::create_dir(top.path().join("lib")).unwrap();
        git(&top.path().join("lib"), &["init", "-q"]);
        std::fs::write(top.path().join("lib/fix.js"), "fix()\n").unwrap();
        // Without a commit in it Git would refuse it by itself. With one it takes a link to it for the work.
        git(&top.path().join("lib"), &["add", "-A"]);
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        git(
            &top.path().join("lib"),
            &[&who[..], &["commit", "-q", "-m", "fix"]].concat(),
        );
        let error = commit_repair(top.path(), "again").unwrap_err();
        assert!(format!("{error:#}").contains("lib"), "{error:#}");
        assert_eq!(git(top.path(), &["log", "--format=%s"]), "repair\n");

        // A link that was committed long ago, and Recodeing's own worktrees, are no reason to stop.
        git(top.path(), &["add", "lib"]);
        git(top.path(), &["commit", "-q", "-m", "a link"]);
        std::fs::write(top.path().join("lib/fix.js"), "more()\n").unwrap();
        let thread = ".recode/worktrees/one";
        git(top.path(), &["worktree", "add", "-q", "-b", "one", thread]);
        std::fs::create_dir(top.path().join("web")).unwrap();
        assert!(!commit_repair(&top.path().join("web"), "nothing").unwrap());
        std::fs::write(top.path().join("app.js"), "start(1)\n").unwrap();
        assert!(commit_repair(&top.path().join("web"), "all").unwrap());
        let changed = ["show", "--format=%s", "--name-only"];
        assert_eq!(git(top.path(), &changed), "all\n\napp.js\n");
        assert!(top.path().join(thread).join("app.js").exists());
    }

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
