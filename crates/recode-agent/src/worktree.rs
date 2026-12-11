//! Native `git worktree` orchestration for parallel isolated agents and safe branch merging.

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use thiserror::Error;
use tokio::sync::Semaphore;

static WORKTREE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Serializes `git worktree add`, `remove` and `prune` in this process. Git does not lock its
/// `.git/worktrees/` bookkeeping, so a prune running while another add is half done can delete the
/// new entry ("failed to read .git/worktrees/<name>/commondir").
static WORKTREE_ADMIN: Mutex<()> = Mutex::new(());

fn worktree_admin_lock() -> MutexGuard<'static, ()> {
    // The guarded data is `()`; a panic while it was held leaves nothing inconsistent.
    WORKTREE_ADMIN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Configuration for [`run_parallel_worktrees`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeConfig {
    /// Maximum concurrent worktree agent tasks (`1..=8`).
    pub max_parallel: usize,
    /// When `true`, commit dirty changes in each worktree and sequentially merge them back into
    /// the root checkout, aborting cleanly on conflict.
    pub auto_merge: bool,
    /// Remove the temporary worktree directory (and merged branch) on cleanup or drop.
    pub cleanup_on_drop: bool,
    /// Branch prefix used for temporary worktree branches.
    pub branch_prefix: String,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            max_parallel: 4,
            auto_merge: false,
            cleanup_on_drop: true,
            branch_prefix: "recode/wt".to_string(),
        }
    }
}

/// Errors produced while managing isolated git worktrees.
#[derive(Debug, Error)]
pub enum WorktreeError {
    /// Target path is not inside a git repository with a valid `HEAD` commit.
    #[error("worktree mode requires a git repository with at least one commit: {0}")]
    NotAGitRepo(String),
    /// A git command failed.
    #[error("git worktree command `{command}` failed: {message}")]
    Git { command: String, message: String },
    /// Filesystem / temp-dir error.
    #[error("worktree filesystem error: {0}")]
    Io(#[from] std::io::Error),
    /// Task execution join failure.
    #[error("worktree task panicked or was cancelled: {0}")]
    TaskJoin(String),
}

impl recode_core::Coded for WorktreeError {
    fn code(&self) -> &'static str {
        match self {
            Self::NotAGitRepo(_) => "worktree_not_a_repo",
            Self::Git { .. } => "worktree_git_failed",
            Self::Io(_) => "worktree_io",
            Self::TaskJoin(_) => "worktree_task_failed",
        }
    }
}

/// Summary of changed files and unified diff in a worktree relative to its branch base.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDiff {
    /// Paths modified, added, or untracked inside the worktree.
    pub changed_files: Vec<String>,
    /// Unified diff (plus untracked file count summary if any).
    pub diff: String,
}

/// Outcome of merging a worktree branch back into the repository root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeOutcome {
    /// Nothing changed on the worktree branch; no merge commit needed.
    CleanNoChanges { branch: String },
    /// Merged cleanly into the root checkout.
    Merged { branch: String },
    /// Merge conflicted; `git merge --abort` restored a clean root checkout and kept `branch`.
    Conflict { branch: String, details: String },
}

/// One task to execute inside its own isolated `git worktree`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeTask {
    /// Short identifier used in branch names and result reports.
    pub id: String,
    /// Prompt handed to the isolated worker.
    pub prompt: String,
}

/// Result returned for one task in [`run_parallel_worktrees`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeResult {
    pub id: String,
    pub branch: String,
    pub changed_files: Vec<String>,
    pub diff: String,
    pub final_text: String,
    pub merged: bool,
    pub conflict_details: Option<String>,
    pub error: Option<String>,
}

/// An isolated git worktree checked out in a private temporary directory.
/// Removes the worktree on [`WorktreeLease::cleanup`] or [`Drop`].
pub struct WorktreeLease {
    root: PathBuf,
    path: PathBuf,
    branch: String,
    cleanup_on_drop: bool,
    merged: bool,
    cleaned: bool,
    temp_dir: Option<tempfile::TempDir>,
}

impl WorktreeLease {
    /// Create a new branch and isolated worktree at `HEAD` for `root`.
    pub fn create(
        root: &Path,
        branch_prefix: &str,
        task_id: &str,
        cleanup_on_drop: bool,
    ) -> Result<Self, WorktreeError> {
        let top = git_output(root, &["rev-parse", "--show-toplevel"])
            .map_err(|_| WorktreeError::NotAGitRepo(root.display().to_string()))?;
        let repo_root = PathBuf::from(top.trim());
        git_output(&repo_root, &["rev-parse", "--verify", "HEAD"])
            .map_err(|err| WorktreeError::NotAGitRepo(err.to_string()))?;

        let seq = WORKTREE_SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_id = sanitize_branch_segment(task_id);
        let prefix = branch_prefix.trim().trim_matches('/');
        let prefix = if prefix.is_empty() {
            "recode/wt"
        } else {
            prefix
        };
        let branch = format!("{prefix}/{safe_id}-{}-{seq}", std::process::id());

        let temp_dir = tempfile::Builder::new()
            .prefix("recode-worktree-")
            .tempdir()?;
        // Git names its bookkeeping entry after the checkout's folder name, so every checkout
        // gets a unique one instead of a shared `wt`.
        let checkout_path = temp_dir
            .path()
            .join(format!("{safe_id}-{}-{seq}", std::process::id()));
        let checkout_str = checkout_path.to_string_lossy().into_owned();

        {
            let _admin = worktree_admin_lock();
            git_output(
                &repo_root,
                &["worktree", "add", "-b", &branch, &checkout_str, "HEAD"],
            )?;
        }

        Ok(Self {
            root: repo_root,
            path: checkout_path,
            branch,
            cleanup_on_drop,
            merged: false,
            cleaned: false,
            temp_dir: Some(temp_dir),
        })
    }

    /// Filesystem path of the isolated worktree checkout.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Branch name created for this worktree.
    pub fn branch(&self) -> &str {
        &self.branch
    }

    /// Control whether dropping this lease tears down the worktree directory and branch.
    pub fn set_cleanup_on_drop(&mut self, cleanup: bool) {
        self.cleanup_on_drop = cleanup;
    }

    /// Canonical repository root that owns this worktree.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Inspect uncommitted/committed changes inside the worktree.
    pub fn diff_and_status(&self) -> Result<WorktreeDiff, WorktreeError> {
        let status = git_output(&self.path, &["status", "--porcelain"])?;
        let mut changed_files: Vec<String> = status
            .lines()
            .filter_map(|line| line.get(3..))
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();

        let committed_names = git_output(&self.path, &["diff", "--name-only", "HEAD", "HEAD@{0}"])
            .unwrap_or_default();
        for name in committed_names.lines() {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !changed_files.iter().any(|existing| existing == trimmed) {
                changed_files.push(trimmed.to_string());
            }
        }
        changed_files.sort();
        changed_files.dedup();

        let diff = git_output(&self.path, &["diff", "HEAD"]).unwrap_or_default();
        Ok(WorktreeDiff {
            changed_files,
            diff,
        })
    }

    /// Stage all changes and commit them if the worktree has uncommitted modifications.
    /// Returns `Ok(true)` when a new commit was created.
    pub fn commit_if_dirty(&self, message: &str) -> Result<bool, WorktreeError> {
        let status = git_output(&self.path, &["status", "--porcelain"])?;
        if status.trim().is_empty() {
            return Ok(false);
        }
        git_output(&self.path, &["add", "-A"])?;
        git_commit(&self.path, message)?;
        Ok(true)
    }

    /// Merge this worktree's branch back into the current branch of [`WorktreeLease::root`].
    /// On conflict, runs `git merge --abort` so the root working tree stays clean and keeps
    /// the branch alive for inspection.
    pub fn merge_into_root(&mut self) -> Result<MergeOutcome, WorktreeError> {
        let ahead = git_output(
            &self.root,
            &["rev-list", "--count", &format!("HEAD..{}", self.branch)],
        )?;
        if ahead.trim() == "0" {
            self.merged = true;
            return Ok(MergeOutcome::CleanNoChanges {
                branch: self.branch.clone(),
            });
        }

        match git_merge_no_ff(&self.root, &self.branch) {
            Ok(()) => {
                self.merged = true;
                Ok(MergeOutcome::Merged {
                    branch: self.branch.clone(),
                })
            }
            Err(details) => {
                let _ = git_output(&self.root, &["merge", "--abort"]);
                self.merged = false;
                Ok(MergeOutcome::Conflict {
                    branch: self.branch.clone(),
                    details,
                })
            }
        }
    }

    /// Explicitly tear down the worktree directory (and delete the branch if merged).
    pub fn cleanup(mut self) -> Result<(), WorktreeError> {
        self.teardown_best_effort();
        Ok(())
    }

    fn teardown_best_effort(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let path_str = self.path.to_string_lossy().into_owned();
        let admin = worktree_admin_lock();
        let _ = Command::new("git")
            .args([
                "-C",
                &self.root.to_string_lossy(),
                "worktree",
                "remove",
                "--force",
                &path_str,
            ])
            .output();
        let _ = Command::new("git")
            .args(["-C", &self.root.to_string_lossy(), "worktree", "prune"])
            .output();
        drop(admin);
        if self.merged {
            let _ = Command::new("git")
                .args([
                    "-C",
                    &self.root.to_string_lossy(),
                    "branch",
                    "-d",
                    &self.branch,
                ])
                .output();
        }
        if let Some(temp_dir) = self.temp_dir.take() {
            let _ = temp_dir.close();
        }
    }
}

impl Drop for WorktreeLease {
    fn drop(&mut self) {
        if self.cleanup_on_drop {
            self.teardown_best_effort();
        } else if let Some(temp_dir) = self.temp_dir.take() {
            // Disarm TempDir automatic deletion if caller opted out of cleanup.
            let _ = temp_dir.keep();
        }
    }
}

/// Run independent tasks concurrently inside isolated git worktrees, bounded by `config.max_parallel`,
/// committing worktree edits and optionally merging them cleanly back into `root`.
pub async fn run_parallel_worktrees<F, Fut>(
    root: &Path,
    tasks: Vec<WorktreeTask>,
    config: WorktreeConfig,
    run_task: F,
) -> Result<Vec<WorktreeResult>, WorktreeError>
where
    F: Fn(PathBuf, WorktreeTask) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<String, String>> + Send + 'static,
{
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    // Validate repo upfront before spawning tasks.
    let top = git_output(root, &["rev-parse", "--show-toplevel"])
        .map_err(|_| WorktreeError::NotAGitRepo(root.display().to_string()))?;
    let repo_root = PathBuf::from(top.trim());
    git_output(&repo_root, &["rev-parse", "--verify", "HEAD"])
        .map_err(|err| WorktreeError::NotAGitRepo(err.to_string()))?;

    let semaphore = Arc::new(Semaphore::new(config.max_parallel.clamp(1, 8)));
    let mut handles = Vec::with_capacity(tasks.len());

    for (idx, task) in tasks.into_iter().enumerate() {
        let permit = Arc::clone(&semaphore);
        let root_clone = repo_root.clone();
        let prefix = config.branch_prefix.clone();
        let cleanup_on_drop = config.cleanup_on_drop;
        let run_fn = run_task.clone();

        handles.push(tokio::spawn(async move {
            let _permit = permit
                .acquire_owned()
                .await
                .map_err(|e| WorktreeError::TaskJoin(e.to_string()))?;
            let task_id = task.id.clone();
            let create_root = root_clone.clone();
            let create_prefix = prefix.clone();
            let create_id = task_id.clone();
            let lease = tokio::task::spawn_blocking(move || {
                WorktreeLease::create(&create_root, &create_prefix, &create_id, cleanup_on_drop)
            })
            .await
            .map_err(|e| WorktreeError::TaskJoin(e.to_string()))??;

            let wt_path = lease.path().to_path_buf();
            let branch = lease.branch().to_string();
            let run_outcome = run_fn(wt_path, task).await;

            let (changed_files, diff, final_text, error) = match run_outcome {
                Ok(text) => {
                    let info = lease.diff_and_status().unwrap_or_default();
                    let _ =
                        lease.commit_if_dirty(&format!("worktree({task_id}): automated changes"));
                    (info.changed_files, info.diff, text, None)
                }
                Err(err) => {
                    let info = lease.diff_and_status().unwrap_or_default();
                    (info.changed_files, info.diff, String::new(), Some(err))
                }
            };

            let result = WorktreeResult {
                id: task_id,
                branch,
                changed_files,
                diff,
                final_text,
                merged: false,
                conflict_details: None,
                error,
            };
            Ok::<(usize, WorktreeResult, WorktreeLease), WorktreeError>((idx, result, lease))
        }));
    }

    let mut completed = Vec::with_capacity(handles.len());
    for handle in handles {
        let item = handle
            .await
            .map_err(|e| WorktreeError::TaskJoin(e.to_string()))??;
        completed.push(item);
    }
    completed.sort_by_key(|(idx, _, _)| *idx);

    let mut out = Vec::with_capacity(completed.len());
    for (_, mut result, mut lease) in completed {
        if config.auto_merge && result.error.is_none() {
            match lease.merge_into_root() {
                Ok(MergeOutcome::Merged { .. } | MergeOutcome::CleanNoChanges { .. }) => {
                    result.merged = true;
                }
                Ok(MergeOutcome::Conflict { details, .. }) => {
                    result.merged = false;
                    result.conflict_details = Some(details);
                }
                Err(err) => {
                    result.merged = false;
                    result.conflict_details = Some(err.to_string());
                }
            }
        }
        let _ = lease.cleanup();
        out.push(result);
    }

    Ok(out)
}

fn sanitize_branch_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "task".to_string()
    } else {
        trimmed.to_string()
    }
}

fn git_output(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let message = if !stderr.is_empty() { stderr } else { stdout };
        Err(WorktreeError::Git {
            command: format!("git {}", args.join(" ")),
            message,
        })
    }
}

fn has_git_identity(dir: &Path) -> bool {
    git_output(dir, &["config", "--get", "user.name"]).is_ok_and(|s| !s.trim().is_empty())
        && git_output(dir, &["config", "--get", "user.email"]).is_ok_and(|s| !s.trim().is_empty())
}

fn git_commit(dir: &Path, message: &str) -> Result<(), WorktreeError> {
    if has_git_identity(dir) {
        git_output(dir, &["commit", "-m", message])?;
    } else {
        git_output(
            dir,
            &[
                "-c",
                "user.name=Recodeing",
                "-c",
                "user.email=recode@local",
                "commit",
                "-m",
                message,
            ],
        )?;
    }
    Ok(())
}

fn git_merge_no_ff(dir: &Path, branch: &str) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    if !has_git_identity(dir) {
        cmd.args(["-c", "user.name=Recodeing", "-c", "user.email=recode@local"]);
    }
    let output = cmd
        .args(["merge", "--no-ff", "--no-edit", branch])
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Err(if !stderr.is_empty() { stderr } else { stdout })
    }
}
