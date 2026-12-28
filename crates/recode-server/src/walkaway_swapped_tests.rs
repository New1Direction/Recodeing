//! A link that took the place of a run's folder leads nowhere: not Git, not what is shown, not what is removed. Neither
//! does the way up from one that lost its `.git`.

use super::loss_tests::{BRANCH, commit, git, run};
use super::{collect_worktree_diff, provision_worktree, prune_worktree};
use crate::theirs::{MOVED, NO_GIT, PRIVATE, SWAPS, Theirs};
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn nothing_behind_a_link_is_shown_or_committed() {
    for swap in SWAPS {
        let (_temp, _, folder) = run();
        let theirs = Theirs::like(&folder, BRANCH);
        swap(&theirs, &folder);

        let shown = collect_worktree_diff(&folder, None).diff_text;
        let refused = commit(&folder).unwrap_err();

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
    let (temp, _, folder) = run();
    let private = temp.path().join("private.txt");
    fs::write(&private, PRIVATE).unwrap();
    symlink(&private, folder.join("link.txt")).unwrap();

    let shown = collect_worktree_diff(&folder, None);

    assert_eq!(shown.changed_files, ["link.txt", "page.html"]);
    assert!(shown.diff_text.contains("+<h1>Page</h1>"));
    assert!(!shown.diff_text.contains(PRIVATE), "{}", shown.diff_text);
}

/// The next repository that Git finds is the project then.
#[test]
fn your_project_is_not_taken_for_a_folder_that_lost_its_git() {
    let (_temp, project, folder) = run();
    fs::write(project.join("mine.txt"), PRIVATE).unwrap();
    git(&project, &["add", "mine.txt"]);
    fs::remove_file(folder.join(".git")).unwrap();
    let is_now = || {
        let asked = [&["status", "--porcelain"][..], &["for-each-ref"]];
        asked.map(|args| git(&project, args))
    };
    let before = is_now();

    let shown = collect_worktree_diff(&folder, None).diff_text;
    let refused = commit(&folder).unwrap_err();

    assert!(
        shown.contains(NO_GIT) && !shown.contains(PRIVATE),
        "{shown}"
    );
    assert!(refused.contains(NO_GIT), "{refused}");
    assert_eq!(is_now(), before);
}
