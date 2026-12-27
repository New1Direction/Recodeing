//! Git-backed `~/.config/recode` source-of-truth sync with hard secret checks (`recode config`).

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::paths::Dirs;
use recode_tape::redact::redact_string;
use recode_tape::{checkout, outgoing};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

mod scan;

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
#[serde(rename_all = "snake_case")]
pub(crate) enum SecretCheck {
    /// Everything was looked at, and nothing was found.
    Clean,
    Found,
    /// Nothing was found, and something was not looked at.
    Incomplete,
    /// There is no repository, so there is nothing that could be pushed.
    NotRun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ConfigStatus {
    pub(crate) dir: String,
    pub(crate) initialized: bool,
    pub(crate) branch: Option<String>,
    pub(crate) remote: Option<String>,
    /// Where a push goes, when that is not `remote`.
    pub(crate) push_remote: Option<String>,
    pub(crate) ahead: Option<u64>,
    pub(crate) behind: Option<u64>,
    pub(crate) changed_files: Vec<String>,
    pub(crate) secret_check: SecretCheck,
    pub(crate) secret_findings: Vec<SecretBlock>,
    /// Each file that was not looked at, and why.
    pub(crate) not_scanned: Vec<String>,
}

fn resolve_config_dir(dir: Option<PathBuf>) -> Result<PathBuf> {
    match dir {
        Some(path) => Ok(path),
        None => Ok(Dirs::from_env()
            .context("cannot resolve Recodeing config directory")?
            .config),
    }
}

/// Not `checkout::git`: a commit or a pull can need the terminal, such as for the passphrase of a key.
fn run_git(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .with_context(|| format!("failed to invoke git {:?} in {}", args, dir.display()))
}

fn run_git_checked(dir: &Path, args: &[&str]) -> Result<String> {
    let out = run_git_checked_raw(dir, args)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

fn run_git_checked_raw(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = run_git(dir, args)?;
    if !out.status.success() {
        return Err(failed(args, &out));
    }
    Ok(out.stdout)
}

/// Which command failed and why. The address of a remote is an argument, and can have a login in it too.
fn failed(args: &[&str], out: &std::process::Output) -> anyhow::Error {
    let command = redact_string(&args.join(" ")).0;
    anyhow::anyhow!("git {command} failed: {}", checkout::said_by(out))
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
    outgoing::shown_address(&scrubbed)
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

pub(crate) fn collect_status(dir: &Path) -> Result<ConfigStatus> {
    let dir_str = dir.display().to_string();
    if !dir.join(".git").exists() {
        return Ok(ConfigStatus {
            dir: dir_str,
            initialized: false,
            branch: None,
            remote: None,
            push_remote: None,
            ahead: None,
            behind: None,
            changed_files: Vec::new(),
            secret_check: SecretCheck::NotRun,
            secret_findings: Vec::new(),
            not_scanned: Vec::new(),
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
    let push_remote = push_address(dir).filter(|address| Some(address) != remote.as_ref());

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

    let scan::Scan {
        findings: secret_findings,
        not_scanned,
    } = scan::scan(dir)?;
    let secret_check = match (secret_findings.is_empty(), not_scanned.is_empty()) {
        (false, _) => SecretCheck::Found,
        (true, false) => SecretCheck::Incomplete,
        (true, true) => SecretCheck::Clean,
    };
    let changed_files = run_git_checked(dir, &["status", "--porcelain"])?
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();

    Ok(ConfigStatus {
        dir: dir_str,
        initialized: true,
        branch,
        remote,
        push_remote,
        ahead,
        behind,
        changed_files,
        secret_check,
        secret_findings,
        not_scanned,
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
        if !has_origin {
            run_git_checked(dir, &["remote", "add", "origin", url])?;
        } else if run_git_checked(dir, &["config", "--get-all", "remote.origin.url"])? != url
            || has_push_address(dir)?
        {
            forget_branches_of_origin(dir)?;
            // First, so that there is no moment in which `origin` is the new address and a push goes to the old one.
            if has_push_address(dir)? {
                run_git_checked(dir, &["config", "--local", "--unset-all", PUSH_ADDRESS])?;
            }
            run_git_checked(dir, &["config", "--replace-all", "remote.origin.url", url])?;
        }
    }
    collect_status(dir)
}

/// Where Git keeps an address of `origin` for pushes alone.
const PUSH_ADDRESS: &str = "remote.origin.pushurl";

/// Whether this repository sends what is pushed to `origin` to an address of its own.
fn has_push_address(dir: &Path) -> Result<bool> {
    let args = ["config", "--local", "--get-all", PUSH_ADDRESS];
    let asked = run_git(dir, &args)?;
    match asked.status.code() {
        Some(0) => Ok(true),
        // There is none.
        Some(1) => Ok(false),
        _ => Err(failed(&args, &asked)),
    }
}

/// Every address that a push to `origin` goes to, without a login. None when there is no `origin`.
fn push_address(dir: &Path) -> Option<String> {
    let asked = run_git(dir, &["remote", "get-url", "--push", "--all", "origin"]).ok()?;
    let listed = String::from_utf8_lossy(&asked.stdout);
    let addresses: Vec<_> = listed.lines().map(redact_remote).collect();
    (asked.status.success() && !addresses.is_empty()).then(|| addresses.join(", "))
}

/// Remove `refs/remotes/origin/*`. They say what the address had that `origin` is about to leave, and Git
/// would show them as what the new one has.
fn forget_branches_of_origin(dir: &Path) -> Result<()> {
    let format = "--format=%(refname)";
    let names = run_git_checked(dir, &["for-each-ref", format, "refs/remotes/origin/"])?;
    for name in names.lines() {
        // `origin/HEAD` stands for another one of them, and goes by itself.
        run_git_checked(dir, &["update-ref", "--no-deref", "-d", name])?;
    }
    Ok(())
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
        // Not `-B`: a branch of that name that is here already can have commits that are nowhere else.
        let checked_out = ["checkout", "-b", &branch, "--track", &remote_ref];
        if let Err(err) = run_git_checked(dir, &checked_out) {
            if let Some(bytes) = backup {
                std::fs::write(&gitignore_path, bytes).with_context(|| {
                    format!("{err}, and {} is gone now", gitignore_path.display())
                })?;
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

    let blocks = scan::scan(dir)?.findings;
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

    let sent = send_to_origin(dir);
    if has_staged {
        // The rest of the error is about the push alone.
        sent.context("Your changes are committed on this computer, and stay there")?;
    } else {
        sent?;
    }

    collect_status(dir)
}

fn send_to_origin(dir: &Path) -> Result<()> {
    let has_upstream = run_git(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .is_ok_and(|o| o.status.success());
    let checked = if has_upstream {
        outgoing::check_default(dir)?
    } else {
        outgoing::check(dir, "HEAD", "origin")?.following()
    };
    Ok(checked.send()?)
}

fn print_status_text(st: &ConfigStatus) {
    print!("{}", status_text(st));
}

/// Said when `init` changed where a push goes.
fn moved_text(before: Option<&str>, now: Option<&str>) -> Option<String> {
    let (before, now) = before.zip(now).filter(|(before, now)| before != now)?;
    Some(format!(
        "Pushes went to {before} before, and go to {now} now.\n"
    ))
}

/// The first line of what `push --dry-run` says.
fn dry_run_text(st: &ConfigStatus) -> String {
    let check = match st.not_scanned.len() {
        0 => "secret check passed".to_owned(),
        files => format!("no secret was found, but {files} file(s) were not looked at"),
    };
    format!("[dry-run] {check}; no commit or push made.\n")
}

fn status_text(st: &ConfigStatus) -> String {
    let mut lines = vec![
        format!("Config dir:   {}", st.dir),
        format!("Initialized:  {}", st.initialized),
    ];
    if let Some(ref branch) = st.branch {
        lines.push(format!("Branch:       {branch}"));
    }
    if let Some(ref remote) = st.remote {
        lines.push(format!("Remote:       {remote}"));
    }
    if let Some(ref address) = st.push_remote {
        lines.push(format!("Pushes go to: {address}"));
    }
    if let (Some(ahead), Some(behind)) = (st.ahead, st.behind) {
        lines.push(format!("Sync delta:   +{ahead} ahead, -{behind} behind"));
    }
    if st.secret_check == SecretCheck::NotRun {
        lines.push("Secret check: not run, there is no Git repository here yet".to_owned());
        return lines.join("\n") + "\n";
    }
    if st.changed_files.is_empty() {
        lines.push("Changes:      clean".to_owned());
    } else {
        lines.push("Changes:".to_owned());
        lines.extend(st.changed_files.iter().map(|file| format!("  {file}")));
    }
    lines.push(match st.secret_check {
        SecretCheck::Found => format!("Secret check: {} issue(s)", st.secret_findings.len()),
        SecretCheck::Clean => "Secret check: clean".to_owned(),
        _ => "Secret check: nothing found in what was looked at".to_owned(),
    });
    let found = st.secret_findings.iter();
    lines.extend(found.map(|b| format!("  {} ({})", b.path, b.kinds.join(", "))));
    if !st.not_scanned.is_empty() {
        lines.push("Not looked at:".to_owned());
        lines.extend(st.not_scanned.iter().map(|file| format!("  {file}")));
    }
    lines.join("\n") + "\n"
}

pub(crate) fn run(action: Action) -> Result<()> {
    match action {
        Action::Init { dir, remote } => {
            let dir = resolve_config_dir(dir)?;
            let before = push_address(&dir);
            let status = init_config_repo(&dir, remote.as_deref())?;
            print_status_text(&status);
            if let Some(line) = moved_text(before.as_deref(), push_address(&dir).as_deref()) {
                print!("{line}");
            }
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
                print!("{}", dry_run_text(&status));
            }
            print_status_text(&status);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
