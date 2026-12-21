//! Zero-mutation Git-Bundle State Teleportation for remote agents.
//!
//! Captures the active repository — including uncommitted dirty working-tree edits — into a
//! portable `.bundle` archive using an isolated temporary `GIT_INDEX_FILE` without modifying the
//! user's `HEAD`, staging area, or working tree. Also imports a remote agent's completed bundle or
//! worktree commits back into `refs/heads/orb/<id>` so the user can review them in `File Tour`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug)]
pub(super) struct WorkspaceBundle {
    pub bundle_path: PathBuf,
    pub snapshot_sha: String,
    pub bundle_bytes: u64,
    pub included_dirty: bool,
}

async fn run_git_env(
    project: &Path,
    args: &[&str],
    extra_env: &[(&str, &Path)],
) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(project)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Recodeing remote agent")
        .env("GIT_AUTHOR_EMAIL", "orb@recodeing.local")
        .env("GIT_COMMITTER_NAME", "Recodeing remote agent")
        .env("GIT_COMMITTER_EMAIL", "orb@recodeing.local")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("git {:?} timed out", args.first()))?
        .map_err(|e| format!("git spawn error: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("git command failed")
            .trim();
        return Err(last.to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Snapshot `HEAD` plus any dirty/untracked working-tree edits into `<temp>/recode-orb-bundles/<orb_id>-in.bundle`
/// without mutating `.git/index` or `HEAD`.
pub(super) async fn pack_workspace_bundle(
    project: &Path,
    orb_id: &str,
) -> Result<WorkspaceBundle, String> {
    let head_sha = run_git_env(project, &["rev-parse", "HEAD"], &[]).await?;
    let head_tree = run_git_env(project, &["rev-parse", "HEAD^{tree}"], &[]).await?;

    let dir = std::env::temp_dir().join("recode-orb-bundles");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp_idx = dir.join(format!("{orb_id}.index"));
    let _ = fs::remove_file(&tmp_idx);

    let git_dir_raw = run_git_env(project, &["rev-parse", "--git-dir"], &[]).await?;
    let git_dir = if Path::new(&git_dir_raw).is_absolute() {
        PathBuf::from(git_dir_raw)
    } else {
        project.join(git_dir_raw)
    };
    let real_idx = git_dir.join("index");
    if real_idx.is_file() {
        let _ = fs::copy(&real_idx, &tmp_idx);
    }

    let idx_env = [("GIT_INDEX_FILE", tmp_idx.as_path())];
    let _ = run_git_env(project, &["add", "-A"], &idx_env).await;
    let snap_tree = run_git_env(project, &["write-tree"], &idx_env)
        .await
        .unwrap_or_else(|_| head_tree.clone());
    let _ = fs::remove_file(&tmp_idx);

    let (snapshot_sha, included_dirty) = if snap_tree != head_tree {
        let sha = run_git_env(
            project,
            &[
                "commit-tree",
                &snap_tree,
                "-p",
                &head_sha,
                "-m",
                "Recodeing remote agent dirty workspace snapshot",
            ],
            &[],
        )
        .await?;
        (sha, true)
    } else {
        (head_sha, false)
    };

    let temp_ref = format!("refs/recode-orb-snap/{orb_id}");
    run_git_env(project, &["update-ref", &temp_ref, &snapshot_sha], &[]).await?;
    let bundle_path = dir.join(format!("{orb_id}-in.bundle"));
    let _ = fs::remove_file(&bundle_path);
    let bundle_str = bundle_path.to_string_lossy().into_owned();
    let create_res = run_git_env(
        project,
        &["bundle", "create", &bundle_str, "HEAD", &temp_ref],
        &[],
    )
    .await;
    let _ = run_git_env(project, &["update-ref", "-d", &temp_ref], &[]).await;
    create_res?;

    let bundle_bytes = fs::metadata(&bundle_path).map(|m| m.len()).unwrap_or(0);
    Ok(WorkspaceBundle {
        bundle_path,
        snapshot_sha,
        bundle_bytes,
        included_dirty,
    })
}

/// Fetch commits from a returned `.bundle` file or a remote agent's git worktree back into
/// `refs/heads/<branch>` in `project`, returning the landed short commit SHA.
pub(super) async fn import_source_into_branch(
    project: &Path,
    source_repo_or_bundle: &Path,
    branch: &str,
) -> Result<String, String> {
    if !source_repo_or_bundle.exists() {
        return Err("The remote agent's bundle or worktree does not exist on disk.".into());
    }
    let src = source_repo_or_bundle.to_string_lossy().into_owned();
    run_git_env(project, &["fetch", &src, "HEAD"], &[]).await?;
    let fetched_sha = run_git_env(project, &["rev-parse", "FETCH_HEAD"], &[]).await?;
    let ref_name = format!("refs/heads/{branch}");
    let current = run_git_env(project, &["rev-parse", &ref_name], &[])
        .await
        .ok();
    if current.as_deref() != Some(fetched_sha.as_str()) {
        run_git_env(project, &["update-ref", &ref_name, &fetched_sha], &[]).await?;
    }
    run_git_env(project, &["rev-parse", "--short", &fetched_sha], &[]).await
}
