//! Git-backed `~/.config/recode` source-of-truth sync with hard secret checks (`recode config`).

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::paths::Dirs;
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_SCAN_FILE_BYTES: u64 = 1024 * 1024;
const HARDENED_GITIGNORE_RULES: &[&str] = &[
    "*.key",
    "*.pem",
    "*.p12",
    "*.p8",
    ".env",
    ".env.*",
    "*secret*",
    "*token*",
    "*auth*",
    "*.db",
    "*.db-*",
    ".DS_Store",
    "*.bak",
];

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Initialize a Git config repository (`~/.config/recode` by default) with a secret-safe `.gitignore`.
    Init {
        /// Config directory to manage (defaults to your active Recodeing config directory).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Optional Git remote URL to bind as `origin`.
        #[arg(long)]
        remote: Option<String>,
    },
    /// Show repository sync state, changed files, and secret-hygiene findings.
    Status {
        /// Config directory to inspect.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pull updates from `origin` (`git pull --rebase --autostash`).
    Pull {
        /// Config directory to update.
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Verify no secrets are present, commit config changes, and push to `origin`.
    Push {
        /// Config directory to commit and push.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Commit message when local changes are present.
        #[arg(short = 'm', long)]
        message: Option<String>,
        /// Scan for secrets and show pending files without committing or pushing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SecretBlock {
    pub(crate) path: String,
    pub(crate) reason: String,
    pub(crate) kinds: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ConfigStatus {
    pub(crate) dir: String,
    pub(crate) initialized: bool,
    pub(crate) branch: Option<String>,
    pub(crate) remote: Option<String>,
    pub(crate) ahead: Option<u64>,
    pub(crate) behind: Option<u64>,
    pub(crate) changed_files: Vec<String>,
    pub(crate) secret_findings: Vec<SecretBlock>,
}

fn resolve_config_dir(dir: Option<PathBuf>) -> Result<PathBuf> {
    match dir {
        Some(path) => Ok(path),
        None => Ok(Dirs::from_env()
            .context("cannot resolve Recodeing config directory")?
            .config),
    }
}

fn run_git(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .with_context(|| format!("failed to invoke git {:?} in {}", args, dir.display()))
}

fn run_git_checked(dir: &Path, args: &[&str]) -> Result<String> {
    let out = run_git(dir, args)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        bail!("git {} failed: {}", args.join(" "), detail);
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn ensure_hardened_gitignore(dir: &Path) -> Result<()> {
    let path = dir.join(".gitignore");
    let existing = if path.is_file() {
        std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?
    } else {
        String::new()
    };
    let present: BTreeSet<&str> = existing.lines().map(str::trim).collect();
    let mut additions = Vec::new();
    for rule in HARDENED_GITIGNORE_RULES {
        if !present.contains(*rule) {
            additions.push(*rule);
        }
    }
    if additions.is_empty() {
        return Ok(());
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if updated.is_empty() {
        updated.push_str("# Recodeing config sync ignore rules (keep credentials out of Git)\n");
    }
    for rule in additions {
        updated.push_str(rule);
        updated.push('\n');
    }
    std::fs::write(&path, updated).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn redact_remote(raw: &str) -> String {
    let scrubbed = if let Ok(mut parsed) = url::Url::parse(raw)
        && (!parsed.username().is_empty() || parsed.password().is_some())
    {
        let _ = parsed.set_username("REDACTED");
        let _ = parsed.set_password(None);
        parsed.to_string()
    } else {
        raw.to_string()
    };
    recode_tape::redact::redact_string(&scrubbed).0
}

fn is_forbidden_filename(rel: &str) -> bool {
    let lower_path = rel.to_ascii_lowercase();
    let name = Path::new(&lower_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower_path);

    if name == ".env" || name.starts_with(".env.") {
        return true;
    }
    if [".key", ".pem", ".p12", ".p8"]
        .iter()
        .any(|ext| name.ends_with(ext))
    {
        return true;
    }
    if name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || (name.contains("auth") && name.ends_with(".json"))
        || name.contains("secret")
        || name.contains("token")
    {
        return true;
    }
    false
}

/// Inspect all tracked and non-ignored files in `dir` for forbidden filenames or secret patterns.
pub(crate) fn scan_config_dir_for_secrets(dir: &Path) -> Result<Vec<SecretBlock>> {
    if !dir.join(".git").exists() {
        return Ok(Vec::new());
    }
    let out = run_git(
        dir,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    if !out.status.success() {
        return Ok(Vec::new());
    }

    let mut blocks = Vec::new();
    for raw_rel in out.stdout.split(|&b| b == 0) {
        if raw_rel.is_empty() {
            continue;
        }
        let rel = String::from_utf8_lossy(raw_rel).into_owned();
        if is_forbidden_filename(&rel) {
            blocks.push(SecretBlock {
                path: rel,
                reason: "forbidden credential or key filename".to_string(),
                kinds: vec!["filename".to_string()],
            });
            continue;
        }
        let full = dir.join(&rel);
        let Ok(md) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if md.file_type().is_symlink() || !md.is_file() || md.len() > MAX_SCAN_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&full) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let (_redacted, findings) = recode_tape::redact::redact_string(&text);
        if !findings.is_empty() {
            let mut kinds: Vec<String> = findings.into_iter().map(str::to_string).collect();
            kinds.sort();
            kinds.dedup();
            blocks.push(SecretBlock {
                path: rel,
                reason: "file content matches secret pattern".to_string(),
                kinds,
            });
        }
    }

    blocks.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(blocks)
}

pub(crate) fn collect_status(dir: &Path) -> Result<ConfigStatus> {
    let dir_str = dir.display().to_string();
    if !dir.join(".git").exists() {
        return Ok(ConfigStatus {
            dir: dir_str,
            initialized: false,
            branch: None,
            remote: None,
            ahead: None,
            behind: None,
            changed_files: Vec::new(),
            secret_findings: Vec::new(),
        });
    }

    let branch = run_git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|b| !b.is_empty() && b != "HEAD");

    let remote = run_git(dir, &["remote", "get-url", "origin"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| redact_remote(String::from_utf8_lossy(&o.stdout).trim()))
        .filter(|r| !r.is_empty());

    let (ahead, behind) = run_git(dir, &["rev-list", "--left-right", "--count", "@{u}...HEAD"])
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            let mut parts = text.split_whitespace();
            let b = parts.next()?.parse::<u64>().ok()?;
            let a = parts.next()?.parse::<u64>().ok()?;
            Some((Some(a), Some(b)))
        })
        .unwrap_or((None, None));

    let changed_files = run_git(dir, &["status", "--porcelain"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let secret_findings = scan_config_dir_for_secrets(dir)?;

    Ok(ConfigStatus {
        dir: dir_str,
        initialized: true,
        branch,
        remote,
        ahead,
        behind,
        changed_files,
        secret_findings,
    })
}

pub(crate) fn init_config_repo(dir: &Path, remote: Option<&str>) -> Result<ConfigStatus> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    if !dir.join(".git").exists() {
        run_git_checked(dir, &["init"])?;
    }
    ensure_hardened_gitignore(dir)?;
    if let Some(url) = remote.map(str::trim).filter(|u| !u.is_empty()) {
        if url.starts_with('-') {
            bail!("remote URL cannot start with `-`");
        }
        let has_origin =
            run_git(dir, &["remote", "get-url", "origin"]).is_ok_and(|o| o.status.success());
        if has_origin {
            run_git_checked(dir, &["remote", "set-url", "origin", url])?;
        } else {
            run_git_checked(dir, &["remote", "add", "origin", url])?;
        }
    }
    collect_status(dir)
}

fn resolve_remote_default_branch(dir: &Path) -> Result<String> {
    if let Ok(out) = run_git(dir, &["ls-remote", "--symref", "origin", "HEAD"])
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("ref: refs/heads/")
                && let Some(branch) = rest.strip_suffix("\tHEAD")
            {
                let branch = branch.trim();
                if !branch.is_empty()
                    && run_git(
                        dir,
                        &[
                            "rev-parse",
                            "--verify",
                            &format!("refs/remotes/origin/{branch}"),
                        ],
                    )
                    .is_ok_and(|o| o.status.success())
                {
                    return Ok(branch.to_string());
                }
            }
        }
    }

    for candidate in ["main", "master"] {
        if run_git(
            dir,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/remotes/origin/{candidate}"),
            ],
        )
        .is_ok_and(|o| o.status.success())
        {
            return Ok(candidate.to_string());
        }
    }

    if let Ok(out) = run_git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/remotes/origin",
        ],
    ) && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let name = line.trim().strip_prefix("origin/").unwrap_or("");
            if !name.is_empty() && name != "HEAD" {
                return Ok(name.to_string());
            }
        }
    }

    bail!("origin has no branches yet; push from another machine first or run `recode config push`")
}

pub(crate) fn pull_config_repo(dir: &Path) -> Result<ConfigStatus> {
    if !dir.join(".git").exists() {
        bail!(
            "{} is not initialized as a config git repo; run `recode config init` first",
            dir.display()
        );
    }
    let has_origin =
        run_git(dir, &["remote", "get-url", "origin"]).is_ok_and(|o| o.status.success());
    if !has_origin {
        bail!(
            "no `origin` remote is configured in {}; run `recode config init --remote <URL>`",
            dir.display()
        );
    }

    let has_head =
        run_git(dir, &["rev-parse", "--verify", "HEAD"]).is_ok_and(|o| o.status.success());
    if !has_head {
        run_git_checked(dir, &["fetch", "origin"])?;
        let branch = resolve_remote_default_branch(dir)?;
        let remote_ref = format!("origin/{branch}");
        let gitignore_path = dir.join(".gitignore");
        let remote_has_gitignore = run_git(
            dir,
            &["cat-file", "-e", &format!("{remote_ref}:.gitignore")],
        )
        .is_ok_and(|o| o.status.success());
        let local_gitignore_untracked = gitignore_path.is_file()
            && !run_git(dir, &["ls-files", "--error-unmatch", ".gitignore"])
                .is_ok_and(|o| o.status.success());
        let backup = if remote_has_gitignore && local_gitignore_untracked {
            let bytes = std::fs::read(&gitignore_path)
                .with_context(|| format!("cannot read {}", gitignore_path.display()))?;
            std::fs::remove_file(&gitignore_path)
                .with_context(|| format!("cannot remove {}", gitignore_path.display()))?;
            Some(bytes)
        } else {
            None
        };
        if let Err(err) = run_git_checked(dir, &["checkout", "-B", &branch, "--track", &remote_ref])
        {
            if let Some(bytes) = backup {
                let _ = std::fs::write(&gitignore_path, bytes);
            }
            return Err(err);
        }
        ensure_hardened_gitignore(dir)?;
        return collect_status(dir);
    }

    run_git_checked(dir, &["pull", "--rebase", "--autostash"])?;
    ensure_hardened_gitignore(dir)?;
    collect_status(dir)
}

pub(crate) fn push_config_repo(
    dir: &Path,
    message: Option<&str>,
    dry_run: bool,
) -> Result<ConfigStatus> {
    if !dir.join(".git").exists() {
        bail!(
            "{} is not initialized as a config git repo; run `recode config init` first",
            dir.display()
        );
    }

    ensure_hardened_gitignore(dir)?;

    let blocks = scan_config_dir_for_secrets(dir)?;
    if !blocks.is_empty() {
        let mut lines = Vec::with_capacity(blocks.len() + 1);
        lines.push("Refusing to commit/push because possible secrets were detected:".to_string());
        for b in &blocks {
            lines.push(format!(
                "  - {}: {} ({})",
                b.path,
                b.reason,
                b.kinds.join(", ")
            ));
        }
        bail!(lines.join("\n"));
    }

    if dry_run {
        return collect_status(dir);
    }

    run_git_checked(dir, &["add", "-A"])?;
    let has_staged = !run_git(dir, &["diff", "--cached", "--quiet"])?
        .status
        .success();
    if has_staged {
        let msg = message
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or("chore: sync recode config");
        run_git_checked(dir, &["commit", "-m", msg])?;
    }

    let has_origin =
        run_git(dir, &["remote", "get-url", "origin"]).is_ok_and(|o| o.status.success());
    if !has_origin {
        bail!(
            "no `origin` remote is configured in {}; committed locally — add a remote with `recode config init --remote <URL>`",
            dir.display()
        );
    }

    let has_upstream = run_git(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .is_ok_and(|o| o.status.success());
    if has_upstream {
        run_git_checked(dir, &["push"])?;
    } else {
        run_git_checked(dir, &["push", "-u", "origin", "HEAD"])?;
    }

    collect_status(dir)
}

fn print_status_text(st: &ConfigStatus) {
    println!("Config dir:   {}", st.dir);
    println!("Initialized:  {}", st.initialized);
    if let Some(ref branch) = st.branch {
        println!("Branch:       {branch}");
    }
    if let Some(ref remote) = st.remote {
        println!("Remote:       {remote}");
    }
    if let (Some(ahead), Some(behind)) = (st.ahead, st.behind) {
        println!("Sync delta:   +{ahead} ahead, -{behind} behind");
    }
    if st.changed_files.is_empty() {
        println!("Changes:      clean");
    } else {
        println!("Changes:");
        for f in &st.changed_files {
            println!("  {f}");
        }
    }
    if st.secret_findings.is_empty() {
        println!("Secret check: clean");
    } else {
        println!("Secret check: {} issue(s)", st.secret_findings.len());
        for b in &st.secret_findings {
            println!("  {} ({})", b.path, b.kinds.join(", "));
        }
    }
}

pub(crate) fn run(action: Action) -> Result<()> {
    match action {
        Action::Init { dir, remote } => {
            let dir = resolve_config_dir(dir)?;
            let status = init_config_repo(&dir, remote.as_deref())?;
            print_status_text(&status);
            Ok(())
        }
        Action::Status { dir, json } => {
            let dir = resolve_config_dir(dir)?;
            let status = collect_status(&dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print_status_text(&status);
            }
            Ok(())
        }
        Action::Pull { dir } => {
            let dir = resolve_config_dir(dir)?;
            let status = pull_config_repo(&dir)?;
            print_status_text(&status);
            Ok(())
        }
        Action::Push {
            dir,
            message,
            dry_run,
        } => {
            let dir = resolve_config_dir(dir)?;
            let status = push_config_repo(&dir, message.as_deref(), dry_run)?;
            if dry_run {
                println!("[dry-run] secret check passed; no commit or push made.");
            }
            print_status_text(&status);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn set_git_identity(dir: &Path) {
        run_git_checked(dir, &["config", "user.name", "Recode Config"]).unwrap();
        run_git_checked(dir, &["config", "user.email", "config@local"]).unwrap();
    }

    #[test]
    fn config_sync_roundtrips_two_machines_and_blocks_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = tmp.path().join("remote.git");
        fs::create_dir_all(&remote).unwrap();
        run_git_checked(&remote, &["init", "--bare"]).unwrap();

        let machine_a = tmp.path().join("machine-a");
        let st_init = init_config_repo(&machine_a, Some(&remote.display().to_string())).unwrap();
        assert!(st_init.initialized);
        set_git_identity(&machine_a);
        fs::write(
            machine_a.join("settings.json"),
            "{ \"ui\": { \"theme\": \"omarchy\" } }\n",
        )
        .unwrap();

        let st_push = push_config_repo(&machine_a, Some("initial config"), false).unwrap();
        assert!(st_push.changed_files.is_empty());

        // Machine B initializes and pulls directly without manual fetch/checkout.
        let machine_b = tmp.path().join("machine-b");
        init_config_repo(&machine_b, Some(&remote.display().to_string())).unwrap();
        set_git_identity(&machine_b);
        let branch = st_push.branch.clone().unwrap_or_else(|| "main".to_string());
        let st_pull = pull_config_repo(&machine_b).unwrap();
        assert_eq!(st_pull.branch.as_deref(), Some(branch.as_str()));
        assert!(
            fs::read_to_string(machine_b.join("settings.json"))
                .unwrap()
                .contains("\"omarchy\"")
        );
        // Steady-state subsequent pull succeeds cleanly too.
        let st_pull_again = pull_config_repo(&machine_b).unwrap();
        assert_eq!(st_pull_again.branch.as_deref(), Some(branch.as_str()));

        // Injecting a real-looking secret token must block push completely.
        let leaked = "sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqr1234567890";
        fs::write(
            machine_a.join("notes.json"),
            format!("{{ \"note\": \"{leaked}\" }}\n"),
        )
        .unwrap();
        let err = push_config_repo(&machine_a, None, false).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("notes.json"), "{msg}");
        assert!(
            !msg.contains(leaked),
            "secret must never be echoed in error"
        );

        // Secret-named file in tracked/unignored path also refuses push if tracked/unignored.
        fs::remove_file(machine_a.join("notes.json")).unwrap();
        fs::write(machine_a.join("custom.env"), "FOO=bar\n").unwrap();
        // Force-check forbidden filename scanner directly on `.env` even when gitignored if tracked:
        run_git_checked(&machine_a, &["add", "-f", "custom.env"]).unwrap();
        // `.env` extension -> verify scanner notices `.env` / forbidden names when tracked.
        fs::write(machine_a.join(".env"), "BAR=baz\n").unwrap();
        let _ = run_git(&machine_a, &["add", "-f", ".env"]);
        let err_env = push_config_repo(&machine_a, None, false).unwrap_err();
        assert!(err_env.to_string().contains(".env"), "{err_env}");
    }
}
