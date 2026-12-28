//! Isolated Git worktree provisioning, cleanup/pruning, redacted inline diff, and
//! one-button Commit -> Push -> Open PR finish line for Walk Away runs.
//!
//! Never modifies the user's main checkout or dirty working tree.
//!
//! The folder of a run lies in the project, where the commands of other agents may write. So Git and `gh` are started
//! in it while it is held ([`HeldFolder`]), and a link that took its place is not followed.

use crate::project_fs::create_project_dir;
use crate::worktree_list;
use recode_core::dollars::{Digits, dollars};
use recode_core::walkaway::{ProofCardPayload, tests_line};
use recode_press::proof_card::redact_proof_text;
use recode_tape::checkout::Checkout;
use recode_tape::{checkout, outgoing};
use recode_tools::HeldFolder;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const OWN_NAME: &[&str] = &[
    "-c",
    "user.name=Recodeing Walk Away",
    "-c",
    "user.email=walkaway@recodeing.local",
];

fn repo_worktree_lock(git_root: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .entry(git_root.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Provisioned isolated worktree metadata.
#[derive(Clone, Debug)]
pub struct ProvisionedWorktree {
    pub worktree_path: PathBuf,
    pub branch: String,
    pub base_commit: Option<String>,
}

/// Redacted inline diff summary for a worktree run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDiffSummary {
    pub changed_files: Vec<String>,
    pub added: u64,
    pub removed: u64,
    pub diff_text: String,
    pub truncated: bool,
}

/// Request options for the one-button Finish Line flow.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct FinishLineRequest {
    #[serde(default)]
    pub commit_message: Option<String>,
    #[serde(default)]
    pub pr_title: Option<String>,
    #[serde(default)]
    pub pr_body: Option<String>,
    #[serde(default)]
    pub base_branch: Option<String>,
    /// Preview commit/PR payload and staged diff without mutating Git state.
    #[serde(default)]
    pub dry_run: bool,
    /// Commit locally in the worktree branch without pushing or opening a PR.
    #[serde(default)]
    pub local_commit_only: bool,
}

/// Result of a Finish Line operation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FinishLineResult {
    pub ok: bool,
    pub dry_run: bool,
    pub branch: String,
    pub commit_message: String,
    pub pr_title: String,
    pub pr_body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    pub pushed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    pub changed_files: Vec<String>,
    pub status_message: String,
}

/// Resolved repository metadata shared across all worktrees in a single batch launch.
#[derive(Clone, Debug)]
pub struct RepoContext {
    pub git_root: PathBuf,
    pub worktrees_dir: PathBuf,
    pub base_commit: Option<String>,
}

/// Resolve Git root, base commit, and worktrees directory ONCE per batch launch.
pub fn resolve_repo_context(repo_root: &Path) -> Result<RepoContext, String> {
    let git_root = resolve_git_root(repo_root)?;
    let base_commit = git_stdout(&git_root, &["rev-parse", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let worktrees_dir = create_project_dir(&git_root, Path::new(worktree_list::IN_PROJECT))
        .map_err(|e| format!("failed to create worktrees dir: {e}"))?;
    Ok(RepoContext {
        git_root,
        worktrees_dir,
        base_commit,
    })
}

/// Provision a clean isolated Git worktree and branch without touching the user's dirty checkout.
pub fn provision_worktree(
    repo_root: &Path,
    branch: &str,
    run_id: &str,
) -> Result<ProvisionedWorktree, String> {
    let ctx = resolve_repo_context(repo_root)?;
    provision_worktree_in_repo(&ctx, branch, run_id)
}

/// Two-phase fast path for parallel batch launches:
/// 1. Under a tiny per-repo metadata lock, register `.git/worktrees/<id>` with `--no-checkout`
///    (eliminates Git's `.git/worktrees/*/commondir` concurrent scan race completely).
/// 2. Outside the lock, run `git reset --hard --quiet HEAD` in parallel across all CPU cores to
///    populate each worktree's private index and working files concurrently.
pub fn provision_worktree_in_repo(
    ctx: &RepoContext,
    branch: &str,
    run_id: &str,
) -> Result<ProvisionedWorktree, String> {
    let safe_id: String = run_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    let wt_path = ctx
        .worktrees_dir
        .join(if safe_id.is_empty() { "run" } else { &safe_id });

    let wt_str = wt_path.to_string_lossy().to_string();
    let start_ref = ctx.base_commit.as_deref().unwrap_or("HEAD");
    let mut target_branch = branch.to_string();

    // Phase 1: serialize ONLY lightweight `--no-checkout` worktree registration (~3ms).
    {
        let repo_lock = repo_worktree_lock(&ctx.git_root);
        let _guard = repo_lock.lock().unwrap_or_else(|p| p.into_inner());
        if std::fs::symlink_metadata(&wt_path).is_ok() {
            // Every run has a name of its own, so this is not what is left of an earlier try.
            return Err(format!(
                "failed to provision isolated worktree: {wt_str} is already there and may hold the work of another run"
            ));
        }
        worktree_list::check_place(&wt_path)
            .map_err(|why| format!("failed to provision isolated worktree: {why}"))?;
        let mut last_err = String::new();
        let mut created = false;
        for attempt in 0..3 {
            match git_run(
                &ctx.git_root,
                &[
                    "worktree",
                    "add",
                    "--no-checkout",
                    "-b",
                    &target_branch,
                    &wt_str,
                    start_ref,
                ],
            ) {
                Ok(()) => {
                    created = true;
                    break;
                }
                Err(err) => {
                    last_err = err;
                    if last_err.contains("already exists") && attempt == 0 {
                        let suffix: String = safe_id.chars().take(6).collect();
                        target_branch = format!("{branch}-{suffix}");
                        continue;
                    }
                    if last_err.contains("lock")
                        || last_err.contains("commondir")
                        || last_err.contains("Unable to create")
                    {
                        std::thread::sleep(std::time::Duration::from_millis(15 * (attempt + 1)));
                        continue;
                    }
                    break;
                }
            }
        }
        if !created {
            return Err(format!(
                "failed to provision isolated worktree `{target_branch}`: {last_err}"
            ));
        }
    }

    // Phase 2: populate worktree files & private index 100% in parallel across CPU cores!
    let wt = Checkout::open_worktree(&ctx.git_root, &wt_path).map_err(String::from)?;
    said_by_git_checkout(&wt, &["reset", "--hard", "--quiet", "HEAD"])
        .map_err(|e| format!("failed to checkout isolated worktree `{target_branch}`: {e}"))?;

    Ok(ProvisionedWorktree {
        worktree_path: wt_path,
        branch: target_branch,
        base_commit: ctx.base_commit.clone(),
    })
}

/// Let the owner change the folders in `folder`, so that what is in them can be removed. Links are not followed.
fn make_folders_writable(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut folders = vec![folder.to_path_buf()];
        while let Some(folder) = folders.pop() {
            let Ok(found) = std::fs::symlink_metadata(&folder) else {
                continue;
            };
            if !found.is_dir() {
                continue;
            }
            let mode = found.permissions().mode() | 0o700;
            // Where this is refused, the removal says why.
            let _ = std::fs::set_permissions(&folder, PermissionsExt::from_mode(mode));
            let entries = std::fs::read_dir(&folder).into_iter().flatten().flatten();
            folders.extend(entries.map(|entry| entry.path()));
        }
    }
    #[cfg(not(unix))]
    let _ = folder;
}

/// Remove a folder, also one with parts that are read-only, such as a cache of Go modules.
fn remove_folder(folder: &Path) -> std::io::Result<()> {
    let is_gone =
        || std::fs::symlink_metadata(folder).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    if is_gone() || std::fs::remove_dir_all(folder).is_ok() {
        return Ok(());
    }
    make_folders_writable(folder);
    match std::fs::remove_dir_all(folder) {
        Err(error) if !is_gone() => Err(error),
        _ => Ok(()),
    }
}

/// Remove a run's worktree without touching the user's main checkout, and fail if its folder is still there
/// then. Its branch goes too, unless it is checked out somewhere else.
pub fn prune_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    delete_branch: bool,
) -> Result<(), String> {
    // Without a repository, as when the project was moved away, there is only the folder.
    let git_root = resolve_git_root(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());

    // What a link leads to is somebody else's. One in the place of the folder is removed as it is.
    worktree_list::check_place(worktree_path.parent().unwrap_or(worktree_path))?;
    let is_link = std::fs::symlink_metadata(worktree_path).is_ok_and(|found| found.is_symlink());

    // Safety guard: never remove the main repo root itself.
    let canon_root = std::fs::canonicalize(&git_root).unwrap_or_else(|_| git_root.clone());
    let canon_wt = match std::fs::canonicalize(worktree_path) {
        Ok(real) if !is_link => real,
        _ => worktree_path.to_path_buf(),
    };
    if canon_wt == canon_root {
        return Err("refusing to prune main repository checkout".to_string());
    }

    let repo_lock = repo_worktree_lock(&git_root);
    let _guard = repo_lock.lock().unwrap_or_else(|p| p.into_inner());
    let wt_str = worktree_path.to_string_lossy().to_string();
    if !is_link
        && let Err(why) = git_run(&git_root, &["worktree", "remove", "--force", &wt_str])
        && is_locked(&git_root, &canon_wt)
    {
        return Err(format!(
            "its folder {wt_str} is locked, which `git worktree unlock` ends: {why}"
        ));
    }
    let removed = remove_folder(worktree_path);
    let _ = git_run(&git_root, &["worktree", "prune"]);
    removed.map_err(|error| format!("its folder {wt_str} could not be removed: {error}"))?;

    if delete_branch && !branch.is_empty() && branch.starts_with("recode/") {
        let _ = git_run(&git_root, &["branch", "-D", branch]);
    }
    Ok(())
}

/// Whether someone told Git to keep the worktree in `folder` (`git worktree lock`).
fn is_locked(git_root: &Path, folder: &Path) -> bool {
    let list = git_stdout(git_root, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    list.split("\n\n").any(|worktree| {
        let mut lines = worktree.lines();
        let place = lines.next().and_then(|line| line.strip_prefix("worktree "));
        place.is_some_and(|place| Path::new(place) == folder)
            && lines.any(|line| line == "locked" || line.starts_with("locked "))
    })
}

/// Collect a fast, secret-redacted inline diff for a worktree (working changes + commits since base).
pub fn collect_worktree_diff(
    project: &Path,
    worktree_path: &Path,
    base_commit: Option<&str>,
) -> WorktreeDiffSummary {
    if !worktree_path.exists() {
        return WorktreeDiffSummary::default();
    }
    read_worktree_diff(project, worktree_path, base_commit).unwrap_or_else(|why| {
        WorktreeDiffSummary {
            diff_text: redact_proof_text(&format!("Git cannot show the changes: {why}")),
            ..WorktreeDiffSummary::default()
        }
    })
}

/// The names of the changed files and the text of the changes, from what `git diff --raw --patch -z` printed. The text
/// alone does not name a file that was deleted, or of which only the mode changed.
fn names_and_patch(printed: &str) -> (Vec<&str>, &str) {
    let mut names = Vec::new();
    let mut rest = printed;
    while let Some((about, after)) = rest
        .strip_prefix(':')
        .and_then(|rest| rest.split_once('\0'))
    {
        // A renamed or copied file has its old name first.
        let is_pair = about
            .rsplit(' ')
            .next()
            .is_some_and(|kind| kind.starts_with(['R', 'C']));
        let mut parts = after.splitn(if is_pair { 3 } else { 2 }, '\0');
        names.extend(parts.next().filter(|_| !is_pair).or_else(|| parts.next()));
        rest = parts.next().unwrap_or_default();
    }
    (names, rest.strip_prefix('\0').unwrap_or(rest))
}

/// What is in the new file `name` of a run, unless it is long or no text. A link has none: a command can make one that
/// leads to any file of the person.
fn text_of_new_file(wt: &Checkout, name: &str) -> Option<String> {
    const LONGEST: u64 = 64 * 1024;
    let file = wt.open_work_file(Path::new(name)).ok()?;
    let mut text = String::new();
    // One more, so that a longer file is told from one that ends there.
    file.take(LONGEST + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= LONGEST).then_some(text)
}

/// As [`collect_worktree_diff`].
///
/// # Errors
///
/// Git cannot tell.
pub(super) fn read_worktree_diff(
    project: &Path,
    worktree_path: &Path,
    base_commit: Option<&str>,
) -> Result<WorktreeDiffSummary, String> {
    let mut changed_files = Vec::new();
    let mut added = 0u64;
    let mut removed = 0u64;
    let mut combined_diff = String::new();

    // 1. Tracked diff against base_commit (or HEAD) in ONE git spawn: the names, then the text whose lines are
    //    counted.
    let base_ref = base_commit.unwrap_or("HEAD");
    let named = ["diff", "--raw", "--patch", "--unified=3", "-z", base_ref];
    let wt = Checkout::open_in_project(project, worktree_path).map_err(String::from)?;
    let named = said_by_git_checkout(&wt, &named)?;
    let (names, diff_out) = names_and_patch(&named);
    for name in names {
        let clean = redact_proof_text(name);
        if !changed_files.contains(&clean) {
            changed_files.push(clean);
        }
    }
    for line in diff_out.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added = added.saturating_add(1);
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed = removed.saturating_add(1);
        }
    }
    combined_diff.push_str(diff_out);

    // 2. Include untracked new files cleanly so newly created artifacts show in inline diff.
    let new = ["ls-files", "--others", "--exclude-standard"];
    let untracked = said_by_git_checkout(&wt, &new)?;
    for rel in untracked.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let clean_rel = redact_proof_text(rel);
        if !changed_files.contains(&clean_rel) {
            changed_files.push(clean_rel.clone());
        }
        if let Some(text) = text_of_new_file(&wt, rel) {
            let line_count = text.lines().count() as u64;
            added = added.saturating_add(line_count);
            combined_diff.push_str(&format!(
                "\ndiff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{line_count} @@\n"
            ));
            for l in text.lines().take(200) {
                combined_diff.push('+');
                combined_diff.push_str(l);
                combined_diff.push('\n');
            }
        }
    }

    let max_bytes = 256 * 1024;
    let truncated = combined_diff.len() > max_bytes;
    let slice = if truncated {
        let mut end = max_bytes;
        while !combined_diff.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        &combined_diff[..end]
    } else {
        combined_diff.as_str()
    };

    Ok(WorktreeDiffSummary {
        changed_files,
        added,
        removed,
        diff_text: redact_proof_text(slice),
        truncated,
    })
}

/// Build the pre-filled commit message and PR body including task summary + spend/egress receipt.
#[allow(clippy::too_many_arguments)]
pub fn build_finish_receipt(
    title: &str,
    prompt: &str,
    card: Option<&ProofCardPayload>,
    spent_micro_usd: Option<u64>,
    cap_micro_usd: u64,
    egress_allowed: u64,
    egress_blocked: u64,
    gate_blocked: u64,
) -> (String, String, String) {
    let clean_title = redact_proof_text(title);
    let spent = spent_micro_usd.map_or_else(
        || "unknown".to_string(),
        |spent| dollars(spent, Digits::Cents),
    );
    let cap = dollars(cap_micro_usd, Digits::Exact);
    let commit_msg = format!(
        "{clean_title}\n\nSpend: {spent} / {cap} hard cap (recode-kernel)\nEgress: {egress_allowed} allowed · {egress_blocked} blocked (orbd) · {gate_blocked} gated (recode-gate)\n",
    );
    let pr_title = clean_title.clone();
    let test_line = card
        .map(|c| tests_line(&c.tests_status, c.tests_passed, c.tests_failed))
        .unwrap_or_else(|| "not recorded".to_string());
    let prompt_excerpt: String = redact_proof_text(prompt).chars().take(600).collect();
    let pr_body = format!(
        "## Summary\n{prompt_excerpt}\n\n## Verified Walk Away Receipt\n- **Hard Spend Fuse (`recode-kernel`):** {spent} / {cap}\n- **Egress Containment (`orbd`):** {egress_allowed} allowed · {egress_blocked} blocked\n- **Action Gate (`recode-gate`):** {gate_blocked} clipped\n- **Tests:** {test_line}\n",
    );
    (commit_msg, pr_title, pr_body)
}

/// Execute the One-Button Finish Line (`dry_run`, `local_commit_only`, or full Commit -> Push -> PR).
#[allow(clippy::too_many_arguments)]
pub fn execute_finish_line(
    project: &Path,
    worktree_path: &Path,
    branch: &str,
    base_commit: Option<&str>,
    default_commit_msg: String,
    default_pr_title: String,
    default_pr_body: String,
    req: &FinishLineRequest,
) -> Result<FinishLineResult, String> {
    if !worktree_path.exists() {
        return Err("worktree directory no longer exists".to_string());
    }
    let wt = Checkout::open_in_project(project, worktree_path).map_err(String::from)?;
    let diff = collect_worktree_diff(project, worktree_path, base_commit);
    let commit_message = req
        .commit_message
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_commit_msg);
    let pr_title = req
        .pr_title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_pr_title);
    let pr_body = req
        .pr_body
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_pr_body);

    if req.dry_run {
        return Ok(FinishLineResult {
            ok: true,
            dry_run: true,
            branch: branch.to_string(),
            commit_message,
            pr_title,
            pr_body,
            commit_sha: None,
            pushed: false,
            pr_url: None,
            changed_files: diff.changed_files,
            status_message: "Dry run ready: diff and receipt validated with zero git mutations."
                .to_string(),
        });
    }

    if !req.local_commit_only {
        // Before the commit: its message is pushed as well.
        outgoing::check_texts(&[
            ("the commit message", &commit_message),
            ("the title of the pull request", &pr_title),
            ("the text of the pull request", &pr_body),
        ])
        .map_err(|refused| refused.to_string())?;
    }

    wt.commit_all(branch, OWN_NAME, &commit_message)
        .map_err(|why| why.in_folder(worktree_path))
        .map_err(|why| format!("nothing was pushed: {why}. The run's folder is as it was"))?;
    let commit_sha = said_by_git_checkout(&wt, &["rev-parse", "--short", "HEAD"]).ok();

    if req.local_commit_only {
        return Ok(FinishLineResult {
            ok: true,
            dry_run: false,
            branch: branch.to_string(),
            commit_message,
            pr_title,
            pr_body,
            commit_sha,
            pushed: false,
            pr_url: None,
            changed_files: diff.changed_files,
            status_message: format!("Committed cleanly on isolated branch `{branch}`."),
        });
    }

    // Push isolated branch to origin.
    outgoing::check_checkout(&wt, &format!("refs/heads/{branch}"), "origin")
        .and_then(|checked| checked.following().send())
        .map_err(|e| format!("committed locally, but {e}"))?;

    // Open PR using local `gh` auth anchored to the verified worktree admin dir.
    let mut gh_args = vec![
        "pr".to_string(),
        "create".to_string(),
        "--title".to_string(),
        pr_title.clone(),
        "--body".to_string(),
        pr_body.clone(),
        "--head".to_string(),
        branch.to_string(),
    ];
    if let Some(base) = req.base_branch.as_deref().filter(|s| !s.trim().is_empty()) {
        gh_args.push("--base".to_string());
        gh_args.push(base.to_string());
    }

    let gh_out = wt
        .command_with_git("gh")
        .args(&gh_args)
        .output()
        .map_err(|e| format!("branch pushed, but failed to launch `gh`: {e}"))?;
    if !gh_out.status.success() {
        let stderr = String::from_utf8_lossy(&gh_out.stderr).trim().to_string();
        return Err(format!(
            "branch pushed, but `gh pr create` failed: {stderr}"
        ));
    }
    let pr_url = String::from_utf8_lossy(&gh_out.stdout)
        .lines()
        .last()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(FinishLineResult {
        ok: true,
        dry_run: false,
        branch: branch.to_string(),
        commit_message,
        pr_title,
        pr_body,
        commit_sha,
        pushed: true,
        pr_url: pr_url.clone(),
        changed_files: diff.changed_files,
        status_message: match &pr_url {
            Some(url) => format!("Committed, pushed `{branch}`, and opened PR: {url}"),
            None => format!("Committed, pushed `{branch}`, and created PR."),
        },
    })
}

/// The top of the repository that the person's folder `dir` is in, without a link on the way to it.
fn resolve_git_root(dir: &Path) -> Result<PathBuf, String> {
    let out = said_by_git(dir, &["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(out.trim()))
}

/// As [`said_by_git`], in a folder that no link took the place of.
fn git_stdout(dir: &Path, args: &[&str]) -> Result<String, String> {
    said_by_git(HeldFolder::open(dir)?.as_ref(), args)
}

/// Runs `git` inside a project-anchored [`Checkout`] without reading `<worktree>/.git`.
fn said_by_git_checkout(wt: &Checkout, args: &[&str]) -> Result<String, String> {
    let out = wt
        .git_command()
        .args(args)
        .output()
        .map_err(|e| format!("git {:?} failed to start: {e}", args))?;
    if !out.status.success() {
        let said = checkout::said_by(&out);
        return Err(format!("git {args:?} failed: {said}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Not [`checkout::git`]: the error names the command and has all that Git said.
fn said_by_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = checkout::git_command()
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("git {:?} failed to start: {e}", args))?;
    if !out.status.success() {
        let said = checkout::said_by(&out);
        return Err(format!("git {args:?} failed: {said}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn git_run(dir: &Path, args: &[&str]) -> Result<(), String> {
    git_stdout(dir, args).map(|_| ())
}

#[cfg(all(test, unix))]
#[path = "walkaway_loss_tests.rs"]
mod loss_tests;
#[cfg(all(test, unix))]
#[path = "walkaway_swapped_tests.rs"]
mod swapped_tests;
