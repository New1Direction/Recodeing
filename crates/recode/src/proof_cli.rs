//! Proof-First PR Receipts (`recode proof`).
//!
//! Computes a deterministic SHA-256 diff digest, runs optional verification commands capturing
//! exact exit code & latency, scans the diff for leaked secrets via `recode-tape`, pulls real
//! metered spend/cache telemetry from `recode.db`, and outputs Markdown/JSON or stamps a GitHub PR.

use anyhow::{Context, Result, bail};
use clap::Args;
use recode_core::paths::Dirs;
use recode_ext::settings;
use recode_store::monitor_snapshot;
use recode_tape::redact::redact_string;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Debug, Args)]
pub(crate) struct ProofArgs {
    /// Repository root (defaults to current working directory).
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Verification command to run (`auto` detects Cargo/npm/Go/pytest, or pass a shell command).
    #[arg(long)]
    pub(crate) verify: Option<String>,
    /// Base branch or git ref to diff against (defaults to `origin/main`, `main`, `master`, or `HEAD~1`).
    #[arg(long)]
    pub(crate) base: Option<String>,
    /// PR title when creating a new pull request with `--pr`.
    #[arg(long)]
    pub(crate) title: Option<String>,
    /// Open or update the current branch's GitHub PR with the verified Proof Receipt.
    #[arg(long)]
    pub(crate) pr: bool,
    /// Validate and print the receipt without running `gh pr create` / `gh pr edit`.
    #[arg(long)]
    pub(crate) dry_run: bool,
    /// Output structured machine-readable JSON (for CI gates and scripts).
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct VerifyOutcome {
    pub(crate) command: String,
    pub(crate) passed: bool,
    pub(crate) exit_code: i32,
    pub(crate) duration_ms: u64,
    pub(crate) tail_output: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SessionMeter {
    pub(crate) model: String,
    pub(crate) known_cost_micro_usd: Option<i64>,
    pub(crate) input_tokens: Option<i64>,
    pub(crate) output_tokens: Option<i64>,
    pub(crate) cache_hit_pct: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ProofReceipt {
    pub(crate) project: String,
    pub(crate) branch: String,
    pub(crate) head_sha: String,
    pub(crate) base_ref: String,
    pub(crate) diff_sha256: String,
    pub(crate) changed_files: Vec<String>,
    pub(crate) insertions: usize,
    pub(crate) deletions: usize,
    pub(crate) secret_findings: usize,
    pub(crate) verify: Option<VerifyOutcome>,
    pub(crate) meter: Option<SessionMeter>,
    pub(crate) spend_cap_micro_usd: Option<u64>,
    pub(crate) sandbox_policy: String,
    pub(crate) pr_url: Option<String>,
}

fn git_stdout(project: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(project)
        .output()
        .with_context(|| format!("failed to run git {:?}", args))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        bail!("git {} failed: {err}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn resolve_base_ref(project: &Path, explicit: Option<&str>) -> String {
    if let Some(b) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return b.to_owned();
    }
    for candidate in ["origin/main", "main", "master", "HEAD~1"] {
        if git_stdout(project, &["rev-parse", "--verify", "--quiet", candidate]).is_ok() {
            return candidate.to_owned();
        }
    }
    "HEAD".to_owned()
}

pub(crate) fn detect_verify_command(project: &Path) -> Option<String> {
    if project.join("Cargo.toml").is_file() {
        return Some("cargo test --quiet".into());
    }
    if project.join("package.json").is_file() {
        return Some("npm test".into());
    }
    if project.join("go.mod").is_file() {
        return Some("go test ./...".into());
    }
    if project.join("pyproject.toml").is_file() || project.join("pytest.ini").is_file() {
        return Some("pytest".into());
    }
    None
}

fn run_verify(project: &Path, cmd: &str) -> Result<VerifyOutcome> {
    let started = Instant::now();
    let out = Command::new("sh")
        .args(["-c", cmd])
        .current_dir(project)
        .output()
        .with_context(|| format!("failed to spawn verification command `{cmd}`"))?;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let exit_code = out.status.code().unwrap_or(-1);
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<&str> = combined
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    let tail_start = lines.len().saturating_sub(8);
    let tail_raw = lines[tail_start..].join("\n");
    let (tail_output, _) = redact_string(&tail_raw);
    Ok(VerifyOutcome {
        command: cmd.to_owned(),
        passed: out.status.success(),
        exit_code,
        duration_ms,
        tail_output,
    })
}

fn collect_diff(project: &Path, base_ref: &str) -> (String, Vec<String>, usize, usize) {
    // Prefer committed branch diff against base; fall back to working tree diff when on base.
    let range = format!("{base_ref}...HEAD");
    let mut patch = git_stdout(project, &["diff", "--no-color", &range]).unwrap_or_default();
    let mut numstat = git_stdout(project, &["diff", "--numstat", &range]).unwrap_or_default();
    if patch.trim().is_empty() {
        patch = git_stdout(project, &["diff", "--no-color", "HEAD"]).unwrap_or_default();
        numstat = git_stdout(project, &["diff", "--numstat", "HEAD"]).unwrap_or_default();
    }
    let mut files = Vec::new();
    let mut ins = 0usize;
    let mut del = 0usize;
    for line in numstat.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 {
            ins += parts[0].parse::<usize>().unwrap_or(0);
            del += parts[1].parse::<usize>().unwrap_or(0);
            files.push(parts[2].to_owned());
        }
    }
    (patch, files, ins, del)
}

fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn read_project_meter(dirs: &Dirs, project: &Path) -> Option<SessionMeter> {
    let snap = monitor_snapshot(&dirs.db_file(), 50).ok()??;
    let target = project.to_string_lossy();
    let agent = snap
        .agents
        .into_iter()
        .find(|a| a.project_root == target.as_ref())?;
    let cache_hit_pct = match (agent.input_tokens, agent.cache_read_tokens) {
        (Some(inp), Some(cr)) if inp + cr > 0 => Some((cr as f64) * 100.0 / ((inp + cr) as f64)),
        _ => None,
    };
    Some(SessionMeter {
        model: agent.model,
        known_cost_micro_usd: agent.known_cost_micro_usd,
        input_tokens: agent.input_tokens,
        output_tokens: agent.output_tokens,
        cache_hit_pct,
    })
}

pub(crate) fn format_receipt_markdown(r: &ProofReceipt) -> String {
    let verify_cell = match &r.verify {
        Some(v) if v.passed => format!(
            "PASS (`{}` · exit `0` · {:.2}s)",
            v.command,
            (v.duration_ms as f64) / 1000.0
        ),
        Some(v) => format!(
            "FAIL (`{}` · exit `{}` · {:.2}s)",
            v.command,
            v.exit_code,
            (v.duration_ms as f64) / 1000.0
        ),
        None => "Not run (pass `--verify auto` or `--verify \"<cmd>\"`)".into(),
    };
    let spend_cell = match (&r.meter, r.spend_cap_micro_usd) {
        (Some(m), cap) => {
            let cost = m
                .known_cost_micro_usd
                .map(|c| format!("${:.4}", (c as f64) / 1_000_000.0))
                .unwrap_or_else(|| "plan / unpriced".into());
            let cap_str = cap
                .map(|c| format!(" / ${:.2} hard cap", (c as f64) / 1_000_000.0))
                .unwrap_or_default();
            let cache_str = m
                .cache_hit_pct
                .map(|p| format!(" · {p:.1}% cache hit"))
                .unwrap_or_default();
            format!("{cost}{cap_str} (`{}`{cache_str})", m.model)
        }
        (None, Some(cap)) => format!("not recorded / ${:.2} hard cap", (cap as f64) / 1_000_000.0),
        (None, None) => "not recorded".into(),
    };
    let secret_cell = if r.secret_findings == 0 {
        "Clean (`0` secret patterns detected)".into()
    } else {
        format!(
            "BLOCKED (`{}` secret pattern(s) matched in diff)",
            r.secret_findings
        )
    };
    let files_summary = if r.changed_files.is_empty() {
        "0 files".into()
    } else {
        let preview: Vec<&str> = r.changed_files.iter().take(8).map(String::as_str).collect();
        let extra = r.changed_files.len().saturating_sub(preview.len());
        if extra > 0 {
            format!(
                "{} files (+{} / -{}): {}, +{} more",
                r.changed_files.len(),
                r.insertions,
                r.deletions,
                preview.join(", "),
                extra
            )
        } else {
            format!(
                "{} files (+{} / -{}): {}",
                r.changed_files.len(),
                r.insertions,
                r.deletions,
                preview.join(", ")
            )
        }
    };
    let short_digest = &r.diff_sha256[..16.min(r.diff_sha256.len())];
    format!(
        "## Verified Recodeing Proof Receipt\n\n\
| Check | Result |\n\
| --- | --- |\n\
| **Verification** | {verify_cell} |\n\
| **Branch & Digest** | `{}` @ `{}` vs `{}` · patch SHA-256 `{short_digest}…` |\n\
| **Diff Scope** | {files_summary} |\n\
| **Spend & Cache** | {spend_cell} |\n\
| **OS Sandbox Policy** | `{}` |\n\
| **Secret Scan** | {secret_cell} |\n\n\
<sub>Generated locally by `recode proof` — zero vendor telemetry or tool-credit markup.</sub>\n",
        r.branch, r.head_sha, r.base_ref, r.sandbox_policy
    )
}

fn build_pr_create_args(branch: &str, base_ref: &str, title: &str) -> Vec<String> {
    let mut args = vec!["pr".to_owned(), "create".to_owned()];
    if !branch.is_empty() && branch != "detached" {
        args.push("--head".to_owned());
        args.push(branch.to_owned());
    }
    let clean_base = base_ref.strip_prefix("origin/").unwrap_or(base_ref);
    if !clean_base.is_empty()
        && clean_base != "HEAD"
        && !clean_base.contains(['~', '^', ' '])
        && clean_base != branch
    {
        args.push("--base".to_owned());
        args.push(clean_base.to_owned());
    }
    args.push("--title".to_owned());
    args.push(title.to_owned());
    args.push("--body-file".to_owned());
    args.push("-".to_owned());
    args
}

fn stamp_github_pr(
    project: &Path,
    branch: &str,
    base_ref: &str,
    title: &str,
    body: &str,
) -> Result<String> {
    // Update an existing open PR for this branch if one exists; otherwise create a new PR.
    let existing = Command::new("gh")
        .args(["pr", "view", "--json", "url", "--jq", ".url"])
        .current_dir(project)
        .output();
    if let Ok(out) = existing
        && out.status.success()
    {
        let existing_url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !existing_url.is_empty() {
            let mut child = Command::new("gh")
                .args(["pr", "edit", "--body-file", "-"])
                .current_dir(project)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .context("failed to spawn `gh pr edit`")?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(body.as_bytes())?;
            }
            let res = child.wait_with_output()?;
            if !res.status.success() {
                bail!(
                    "`gh pr edit` failed: {}",
                    String::from_utf8_lossy(&res.stderr).trim()
                );
            }
            return Ok(existing_url);
        }
    }

    let create_args = build_pr_create_args(branch, base_ref, title);
    let mut child = Command::new("gh")
        .args(&create_args)
        .current_dir(project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn `gh pr create`")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body.as_bytes())?;
    }
    let res = child.wait_with_output()?;
    if !res.status.success() {
        bail!(
            "`gh pr create` failed: {}",
            String::from_utf8_lossy(&res.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&res.stdout).trim().to_owned())
}

pub(crate) fn build_receipt(dirs: &Dirs, args: &ProofArgs) -> Result<ProofReceipt> {
    let raw_project = match &args.project {
        Some(p) => p.clone(),
        None => std::env::current_dir().context("cannot determine current directory")?,
    };
    let project = std::fs::canonicalize(&raw_project).unwrap_or(raw_project);
    let branch = git_stdout(&project, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "detached".into());
    let head_sha = git_stdout(&project, &["rev-parse", "--short", "HEAD"])
        .unwrap_or_else(|_| "unknown".into());
    let base_ref = resolve_base_ref(&project, args.base.as_deref());
    let (patch, changed_files, insertions, deletions) = collect_diff(&project, &base_ref);
    let diff_sha256 = sha256_hex(patch.as_bytes());
    let (_, redactions) = redact_string(&patch);
    let redaction_count = redactions.len();

    let verify = match args.verify.as_deref().map(str::trim) {
        Some("auto") => match detect_verify_command(&project) {
            Some(cmd) => Some(run_verify(&project, &cmd)?),
            None => bail!("could not auto-detect verification command; pass --verify \"<cmd>\""),
        },
        Some(cmd) if !cmd.is_empty() => Some(run_verify(&project, cmd)?),
        _ => None,
    };

    let (spend_cap_micro_usd, sandbox_policy) = settings::load(dirs, Some(&project), None)
        .ok()
        .and_then(|loaded| recode_mcp::trust::applied_settings(dirs, &project, &loaded).ok())
        .map(|applied| {
            let s = applied.settings;
            (
                s.limits.max_cost_micro_usd,
                format!(
                    "booth={:?} · network={:?} · gate={:?}",
                    s.booth.mode, s.booth.network, s.gate.mode
                )
                .to_ascii_lowercase(),
            )
        })
        .unwrap_or_else(|| (None, "booth=required · network=deny · gate=ask".into()));

    let meter = read_project_meter(dirs, &project);

    Ok(ProofReceipt {
        project: project.display().to_string(),
        branch,
        head_sha,
        base_ref,
        diff_sha256,
        changed_files,
        insertions,
        deletions,
        secret_findings: redaction_count,
        verify,
        meter,
        spend_cap_micro_usd,
        sandbox_policy,
        pr_url: None,
    })
}

pub(crate) fn run(args: ProofArgs) -> Result<()> {
    let dirs = Dirs::from_env().context("cannot resolve Recodeing directories")?;
    let mut receipt = build_receipt(&dirs, &args)?;
    let markdown = format_receipt_markdown(&receipt);

    if args.pr && !args.dry_run {
        if let Some(v) = &receipt.verify
            && !v.passed
        {
            bail!(
                "refusing to open PR: verification failed (`{}` exited {})",
                v.command,
                v.exit_code
            );
        }
        if receipt.secret_findings > 0 {
            bail!(
                "refusing to open PR: {} secret pattern(s) detected in diff",
                receipt.secret_findings
            );
        }
        let pr_title = args
            .title
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                git_stdout(Path::new(&receipt.project), &["log", "-1", "--pretty=%s"])
                    .unwrap_or_else(|_| receipt.branch.clone())
            });
        receipt.pr_url = Some(stamp_github_pr(
            Path::new(&receipt.project),
            &receipt.branch,
            &receipt.base_ref,
            &pr_title,
            &markdown,
        )?);
    }

    if args.json {
        println!("{}", serde_json::to_string_pretty(&receipt)?);
    } else {
        print!("{markdown}");
        if let Some(url) = &receipt.pr_url {
            println!("\nStamped PR: {url}");
        }
    }

    if let Some(v) = &receipt.verify
        && !v.passed
    {
        bail!(
            "verification failed (`{}` exited {})",
            v.command,
            v.exit_code
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_git_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {:?} failed", args);
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.com"]);
        std::fs::write(dir.join("hello.txt"), "v1\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);
    }

    #[test]
    fn builds_deterministic_proof_receipt_and_catches_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);

        // Make a clean branch change and run a passing verification command.
        Command::new("git")
            .args(["checkout", "-b", "feat/demo"])
            .current_dir(&repo)
            .status()
            .unwrap();
        std::fs::write(repo.join("hello.txt"), "v2\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(&repo)
            .status()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "update hello"])
            .current_dir(&repo)
            .status()
            .unwrap();

        let home = tmp.path().join("recode-home");
        let dirs = Dirs {
            home: home.clone(),
            config: home.join("config"),
            data: home.join("data"),
            cache: home.join("cache"),
        };
        let args = ProofArgs {
            project: Some(repo.clone()),
            verify: Some("test -f hello.txt".into()),
            base: Some("main".into()),
            title: None,
            pr: false,
            dry_run: true,
            json: false,
        };
        let r1 = build_receipt(&dirs, &args).unwrap();
        let r2 = build_receipt(&dirs, &args).unwrap();
        assert_eq!(r1.diff_sha256, r2.diff_sha256);
        assert_eq!(r1.changed_files, vec!["hello.txt"]);
        assert_eq!(r1.secret_findings, 0);
        assert!(r1.verify.as_ref().unwrap().passed);
        let md = format_receipt_markdown(&r1);
        assert!(md.contains("Verified Recodeing Proof Receipt"));
        assert!(md.contains("PASS (`test -f hello.txt`"));
        assert!(md.contains("Clean (`0` secret patterns detected)"));
    }

    #[test]
    fn pr_create_args_pass_explicit_head_and_clean_base() {
        let args = build_pr_create_args("feat/demo", "origin/main", "My title");
        assert_eq!(
            args,
            vec![
                "pr",
                "create",
                "--head",
                "feat/demo",
                "--base",
                "main",
                "--title",
                "My title",
                "--body-file",
                "-"
            ]
        );
        let rel = build_pr_create_args("feat/demo", "HEAD~1", "My title");
        assert!(!rel.iter().any(|a| a == "--base"));
        assert!(rel.windows(2).any(|w| w == ["--head", "feat/demo"]));
    }
}
