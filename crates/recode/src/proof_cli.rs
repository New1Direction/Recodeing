//! Proof-First PR Receipts (`recode proof`).
//!
//! Computes a deterministic SHA-256 diff digest, runs optional verification commands capturing
//! exact exit code & latency, scans the diff for leaked secrets via `recode-tape`, pulls real
//! metered spend/cache telemetry from `recode.db`, and outputs Markdown/JSON or stamps a GitHub PR.
//!
//! The scan is of the diff alone: a key that one commit added and a later one removed is not in it. The check
//! before a push looks at every commit.

use crate::permissions;
use anyhow::{Context, Result, bail};
use clap::Args;
use recode_core::dollars::{Digits, dollars};
use recode_core::paths::Dirs;
use recode_ext::settings;
use recode_store::monitor_snapshot;
use recode_tape::checkout::{command_with_git, git_command, is_in_repository};
use recode_tape::outgoing::{check_texts, credentials, text_of};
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
    /// `None` when there was no change to look at.
    pub(crate) secret_findings: Option<usize>,
    pub(crate) verify: Option<VerifyOutcome>,
    pub(crate) meter: Option<SessionMeter>,
    pub(crate) spend_cap_micro_usd: Option<u64>,
    pub(crate) sandbox_policy: String,
    pub(crate) pr_url: Option<String>,
}

fn git_stdout(project: &Path, args: &[&str]) -> Result<String> {
    let out = git_output(project, args)?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// Not `checkout::git`: a diff need not be UTF-8, and the half of one that Git printed is not why it failed.
fn git_output(project: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git_command()
        .args(args)
        .current_dir(project)
        .output()
        .with_context(|| format!("failed to run git {:?}", args))?;
    if !out.status.success() {
        let said = redact_string(String::from_utf8_lossy(&out.stderr).trim()).0;
        bail!("git {} failed: {said}", args.join(" "));
    }
    Ok(out.stdout)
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

/// What a receipt is about.
struct Diff {
    patch: String,
    files: Vec<String>,
    insertions: usize,
    deletions: usize,
    /// `None` when there is no change to look at.
    secret_findings: Option<usize>,
}

/// The committed branch against `base_ref`, or the working tree when the branch has nothing of its own. A diff
/// that Git cannot make is an error: nothing could be said about what is in it.
fn collect_diff(project: &Path, base_ref: &str) -> Result<Diff> {
    let diff = |form: &[&str], of: &str| {
        // Without the programs that settings and `.gitattributes` can name to show something else.
        let plain = ["diff", "--no-color", "--no-ext-diff", "--no-textconv"];
        git_output(project, &[&plain[..], form, &[of, "--"]].concat())
    };
    let range = format!("{base_ref}...HEAD");
    let mut of = range.as_str();
    let mut patch = diff(&[], of)?;
    if patch.is_empty() {
        of = "HEAD";
        patch = diff(&[], of)?;
    }
    let numstat = diff(&["--numstat"], of)?;
    let numstat = String::from_utf8_lossy(&numstat);
    // As text, so that a file which Git or `.gitattributes` calls binary is looked at too.
    let looked_at = diff(&["--text"], of)?;
    let looked_at = text_of(&looked_at);
    let found = redact_string(&looked_at).1.len();
    let found = found.max(credentials(&looked_at));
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
    Ok(Diff {
        secret_findings: (!patch.is_empty()).then_some(found),
        patch: String::from_utf8_lossy(&patch).trim().to_owned(),
        files,
        insertions: ins,
        deletions: del,
    })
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
                .and_then(|cost| u64::try_from(cost).ok())
                .map(|cost| dollars(cost, Digits::Four))
                .unwrap_or_else(|| "plan / unpriced".into());
            let cap_str = cap
                .map(|cap| format!(" / {} hard cap", dollars(cap, Digits::Exact)))
                .unwrap_or_default();
            let cache_str = m
                .cache_hit_pct
                .map(|p| format!(" · {p:.1}% cache hit"))
                .unwrap_or_default();
            format!("{cost}{cap_str} (`{}`{cache_str})", m.model)
        }
        (None, Some(cap)) => format!("not recorded / {} hard cap", dollars(cap, Digits::Exact)),
        (None, None) => "not recorded".into(),
    };
    let secret_cell = match r.secret_findings {
        None => "Not run (there is no change to look at)".into(),
        Some(0) => "Clean (`0` secret patterns detected)".into(),
        Some(found) => format!("BLOCKED (`{found}` secret pattern(s) matched in diff)"),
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
    check_texts(&[
        ("the title of the pull request", title),
        ("the text of the pull request", body),
    ])?;
    // Update an existing open PR for this branch if one exists; otherwise create a new PR.
    let existing = command_with_git("gh")
        .args(["pr", "view", "--json", "url", "--jq", ".url"])
        .current_dir(project)
        .output();
    if let Ok(out) = existing
        && out.status.success()
    {
        let existing_url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !existing_url.is_empty() {
            let mut child = command_with_git("gh")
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
    let mut child = command_with_git("gh")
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
    if !is_in_repository(&project) {
        bail!(
            "a receipt is of the commits for a pull request, and {} has none",
            project.display()
        );
    }
    let branch = git_stdout(&project, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "detached".into());
    let head_sha = git_stdout(&project, &["rev-parse", "--short", "HEAD"])
        .unwrap_or_else(|_| "unknown".into());
    let base_ref = resolve_base_ref(&project, args.base.as_deref());
    let diff = collect_diff(&project, &base_ref)?;
    let diff_sha256 = sha256_hex(diff.patch.as_bytes());

    let verify = match args.verify.as_deref().map(str::trim) {
        Some("auto") => match detect_verify_command(&project) {
            Some(cmd) => Some(run_verify(&project, &cmd)?),
            None => bail!("could not auto-detect verification command; pass --verify \"<cmd>\""),
        },
        Some(cmd) if !cmd.is_empty() => Some(run_verify(&project, cmd)?),
        _ => None,
    };

    let (spend_cap_micro_usd, sandbox_policy) = policy_in_force(dirs, &project)
        .unwrap_or_else(|_| (None, "unknown (the settings could not be read)".into()));

    let meter = read_project_meter(dirs, &project);

    Ok(ProofReceipt {
        project: project.display().to_string(),
        branch,
        head_sha,
        base_ref,
        diff_sha256,
        changed_files: diff.files,
        insertions: diff.insertions,
        deletions: diff.deletions,
        secret_findings: diff.secret_findings,
        verify,
        meter,
        spend_cap_micro_usd,
        sandbox_policy,
        pr_url: None,
    })
}

/// The spending cap and the modes of a run in `project` that passes no flags.
fn policy_in_force(dirs: &Dirs, project: &Path) -> Result<(Option<u64>, String)> {
    let loaded = settings::load(dirs, Some(project), None)?.whole()?;
    let applied = recode_mcp::trust::applied_settings(dirs, project, &loaded)?.settings;
    let modes = permissions::without_flags(&loaded, &applied)?;
    let policy = format!(
        "booth={} · network={} · gate={}",
        modes.booth.label(),
        permissions::network_label(modes.network),
        modes.gate.label()
    );
    Ok((applied.limits.max_cost_micro_usd, policy))
}

/// Refuse a pull request that the receipt does not speak for.
fn allow_pr(receipt: &ProofReceipt) -> Result<()> {
    if let Some(v) = &receipt.verify
        && !v.passed
    {
        bail!(
            "refusing to open PR: verification failed (`{}` exited {})",
            v.command,
            v.exit_code
        );
    }
    match receipt.secret_findings {
        Some(0) => Ok(()),
        Some(found) => {
            bail!("refusing to open PR: {found} secret pattern(s) detected in diff")
        }
        None => bail!(
            "refusing to open PR: there is no change against `{}` that could be checked for secrets. Say what the branch is compared with: `--base <ref>`",
            receipt.base_ref
        ),
    }
}

pub(crate) fn run(args: ProofArgs) -> Result<()> {
    let dirs = Dirs::from_env().context("cannot resolve Recodeing directories")?;
    let mut receipt = build_receipt(&dirs, &args)?;
    let markdown = format_receipt_markdown(&receipt);

    if args.pr && !args.dry_run {
        allow_pr(&receipt)?;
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
        assert_eq!(r1.secret_findings, Some(0));
        let policy = "booth=required · network=deny · gate=workspace";
        assert_eq!(r1.sandbox_policy, policy, "what a run here would use");
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(dirs.config.join("settings.json"), r#"{"gate": 5}"#).unwrap();
        let unread = build_receipt(&dirs, &args).unwrap().sandbox_policy;
        assert_eq!(unread, "unknown (the settings could not be read)");
        std::fs::remove_file(dirs.config.join("settings.json")).unwrap();
        assert!(r1.verify.as_ref().unwrap().passed);
        let md = format_receipt_markdown(&r1);
        assert!(md.contains("Verified Recodeing Proof Receipt"));
        assert!(md.contains("PASS (`test -f hello.txt`"));
        assert!(md.contains("Clean (`0` secret patterns detected)"));
    }

    /// The receipt of `repo` against `base`, with no verification.
    fn receipt(repo: &Path, base: &str) -> Result<ProofReceipt> {
        let home = repo.join("../recode-home");
        let dirs = Dirs {
            home: home.clone(),
            config: home.join("config"),
            data: home.join("data"),
            cache: home.join("cache"),
        };
        let args = ProofArgs {
            project: Some(repo.to_path_buf()),
            verify: None,
            base: Some(base.into()),
            title: None,
            pr: true,
            dry_run: false,
            json: false,
        };
        build_receipt(&dirs, &args)
    }

    #[test]
    fn a_folder_without_commits_gets_a_plain_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("notes");
        std::fs::create_dir_all(&folder).unwrap();
        let said = receipt(&folder, "main").unwrap_err().to_string();
        assert!(said.contains("notes has none"), "{said}");
        assert!(!said.to_lowercase().contains("git"), "{said}");
    }

    #[test]
    fn a_receipt_is_clean_only_after_a_look_at_a_change() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);

        // Git has no diff to give. That is no clean one.
        let error = receipt(&repo, "no-such-base").unwrap_err().to_string();
        assert!(error.contains("no-such-base...HEAD"), "{error}");

        let nothing = receipt(&repo, "main").unwrap();
        assert_eq!(nothing.secret_findings, None);
        let shown = format_receipt_markdown(&nothing);
        assert!(shown.contains("Not run"), "{shown}");
        assert!(!shown.contains("Clean"), "{shown}");
        let error = allow_pr(&nothing).unwrap_err().to_string();
        assert!(error.contains("no change against `main`"), "{error}");

        std::fs::write(repo.join("hello.txt"), "v2\n").unwrap();
        let clean = receipt(&repo, "main").unwrap();
        assert_eq!(clean.secret_findings, Some(0));
        allow_pr(&clean).unwrap();
    }

    #[test]
    fn a_key_is_found_in_a_file_that_git_shows_in_another_way() {
        let key = format!("start('sk-ant-api03-{}')\n", "A".repeat(48));
        for attributes in ["*.js binary\n", "*.js -diff\n", "*.js diff=hidden\n"] {
            let tmp = tempfile::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            init_git_repo(&repo);
            git_stdout(&repo, &["config", "diff.hidden.textconv", "echo hidden #"]).unwrap();
            std::fs::write(repo.join(".gitattributes"), attributes).unwrap();
            std::fs::write(repo.join("app.js"), &key).unwrap();
            git_stdout(&repo, &["add", "-A"]).unwrap();

            let receipt = receipt(&repo, "main").unwrap();
            assert_eq!(receipt.secret_findings, Some(1), "{attributes}");
            let error = allow_pr(&receipt).unwrap_err().to_string();
            assert!(error.contains("1 secret pattern(s)"), "{error}");
        }
    }

    #[test]
    fn a_login_in_what_git_says_is_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        init_git_repo(tmp.path());
        let alias =
            "!echo no answer from https://someone:not-a-real-one@example.invalid/x >&2; exit 1";
        git_stdout(tmp.path(), &["config", "alias.fail", alias]).unwrap();
        let error = git_stdout(tmp.path(), &["fail"]).unwrap_err().to_string();
        assert!(
            error.starts_with("git fail failed: no answer from https://"),
            "{error}"
        );
        assert!(!error.contains("not-a-real-one"), "{error}");
    }

    #[test]
    fn a_receipt_with_a_key_in_it_does_not_go_to_github() {
        let project = tempfile::tempdir().unwrap();
        let text = format!("Use sk-ant-api03-{}", "A".repeat(48));
        for (title, body, place) in [
            (text.as_str(), "It passed.", "the title of the pull request"),
            ("Work", text.as_str(), "the text of the pull request"),
        ] {
            let error = stamp_github_pr(project.path(), "work", "main", title, body).unwrap_err();
            let error = error.to_string();
            assert!(error.contains("nothing was sent"), "{error}");
            assert!(error.contains(place) && !error.contains("AAAA"), "{error}");
        }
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
