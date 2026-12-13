//! Isolated Git worktree provisioning, cleanup/pruning, redacted inline diff, and
//! one-button Commit -> Push -> Open PR finish line for Walk Away runs.
//!
//! Never modifies the user's main checkout or dirty working tree.

use recode_core::walkaway::{ProofCardPayload, format_micro_usd};
use recode_press::proof_card::redact_proof_text;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Provisioned isolated worktree metadata.
#[derive(Clone, Debug)]
pub struct ProvisionedWorktree {
    pub worktree_path: PathBuf,
    pub branch: String,
    pub base_commit: Option<String>,
}

/// Redacted inline diff summary for a worktree run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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

/// Provision a clean isolated Git worktree and branch without touching the user's dirty checkout.
pub fn provision_worktree(
    repo_root: &Path,
    branch: &str,
    run_id: &str,
) -> Result<ProvisionedWorktree, String> {
    let git_root = resolve_git_root(repo_root)?;
    let base_commit = git_stdout(&git_root, &["rev-parse", "HEAD"]).ok();

    let worktrees_dir = git_root.join(".recode").join("worktrees");
    std::fs::create_dir_all(&worktrees_dir)
        .map_err(|e| format!("failed to create worktrees dir: {e}"))?;

    let safe_id: String = run_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    let wt_path = worktrees_dir.join(if safe_id.is_empty() { "run" } else { &safe_id });

    if wt_path.exists() {
        let _ = git_run(
            &git_root,
            &["worktree", "remove", "--force", &wt_path.to_string_lossy()],
        );
        let _ = std::fs::remove_dir_all(&wt_path);
    }

    // Ensure unique branch name if already taken.
    let mut target_branch = branch.to_string();
    if git_branch_exists(&git_root, &target_branch) {
        target_branch = format!("{branch}-{}", &safe_id.chars().take(6).collect::<String>());
    }

    let wt_str = wt_path.to_string_lossy().to_string();
    git_run(
        &git_root,
        &["worktree", "add", "-b", &target_branch, &wt_str, "HEAD"],
    )
    .map_err(|e| format!("failed to provision isolated worktree `{target_branch}`: {e}"))?;

    Ok(ProvisionedWorktree {
        worktree_path: wt_path,
        branch: target_branch,
        base_commit,
    })
}

/// Remove and prune a run's isolated worktree cleanly without touching the user's main checkout.
pub fn prune_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    delete_branch: bool,
) -> Result<(), String> {
    let git_root = resolve_git_root(repo_root)?;

    // Safety guard: never remove the main repo root itself.
    let canon_root = std::fs::canonicalize(&git_root).unwrap_or_else(|_| git_root.clone());
    let canon_wt =
        std::fs::canonicalize(worktree_path).unwrap_or_else(|_| worktree_path.to_path_buf());
    if canon_wt == canon_root {
        return Err("refusing to prune main repository checkout".to_string());
    }

    let wt_str = worktree_path.to_string_lossy().to_string();
    let _ = git_run(&git_root, &["worktree", "remove", "--force", &wt_str]);
    if worktree_path.exists() {
        let _ = std::fs::remove_dir_all(worktree_path);
    }
    let _ = git_run(&git_root, &["worktree", "prune"]);

    if delete_branch && !branch.is_empty() && branch.starts_with("recode/") {
        let _ = git_run(&git_root, &["branch", "-D", branch]);
    }
    Ok(())
}

/// Collect a fast, secret-redacted inline diff for a worktree (working changes + commits since base).
pub fn collect_worktree_diff(
    worktree_path: &Path,
    base_commit: Option<&str>,
) -> WorktreeDiffSummary {
    if !worktree_path.exists() {
        return WorktreeDiffSummary::default();
    }

    let mut changed_files = Vec::new();
    let mut added = 0u64;
    let mut removed = 0u64;
    let mut combined_diff = String::new();

    // 1. Tracked diff against base_commit (or HEAD).
    let base_ref = base_commit.unwrap_or("HEAD");
    if let Ok(numstat) = git_stdout(worktree_path, &["diff", "--numstat", base_ref]) {
        for line in numstat.lines() {
            let mut parts = line.split('\t');
            let a = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let r = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if let Some(file) = parts.next()
                && !file.is_empty()
            {
                added = added.saturating_add(a);
                removed = removed.saturating_add(r);
                let clean = redact_proof_text(file);
                if !changed_files.contains(&clean) {
                    changed_files.push(clean);
                }
            }
        }
    }

    if let Ok(diff_out) = git_stdout(worktree_path, &["diff", "--unified=3", base_ref]) {
        combined_diff.push_str(&diff_out);
    }

    // 2. Include untracked new files cleanly so newly created artifacts show in inline diff.
    if let Ok(untracked) = git_stdout(
        worktree_path,
        &["ls-files", "--others", "--exclude-standard"],
    ) {
        for rel in untracked.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let clean_rel = redact_proof_text(rel);
            if !changed_files.contains(&clean_rel) {
                changed_files.push(clean_rel.clone());
            }
            let full = worktree_path.join(rel);
            if let Ok(bytes) = std::fs::read(&full)
                && bytes.len() <= 64 * 1024
                && let Ok(text) = std::str::from_utf8(&bytes)
            {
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

    WorktreeDiffSummary {
        changed_files,
        added,
        removed,
        diff_text: redact_proof_text(slice),
        truncated,
    }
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
    let commit_msg = format!(
        "{clean_title}\n\nSpend: {} / {} hard cap (recode-kernel)\nEgress: {egress_allowed} allowed · {egress_blocked} blocked (orbd) · {gate_blocked} gated (recode-gate)\n",
        spent_micro_usd
            .map(format_micro_usd)
            .unwrap_or_else(|| "unknown".to_string()),
        format_micro_usd(cap_micro_usd),
    );
    let pr_title = clean_title.clone();
    let test_line = card
        .map(|c| {
            format!(
                "{} ({} passed / {} failed)",
                c.tests_status, c.tests_passed, c.tests_failed
            )
        })
        .unwrap_or_else(|| "not recorded".to_string());
    let prompt_excerpt: String = redact_proof_text(prompt).chars().take(600).collect();
    let pr_body = format!(
        "## Summary\n{prompt_excerpt}\n\n## Verified Walk Away Receipt\n- **Hard Spend Fuse (`recode-kernel`):** {} / {}\n- **Egress Containment (`orbd`):** {egress_allowed} allowed · {egress_blocked} blocked\n- **Action Gate (`recode-gate`):** {gate_blocked} clipped\n- **Tests:** {test_line}\n",
        spent_micro_usd
            .map(format_micro_usd)
            .unwrap_or_else(|| "unknown".to_string()),
        format_micro_usd(cap_micro_usd),
    );
    (commit_msg, pr_title, pr_body)
}

/// Execute the One-Button Finish Line (`dry_run`, `local_commit_only`, or full Commit -> Push -> PR).
pub fn execute_finish_line(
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
    let diff = collect_worktree_diff(worktree_path, base_commit);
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

    // Stage all changes inside the isolated worktree only.
    git_run(worktree_path, &["add", "-A"])?;
    let staged_status = git_stdout(worktree_path, &["status", "--porcelain"]).unwrap_or_default();
    let commit_sha = if !staged_status.trim().is_empty() {
        git_run(
            worktree_path,
            &[
                "-c",
                "user.name=Recodeing Walk Away",
                "-c",
                "user.email=walkaway@recodeing.local",
                "commit",
                "-m",
                &commit_message,
            ],
        )?;
        git_stdout(worktree_path, &["rev-parse", "--short", "HEAD"]).ok()
    } else {
        git_stdout(worktree_path, &["rev-parse", "--short", "HEAD"]).ok()
    };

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
    git_run(worktree_path, &["push", "-u", "origin", branch])
        .map_err(|e| format!("committed locally, but git push failed: {e}"))?;

    // Open PR using local `gh` auth.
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

    let gh_out = Command::new("gh")
        .args(&gh_args)
        .current_dir(worktree_path)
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

fn resolve_git_root(dir: &Path) -> Result<PathBuf, String> {
    let out = git_stdout(dir, &["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(out.trim()))
}

fn git_branch_exists(repo: &Path, branch: &str) -> bool {
    Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(repo)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn git_stdout(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("git {:?} failed to start: {e}", args))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("git {:?} failed: {stderr}", args));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn git_run(dir: &Path, args: &[&str]) -> Result<(), String> {
    git_stdout(dir, args).map(|_| ())
}
