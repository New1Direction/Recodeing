//! What a Walk Away run made is not lost, and is not said to be committed when it is not.

use super::{
    FinishLineRequest, FinishLineResult, collect_worktree_diff, execute_finish_line,
    provision_worktree, prune_worktree,
};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const BRANCH: &str = "recode/page-1";

pub(super) fn git(folder: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {said}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A project with one commit, and the worktree of a run that wrote `page.html` in it.
pub(super) fn run() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let project = project.canonicalize().unwrap();
    git(&project, &["init", "-q"]);
    let name = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let start = ["commit", "-q", "--allow-empty", "-m", "start"];
    git(&project, &[&name[..], &start].concat());
    let made = provision_worktree(&project, BRANCH, "wa-1").unwrap();
    fs::write(made.worktree_path.join("page.html"), "<h1>Page</h1>\n").unwrap();
    (temp, project, made.worktree_path)
}

pub(super) fn commit(project: &Path, folder: &Path) -> Result<FinishLineResult, String> {
    let request = FinishLineRequest {
        local_commit_only: true,
        ..FinishLineRequest::default()
    };
    let [message, title, body] = ["Add the page", "Add the page", "It is there."].map(String::from);
    execute_finish_line(
        project, folder, BRANCH, None, message, title, body, &request,
    )
}

#[test]
fn a_login_in_what_git_says_is_hidden() {
    let (_temp, project, _) = run();
    let alias = "!echo no answer from https://someone:not-a-real-one@example.invalid/x >&2; exit 1";
    git(&project, &["config", "alias.fail", alias]);
    let said = super::git_stdout(&project, &["fail"]).unwrap_err();
    let shown = r#"git ["fail"] failed: no answer from https://"#;
    assert!(said.starts_with(shown), "{said}");
    assert!(!said.contains("not-a-real-one"), "{said}");
}

#[test]
fn a_run_whose_changes_cannot_be_read_is_not_said_to_be_committed() {
    let (_temp, project, folder) = run();
    // Git stops at this setting when it is asked for the status, and not when it stages files.
    git(
        &folder,
        &["config", "status.showUntrackedFiles", "nonsense"],
    );

    let refused = commit(&project, &folder).expect_err("the page is not committed");

    assert!(
        refused.contains("Git cannot tell what is uncommitted"),
        "{refused}"
    );
    assert!(folder.join("page.html").exists());
}

#[test]
fn a_run_that_left_its_branch_is_not_said_to_be_committed_there() {
    let (_temp, project, folder) = run();
    git(&folder, &["checkout", "-q", "--detach"]);

    let refused = commit(&project, &folder).expect_err("the branch lacks the page");

    assert!(refused.contains(&format!("not on `{BRANCH}`")), "{refused}");
    assert_eq!(git(&project, &["ls-tree", "--name-only", BRANCH]), "");
}

#[test]
fn a_run_is_committed_on_its_branch() {
    let (_temp, project, folder) = run();

    assert!(commit(&project, &folder).unwrap().commit_sha.is_some());

    assert_eq!(
        git(&project, &["ls-tree", "--name-only", BRANCH]),
        "page.html"
    );
}

#[test]
fn a_diff_that_git_cannot_make_is_not_shown_as_no_changes() {
    let (_temp, project, folder) = run();
    assert_eq!(
        collect_worktree_diff(&project, &folder, None).changed_files,
        ["page.html"]
    );
    let index = git(&folder, &["rev-parse", "--git-path", "index"]);
    fs::write(folder.join(index), "damaged").unwrap();

    let shown = collect_worktree_diff(&project, &folder, None).diff_text;

    assert!(shown.starts_with("Git cannot show the changes"), "{shown}");
}

#[test]
fn every_kind_of_change_is_named() {
    let (_temp, project, folder) = run();
    fs::write(
        folder.join("old name.txt"),
        "a long enough line to be known again\n",
    )
    .unwrap();
    for name in ["gone.txt", "mode é.sh"] {
        fs::write(folder.join(name), name).unwrap();
    }
    git(&folder, &["add", "-A"]);
    let name = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    git(&folder, &[&name[..], &["commit", "-qm", "more"]].concat());

    git(&folder, &["mv", "old name.txt", "new name.txt"]);
    fs::remove_file(folder.join("gone.txt")).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(folder.join("mode é.sh"), mode).unwrap();
    fs::write(folder.join("page.html"), "changed\n").unwrap();

    let mut seen = collect_worktree_diff(&project, &folder, None);
    seen.changed_files.sort();
    let all = ["gone.txt", "mode é.sh", "new name.txt", "page.html"];
    assert_eq!(seen.changed_files, all);
    assert!(
        seen.diff_text.starts_with("diff --git "),
        "{}",
        seen.diff_text
    );
}

#[test]
fn a_new_run_does_not_take_the_folder_of_another() {
    let (_temp, project, folder) = run();

    let refused = provision_worktree(&project, "recode/other", "wa-1").unwrap_err();

    assert!(refused.contains("already there"), "{refused}");
    assert!(folder.join("page.html").exists());
}

#[test]
fn a_worktree_that_was_locked_is_not_removed() {
    let (_temp, project, folder) = run();
    let place = folder.to_str().unwrap();
    git(
        &project,
        &["worktree", "lock", place, "--reason", "still needed"],
    );

    let refused = prune_worktree(&project, &folder, BRANCH, true).unwrap_err();

    assert!(refused.contains("still needed"), "{refused}");
    assert!(folder.join("page.html").exists());
    git(&project, &["worktree", "unlock", place]);
    prune_worktree(&project, &folder, BRANCH, true).unwrap();
    assert!(!folder.exists());
    assert_eq!(git(&project, &["branch", "--list", BRANCH]), "");
}
