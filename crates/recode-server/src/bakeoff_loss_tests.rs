//! A bake-off starts from everything that is in the workspace, or it does not start.

use super::{
    VariantState, add_worktrees, commit_variant, ensure_git_base_sha, passes,
    refresh_variant_metrics,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn git(folder: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {said}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A project with one commit and an uncommitted change.
pub(super) fn changed_project() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().to_path_buf();
    git(&project, &["init", "-q"]);
    std::fs::write(project.join("page.txt"), "old\n").unwrap();
    git(&project, &["add", "-A"]);
    let name = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    git(&project, &[&name[..], &["commit", "-qm", "start"]].concat());
    std::fs::write(project.join("page.txt"), "mine\n").unwrap();
    (temp, project)
}

#[tokio::test]
async fn a_bakeoff_does_not_start_without_your_uncommitted_changes() {
    let (_temp, project) = changed_project();
    let work = tempfile::tempdir().unwrap();
    std::fs::write(project.join(".git/index"), "damaged").unwrap();

    let started = ensure_git_base_sha(&project, work.path(), "bake_loss_1").await;

    let refused = started.expect_err("the variants would lack the change");
    assert!(refused.contains("could not be taken along"), "{refused}");
}

#[tokio::test]
async fn a_bakeoff_has_your_uncommitted_changes_also_where_git_does_not_know_your_name() {
    let (_temp, project) = changed_project();
    let work = tempfile::tempdir().unwrap();
    // Git makes no commit then, whatever the settings of this computer say.
    git(&project, &["config", "user.useConfigOnly", "true"]);
    git(&project, &["config", "user.name", ""]);
    git(&project, &["config", "user.email", ""]);

    let base = ensure_git_base_sha(&project, work.path(), "bake_loss_2")
        .await
        .unwrap();

    let taken = git(&project, &["show", &format!("{base}:page.txt")]);
    assert_eq!(taken, "mine");
    let left = git(&project, &["status", "--porcelain"]);
    assert_eq!(left, "M page.txt", "the workspace is as it was");
}

#[tokio::test]
async fn a_folder_of_a_repository_gets_no_repository_of_its_own() {
    let (_temp, project) = changed_project();
    let work = tempfile::tempdir().unwrap();
    let web = project.join("web");
    std::fs::create_dir(&web).unwrap();
    std::fs::write(web.join("a.txt"), "a\n").unwrap();
    git(&project, &["add", "web"]);

    let refused = ensure_git_base_sha(&web, work.path(), "bake_inside")
        .await
        .unwrap_err();

    assert!(refused.contains("Open that folder"), "{refused}");
    assert!(!web.join(".git").exists());
}

/// The name would be on everything that the person commits there later.
#[tokio::test]
async fn a_repository_that_a_bakeoff_commits_to_does_not_commit_under_the_name_of_recodeing() {
    let project = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("page.txt"), "old\n").unwrap();
    git(project.path(), &["init", "-q"]);

    let base = ensure_git_base_sha(project.path(), work.path(), "bake_new").await;

    assert_eq!(base.unwrap(), git(project.path(), &["rev-parse", "HEAD"]));
    let settings = git(project.path(), &["config", "--local", "--list"]);
    assert!(!settings.contains("user."), "{settings}");
}

#[tokio::test]
async fn a_variant_that_could_not_be_committed_says_so() {
    let (_temp, project) = changed_project();
    git(&project, &["checkout", "-q", "-b", "bakeoff/one-a"]);
    let index_lock = project.join(".git/index.lock");
    std::fs::write(&index_lock, "").unwrap();

    let said = commit_variant(&project, &project, "bakeoff/one-a", "Clean").await;

    let said = said.expect("page.txt is not committed");
    assert!(said.contains("Not committed on `bakeoff/one-a`"), "{said}");
    assert!(said.contains("index.lock"), "{said}");

    std::fs::remove_file(index_lock).unwrap();
    for _ in ["with a change", "with nothing left to commit"] {
        assert_eq!(
            commit_variant(&project, &project, "bakeoff/one-a", "Clean").await,
            None
        );
    }
    assert_eq!(git(&project, &["show", "bakeoff/one-a:page.txt"]), "mine");
}

#[tokio::test]
async fn changes_that_git_cannot_tell_are_not_shown_as_none() {
    let (_temp, project) = changed_project();
    let base = git(&project, &["rev-parse", "HEAD"]);
    let mut variant: VariantState = serde_json::from_value(json!({
        "side": "a", "spec": { "label": "A" }, "branch": "a", "worktree_dir": "a",
        "status": "COMPLETED", "duration_ms": 0, "verified": null, "has_web_preview": false,
        "files_changed": [], "insertions": 0, "deletions": 0, "log_tail": ""
    }))
    .unwrap();
    refresh_variant_metrics(&project, &project, &base, &mut variant).await;
    assert_eq!(variant.files_changed, ["page.txt"]);
    assert_eq!((variant.insertions, variant.deletions), (1, 1));
    assert_eq!(variant.changes_unknown, None);

    std::fs::write(project.join(".git/index"), "damaged").unwrap();
    refresh_variant_metrics(&project, &project, &base, &mut variant).await;
    assert!(variant.changes_unknown.is_some());
    assert_eq!(variant.files_changed, ["page.txt"]);
}

/// The check of a project can print anything, a key too.
#[cfg(unix)]
#[tokio::test]
async fn what_a_check_prints_does_not_come_out_of_the_dashboard() {
    let folder = tempfile::tempdir().unwrap();
    let limit = Duration::from_secs(20);
    let nowhere = "for out in 1 2; do [ -c /dev/fd/$out ] && [ ! -t $out ] || exit 1; done";
    assert!(passes(nowhere, folder.path(), limit).await);
    assert!(!passes("exit 1", folder.path(), limit).await);
    let begun = std::time::Instant::now();
    assert!(passes("sleep 9 & exit 0", folder.path(), limit).await);
    assert!(begun.elapsed() < Duration::from_secs(5));
}

/// The first one stayed in the temp folder, with its branch in the project, and no list named it.
#[tokio::test]
async fn a_bakeoff_that_cannot_make_its_second_worktree_leaves_the_first_one_neither() {
    let (_temp, project) = changed_project();
    let id = format!("bake_half_{}", std::process::id());
    git(&project, &["branch", &format!("bakeoff/{id}-b")]);

    let temp = std::env::temp_dir();
    let refused = add_worktrees(&temp, &project, &id, "HEAD").await;
    let refused = refused.unwrap_err();

    assert!(refused.contains("already exists"), "{refused}");
    let branches = git(
        &project,
        &["branch", "--format=%(refname:short)", "--list", "bakeoff/*"],
    );
    assert_eq!(
        branches,
        format!("bakeoff/{id}-b"),
        "the one that was there before"
    );
    let worktrees = git(&project, &["worktree", "list", "--porcelain"]);
    assert_eq!(worktrees.matches("worktree ").count(), 1, "{worktrees}");
}
