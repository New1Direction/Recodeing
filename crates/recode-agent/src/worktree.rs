//! Native `git worktree` orchestration for parallel isolated agents and safe branch merging.

use recode_core::CancellationToken;
use recode_tape::checkout::{self, Checkout, CheckoutError};
use recode_tools::check_in_place;
use recode_tools::folder_copies::{self, CopyError};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;
use tokio::sync::Semaphore;

static WORKTREE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Configuration for [`run_parallel_worktrees`].
#[derive(Clone, Debug)]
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
    /// Once cancelled, no further task starts and nothing more is merged. The tasks at work listen to it themselves.
    pub cancel: CancellationToken,
    /// For a project that may have no repository ([`folder_copies`]).
    pub folders: Option<Folders>,
}

/// Where Recodeing and the person keep things.
#[derive(Clone, Debug)]
pub struct Folders {
    /// Recodeing's folder for its data.
    pub data: PathBuf,
    /// The person's home folder.
    pub home: Option<PathBuf>,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            max_parallel: 4,
            auto_merge: false,
            cleanup_on_drop: true,
            branch_prefix: "recode/wt".to_string(),
            cancel: CancellationToken::new(),
            folders: None,
        }
    }
}

/// Errors produced while managing isolated git worktrees.
#[derive(Debug, Error)]
pub enum WorktreeError {
    /// There is no commit to make copies from.
    #[error("nothing was started: there is no commit yet to make copies of the project from ({0})")]
    NotAGitRepo(String),
    /// A folder without a repository cannot be copied.
    #[error("{0}")]
    Copies(#[from] CopyError),
    /// A git command failed.
    #[error("git worktree command `{command}` failed: {message}")]
    Git { command: String, message: String },
    /// Filesystem / temp-dir error.
    #[error("worktree filesystem error: {0}")]
    Io(#[from] std::io::Error),
    /// The person has a merge open in the project, and one of these would end it.
    #[error(
        "your project has a merge that is not finished. Commit or abort it first. Nothing was merged"
    )]
    OpenMerge,
    /// Task execution join failure.
    #[error("worktree task panicked or was cancelled: {0}")]
    TaskJoin(String),
}

impl recode_core::Coded for WorktreeError {
    fn code(&self) -> &'static str {
        match self {
            Self::NotAGitRepo(_) => "worktree_not_a_repo",
            Self::Copies(why) => why.code(),
            Self::Git { .. } => "worktree_git_failed",
            Self::Io(_) => "worktree_io",
            Self::OpenMerge => "worktree_open_merge",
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
    /// Whether `branch` has all the work that was there. When not, `error` says where it is.
    pub on_branch: bool,
}

/// An isolated git worktree checked out in a private temporary directory.
/// Removes the worktree on [`WorktreeLease::cleanup`] or [`Drop`].
pub struct WorktreeLease {
    root: PathBuf,
    path: PathBuf,
    branch: String,
    /// The commit it was made from.
    base: String,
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
        let base = git_output(&repo_root, &["rev-parse", "--verify", "HEAD"])
            .map_err(|err| WorktreeError::NotAGitRepo(err.to_string()))?;
        let base = base.trim().to_owned();

        let seq = WORKTREE_SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_id = sanitize_branch_segment(task_id);
        let prefix = branch_prefix.trim().trim_matches('/');
        let prefix = if prefix.is_empty() {
            "recode/wt"
        } else {
            prefix
        };
        let branch = format!("{prefix}/{safe_id}-{}-{seq}", std::process::id());

        // The person can keep temporary files on another disk, behind a link. Any other link was made by a command.
        let temp = std::env::temp_dir().canonicalize()?;
        let temp_dir = tempfile::Builder::new()
            .prefix("recode-worktree-")
            .tempdir_in(temp)?;
        // Git names its bookkeeping entry after the checkout's folder name, so every checkout
        // gets a unique one instead of a shared `wt`.
        let checkout_path = temp_dir
            .path()
            .join(format!("{safe_id}-{}-{seq}", std::process::id()));
        checkout::add_worktree(&repo_root, &branch, &checkout_path, &base).map_err(|message| {
            let folder = checkout_path.display();
            WorktreeError::Git {
                command: format!("git worktree add -b {branch} {folder} {base}"),
                message,
            }
        })?;

        Ok(Self {
            root: repo_root,
            path: checkout_path,
            branch,
            base,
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

    /// Everything that is different from the commit the worktree was made from, committed or not.
    pub fn diff_and_status(&self) -> Result<WorktreeDiff, WorktreeError> {
        let known = ["diff", "--name-only", "-z", "--no-renames", &self.base];
        let new = ["ls-files", "-z", "--others", "--exclude-standard"];
        let wt = open_worktree(&self.root, &self.path)?;
        let mut changed_files = Vec::new();
        for list in [&known[..], &new] {
            let listed = git_in_checkout(&wt, list)?;
            let names = listed.split('\0').filter(|name| !name.is_empty());
            changed_files.extend(names.map(str::to_owned));
        }
        changed_files.sort();
        changed_files.dedup();
        let diff = git_in_checkout(&wt, &["diff", &self.base])?;
        Ok(WorktreeDiff {
            changed_files,
            diff,
        })
    }

    /// Stage all changes and commit them if the worktree has uncommitted modifications.
    /// Returns `Ok(true)` when a new commit was created.
    pub fn commit_if_dirty(&self, message: &str) -> Result<bool, WorktreeError> {
        let wt = open_worktree(&self.root, &self.path)?;
        let status = git_in_checkout(&wt, &["status", "--porcelain"])?;
        if status.trim().is_empty() {
            return Ok(false);
        }
        git_in_checkout(&wt, &["add", "-A"])?;
        git_commit_checkout(&wt, message)?;
        Ok(true)
    }

    /// Commit everything that is in the worktree. After an `Ok`, its branch has all the work that is there.
    fn commit_all(&self, message: &str) -> Result<(), String> {
        let wt = Checkout::open_worktree(&self.root, &self.path).map_err(|why| why.to_string())?;
        let settings = if has_git_identity_checkout(&wt) {
            &[]
        } else {
            checkout::OWN_NAME
        };
        wt.commit_all(&self.branch, settings, message)
            .map_err(|why| why.in_folder(&self.path).to_string())
    }

    /// Commit what the task `id` left, which ended with `error`: the folder is removed after this, so only the branch
    /// keeps it. When that fails the folder stays, and the error says where it is.
    fn commit_or_keep(&mut self, id: &str, error: Option<String>) -> Option<String> {
        let message = format!("worktree({id}): automated changes");
        let Err(why) = self.commit_all(&message) else {
            return error;
        };
        self.cleanup_on_drop = false;
        self.cleaned = true;
        let kept = format!(
            "its work is not on its branch, and is kept in {}: {why}",
            self.path.display()
        );
        Some(error.map_or_else(|| kept.clone(), |error| format!("{error}. Also, {kept}")))
    }

    /// Merge this worktree's branch back into the current branch of [`WorktreeLease::root`].
    /// On conflict, runs `git merge --abort` so the root working tree stays clean and keeps
    /// the branch alive for inspection.
    pub fn merge_into_root(&mut self) -> Result<MergeOutcome, WorktreeError> {
        let held = recode_tools::HeldFolder::open(&self.root)
            .map_err(|why| WorktreeError::Io(std::io::Error::other(why)))?;
        let root = held.as_ref();
        let ahead = git_output(
            root,
            &["rev-list", "--count", &format!("HEAD..{}", self.branch)],
        )?;
        if ahead.trim() == "0" {
            self.merged = true;
            return Ok(MergeOutcome::CleanNoChanges {
                branch: self.branch.clone(),
            });
        }

        refuse_open_merge(root)?;
        match git_merge_no_ff(root, &self.branch) {
            Ok(()) => {
                self.merged = true;
                Ok(MergeOutcome::Merged {
                    branch: self.branch.clone(),
                })
            }
            Err(details) => {
                self.merged = false;
                checkout::undo_merge(root).map_err(|why| WorktreeError::Git {
                    command: "git merge --abort".to_string(),
                    message: format!(
                        "your project is still in the middle of merging `{}`, which had stopped at: {details}. Undoing it failed: {why}",
                        self.branch
                    ),
                })?;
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
        // Git removes what is at the path, and behind a link that can be the work of another agent. Only the link goes
        // with the folder that it is in.
        if check_in_place(&self.path).is_ok() {
            let _ = checkout::remove_worktree(&self.root, &self.path);
        }
        if let Some(temp_dir) = self.temp_dir.take() {
            let _ = temp_dir.close();
        }
        let _ = checkout::change_worktrees(&self.root, &["prune"]);
        // On a detached `HEAD` the merge is on no branch, so this one stays.
        if self.merged && matches!(checkout::current_branch(&self.root), Ok(Some(_))) {
            let _ = checkout::git(&self.root, &["branch", "-d", &self.branch]);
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

    if config.auto_merge {
        // Before the agents, which cost money, and again before each merge.
        refuse_open_merge(&repo_root)?;
    }

    let semaphore = Arc::new(Semaphore::new(config.max_parallel.clamp(1, 8)));
    let mut handles = Vec::with_capacity(tasks.len());

    for (idx, task) in tasks.into_iter().enumerate() {
        let permit = Arc::clone(&semaphore);
        let root_clone = repo_root.clone();
        let prefix = config.branch_prefix.clone();
        let cleanup_on_drop = config.cleanup_on_drop;
        let run_fn = run_task.clone();
        let cancel = config.cancel.clone();

        handles.push(tokio::spawn(async move {
            let _permit = permit
                .acquire_owned()
                .await
                .map_err(|e| WorktreeError::TaskJoin(e.to_string()))?;
            let task_id = task.id.clone();
            let create_root = root_clone.clone();
            let create_prefix = prefix.clone();
            let create_id = task_id.clone();
            let mut lease = tokio::task::spawn_blocking(move || {
                WorktreeLease::create(&create_root, &create_prefix, &create_id, cleanup_on_drop)
            })
            .await
            .map_err(|e| WorktreeError::TaskJoin(e.to_string()))??;

            let wt_path = lease.path().to_path_buf();
            let branch = lease.branch().to_string();
            let run_outcome = if cancel.is_cancelled() {
                Err("not started: the run was interrupted".to_owned())
            } else {
                run_fn(wt_path, task).await
            };

            let looked = lease.diff_and_status();
            let (final_text, error) = match (run_outcome, &looked) {
                (Err(err), _) => (String::new(), Some(err)),
                (Ok(text), Ok(_)) => (text, None),
                (Ok(text), Err(why)) => {
                    (text, Some(format!("what it changed is not known: {why}")))
                }
            };
            let WorktreeDiff {
                changed_files,
                diff,
            } = looked.unwrap_or_default();
            let error = lease.commit_or_keep(&task_id, error);

            let result = WorktreeResult {
                id: task_id,
                branch,
                changed_files,
                diff,
                final_text,
                merged: false,
                conflict_details: None,
                error,
                // Otherwise it was not cleaned away.
                on_branch: !lease.cleaned,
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
        if config.auto_merge && result.error.is_none() && config.cancel.is_cancelled() {
            result.error = Some("not merged: the run was interrupted".to_owned());
        } else if config.auto_merge && result.error.is_none() {
            match merge(&mut lease, config.folders.as_ref()) {
                Ok(MergeOutcome::Merged { .. } | MergeOutcome::CleanNoChanges { .. }) => {
                    result.merged = true;
                }
                Ok(MergeOutcome::Conflict { details, .. }) => {
                    result.merged = false;
                    result.conflict_details = Some(details);
                }
                Err(err) => {
                    result.merged = false;
                    result.error = Some(format!("not merged: {err}"));
                }
            }
        }
        let _ = lease.cleanup();
        out.push(result);
    }

    Ok(out)
}

/// Merges the work of `lease`. A folder without a repository is saved first, so that nothing the person changed since is in
/// the way, and its list of changes gets what the merge did.
fn merge(
    lease: &mut WorktreeLease,
    folders: Option<&Folders>,
) -> Result<MergeOutcome, WorktreeError> {
    let Some(Folders { data, home }) = folders else {
        return lease.merge_into_root();
    };
    let start = folder_copies::ready(lease.root(), Some(data), home.as_deref())?;
    let before = folder_copies::before_merge(lease.root(), Some(data), &start, lease.branch());
    let merged = before.map(|_entered_when_dropped| lease.merge_into_root());
    merged?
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

/// Resolve the worktree strictly from the project's Git admin directory, ignoring `<wt>/.git`.
fn open_worktree(root: &Path, worktree: &Path) -> Result<Checkout, WorktreeError> {
    Checkout::open_worktree(root, worktree).map_err(|err| match err {
        CheckoutError::Replaced(_) | CheckoutError::Io { .. } => {
            WorktreeError::Io(std::io::Error::other(err.to_string()))
        }
        other => WorktreeError::Git {
            command: "open worktree".to_string(),
            message: other.to_string(),
        },
    })
}

/// Runs `git` inside a verified linked worktree without reading `<worktree>/.git`.
fn git_in_checkout(wt: &Checkout, args: &[&str]) -> Result<String, WorktreeError> {
    let output = wt.git_command().args(args).output()?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(WorktreeError::Git {
        command: format!("git {}", args.join(" ")),
        message: checkout::said_by(&output),
    })
}

/// Not [`checkout::git`]: the error names the command and has all that Git said.
fn git_output(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = checkout::git_command_in(dir).args(args).output()?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(WorktreeError::Git {
        command: format!("git {}", args.join(" ")),
        message: checkout::said_by(&output),
    })
}

fn refuse_open_merge(project: &Path) -> Result<(), WorktreeError> {
    let is_open = checkout::has_open_merge(project).map_err(|message| WorktreeError::Git {
        command: "git rev-parse --git-path MERGE_HEAD".to_string(),
        message,
    })?;
    if is_open {
        return Err(WorktreeError::OpenMerge);
    }
    Ok(())
}

fn has_git_identity(dir: &Path) -> bool {
    git_output(dir, &["config", "--get", "user.name"]).is_ok_and(|s| !s.trim().is_empty())
        && git_output(dir, &["config", "--get", "user.email"]).is_ok_and(|s| !s.trim().is_empty())
}

fn has_git_identity_checkout(wt: &Checkout) -> bool {
    git_in_checkout(wt, &["config", "--get", "user.name"]).is_ok_and(|s| !s.trim().is_empty())
        && git_in_checkout(wt, &["config", "--get", "user.email"])
            .is_ok_and(|s| !s.trim().is_empty())
}

fn git_commit_checkout(wt: &Checkout, message: &str) -> Result<(), WorktreeError> {
    if has_git_identity_checkout(wt) {
        git_in_checkout(wt, &["commit", "-m", message])?;
    } else {
        git_in_checkout(
            wt,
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

/// Not [`checkout::git`]: it would cut a long list of conflicts.
fn git_merge_no_ff(dir: &Path, branch: &str) -> Result<(), String> {
    let mut cmd = checkout::git_command_in(dir);
    if !has_git_identity(dir) {
        cmd.args(["-c", "user.name=Recodeing", "-c", "user.email=recode@local"]);
    }
    let output = cmd
        .args(["merge", "--no-ff", "--no-edit", branch])
        .output()
        .map_err(|e| e.to_string())?;
    match output.status.success() {
        true => Ok(()),
        false => Err(checkout::said_by(&output)),
    }
}
