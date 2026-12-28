//! A link that took the place of a run's folder leads nowhere: not Git, not what is shown, not what is removed. Neither
//! does the way up from one that lost its `.git`.

use super::loss_tests::{BRANCH, commit, git, run};
use super::{collect_worktree_diff, provision_worktree, prune_worktree};
use crate::theirs::{MOVED, PRIVATE, SWAPS, Theirs};
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn nothing_behind_a_link_is_shown_or_committed() {
    for swap in SWAPS {
        let (_temp, project, folder) = run();
        let theirs = Theirs::like(&folder, BRANCH);
        swap(&theirs, &folder);

        let shown = collect_worktree_diff(&project, &folder, None).diff_text;
        let refused = commit(&project, &folder).unwrap_err();

        assert!(shown.contains(MOVED), "{shown}");
        assert!(refused.contains(MOVED), "{refused}");
        theirs.assert_untouched();
    }
}

#[test]
fn a_folder_is_not_removed_through_a_link_above_it() {
    let (_temp, project, folder) = run();
    let theirs = Theirs::like(&folder, BRANCH);
    theirs.take_place_above(&folder);

    let refused = prune_worktree(&project, &folder, BRANCH, true).unwrap_err();

    assert!(refused.contains(MOVED), "{refused}");
    theirs.assert_untouched();
    // Its work is still there as well.
    git(&project, &["rev-parse", "--verify", BRANCH]);
}

/// The person can be rid of the run then.
#[test]
fn a_link_in_the_place_of_a_folder_is_removed_and_nothing_behind_it() {
    let (_temp, project, folder) = run();
    let theirs = Theirs::like(&folder, BRANCH);
    theirs.take_place(&folder);

    prune_worktree(&project, &folder, BRANCH, true).unwrap();

    assert!(fs::symlink_metadata(&folder).is_err());
    theirs.assert_untouched();
}

/// The commands of a run can take its worktree off Git's list as well. Git then removes the one that the link leads to.
#[test]
fn the_work_of_another_run_is_not_removed_through_a_link_to_it() {
    let (_temp, project, folder) = run();
    let other = provision_worktree(&project, "recode/page-2", "wa-2").unwrap();
    let work = other.worktree_path.join("new.txt");
    fs::write(&work, "work\n").unwrap();
    fs::rename(&folder, folder.with_extension("moved")).unwrap();
    symlink(&other.worktree_path, &folder).unwrap();
    fs::remove_dir_all(project.join(".git/worktrees/wa-1")).unwrap();

    prune_worktree(&project, &folder, BRANCH, true).unwrap();

    assert!(work.exists());
    assert!(fs::symlink_metadata(&folder).is_err());
}

#[test]
fn a_run_gets_no_folder_behind_a_link() {
    for linked in [".recode", ".recode/worktrees"] {
        let (_temp, project, folder) = run();
        let theirs = Theirs::like(&folder, "main");
        let link = project.join(linked);
        fs::rename(&link, link.with_extension("moved")).unwrap();
        symlink(theirs.around(), &link).unwrap();

        provision_worktree(&project, "recode/page-2", "wa-2").unwrap_err();

        theirs.assert_untouched();
    }
}

/// An agent can make one to a file that it may not read itself.
#[test]
fn a_new_link_is_named_and_not_shown_with_what_is_behind_it() {
    let (temp, project, folder) = run();
    let private = temp.path().join("private.txt");
    fs::write(&private, PRIVATE).unwrap();
    symlink(&private, folder.join("link.txt")).unwrap();

    let shown = collect_worktree_diff(&project, &folder, None);

    assert_eq!(shown.changed_files, ["link.txt", "page.html"]);
    assert!(shown.diff_text.contains("+<h1>Page</h1>"));
    assert!(!shown.diff_text.contains(PRIVATE), "{}", shown.diff_text);
}

/// Tampering or deleting `<worktree>/.git` never leaks the project's uncommitted files or runs
/// attacker Git config, and an unregistered folder is refused outright.
#[test]
fn your_project_is_not_taken_for_a_folder_that_lost_its_git() {
    let (temp, project, folder) = run();
    fs::write(project.join("mine.txt"), PRIVATE).unwrap();
    git(&project, &["add", "mine.txt"]);
    let evil = temp.path().join("evil");
    let marker = temp.path().join("PWNED");
    fs::create_dir(&evil).unwrap();
    git(&evil, &["init", "-q", "-b", "main"]);
    let cfg = format!(
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tfsmonitor = sh -c 'touch \"{}\" && echo'\n",
        marker.display()
    );
    fs::write(evil.join(".git/config"), cfg).unwrap();

    let is_project_now = || git(&project, &["status", "--porcelain"]);
    let before_status = is_project_now();

    // Forged `gitdir:` pointer to `evil/.git` is ignored; diff and commit operate on the real worktree.
    fs::write(
        folder.join(".git"),
        format!("gitdir: {}\n", evil.join(".git").display()),
    )
    .unwrap();
    let shown = collect_worktree_diff(&project, &folder, None);
    assert_eq!(shown.changed_files, ["page.html"]);
    assert!(!shown.diff_text.contains(PRIVATE), "{}", shown.diff_text);
    assert!(!marker.exists(), "evil fsmonitor executed on diff!");

    // Deleting `.git` still lets the finish line commit onto `BRANCH` without touching `project`.
    fs::remove_file(folder.join(".git")).unwrap();
    commit(&project, &folder).unwrap();
    assert_eq!(
        git(&project, &["ls-tree", "--name-only", BRANCH]),
        "page.html"
    );
    assert_eq!(is_project_now(), before_status);
    assert!(!marker.exists(), "evil fsmonitor executed on commit!");

    // An unregistered directory inside `project` is refused rather than walking up to `project`.
    let rogue = project.join(".recode/worktrees/unregistered");
    fs::create_dir_all(&rogue).unwrap();
    fs::write(rogue.join("rogue.txt"), "x\n").unwrap();
    let shown = collect_worktree_diff(&project, &rogue, None).diff_text;
    let refused = commit(&project, &rogue).unwrap_err();
    assert!(
        shown.contains("not a registered worktree") && !shown.contains(PRIVATE),
        "{shown}"
    );
    assert!(refused.contains("not a registered worktree"), "{refused}");
    assert_eq!(is_project_now(), before_status);
}
