//! What would be gone with a checkout, and what a commit of everything may take, in real repositories.

use recode_core::Coded;
use recode_tape::checkout::everything::Found;
use recode_tape::checkout::{
    add_worktree, lost_with, lost_with_branch, printed_by, repository_above, said_by,
};
use std::path::{Path, PathBuf};
use std::process::Command;

const BRANCH: &str = "recode/thread";

fn git(folder: &Path, args: &[&str]) {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let mut command = Command::new("git");
    command.args(who).args(["-c", "commit.gpgsign=false"]);
    let done = command.args(args).current_dir(folder).output().unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "git {args:?}: {said}");
}

/// A project with one commit, and a worktree of it on [`BRANCH`].
fn project_and_worktree(top: &Path) -> (PathBuf, PathBuf) {
    let (project, worktree) = (top.join("project"), top.join("worktree"));
    git(top, &["init", "-q", "-b", "main", "project"]);
    git(&project, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let folder = worktree.to_str().unwrap();
    git(&project, &["worktree", "add", "-q", "-b", BRANCH, folder]);
    (project, worktree)
}

fn commit(folder: &Path, name: &str) {
    std::fs::write(folder.join(name), "work\n").unwrap();
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", name]);
}

#[test]
fn a_commit_that_only_its_branch_has_is_lost_with_the_branch_and_not_with_the_folder() {
    let top = tempfile::tempdir().unwrap();
    let (project, worktree) = project_and_worktree(top.path());
    assert!(lost_with_branch(&worktree, BRANCH).unwrap().is_empty());

    commit(&worktree, "a.txt");
    commit(&worktree, "b.txt");
    assert!(lost_with(&worktree).unwrap().is_empty());
    let lost = lost_with_branch(&worktree, BRANCH).unwrap();
    assert_eq!(lost, ["2 commit(s) that only `recode/thread` has"]);

    git(&project, &["merge", "-q", BRANCH]);
    assert!(lost_with_branch(&worktree, BRANCH).unwrap().is_empty());
}

#[test]
fn what_is_uncommitted_is_named_too_and_a_branch_that_is_not_there_is_an_error() {
    let top = tempfile::tempdir().unwrap();
    let (_, worktree) = project_and_worktree(top.path());
    commit(&worktree, "a.txt");
    std::fs::write(worktree.join("b.txt"), "work\n").unwrap();
    let lost = lost_with_branch(&worktree, BRANCH).unwrap();
    assert_eq!(lost.len(), 2, "{lost:?}");
    assert!(lost[0].contains("1 uncommitted file(s)"), "{lost:?}");
    assert!(lost_with_branch(&worktree, "recode/other").is_err());
}

#[test]
fn a_solved_merge_may_end_with_a_commit_only_when_the_person_asks_for_one() {
    let top = tempfile::tempdir().unwrap();
    let (project, _) = project_and_worktree(top.path());
    git(&project, &["switch", "-q", "-c", "theirs"]);
    commit(&project, "a.txt");
    git(&project, &["switch", "-q", "main"]);
    commit(&project, "b.txt");
    assert!(!Found::look(&project, None).unwrap().is_a_merge());
    git(&project, &["merge", "-q", "--no-commit", "theirs"]);

    let found = Found::look(&project, None).unwrap();
    assert!(found.is_a_merge() && found.is_ready_to_finish());
    assert_eq!(found.refuse(true), Ok(()));
    let refused = found.refuse(false).unwrap_err();
    assert_eq!(refused.code(), "git_operation_unfinished");
    assert!(refused.to_string().contains("A merge"), "{refused}");
}

#[test]
fn a_cherry_pick_of_several_commits_does_not_end_with_one() {
    let top = tempfile::tempdir().unwrap();
    let (project, _) = project_and_worktree(top.path());
    git(&project, &["switch", "-q", "-c", "theirs"]);
    commit(&project, "a.txt");
    commit(&project, "b.txt");
    git(&project, &["switch", "-q", "main"]);
    std::fs::write(project.join("a.txt"), "other\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-q", "-m", "ours"]);
    let pick = |commits: &[&str]| {
        let mut command = Command::new("git");
        command
            .arg("cherry-pick")
            .args(commits)
            .current_dir(&project);
        assert!(!command.output().unwrap().status.success(), "it conflicts");
        git(&project, &["add", "-A"]);
        let found = Found::look(&project, None).unwrap();
        git(&project, &["cherry-pick", "--abort"]);
        found
    };
    assert!(!pick(&["theirs~1", "theirs"]).is_ready_to_finish());
    assert!(pick(&["theirs~1"]).is_ready_to_finish());
}

/// What a program that prints `printed` and says `said` ends with, as Git does when something is wrong.
#[cfg(unix)]
fn failed(printed: &str, said: &str) -> std::process::Output {
    let script = "printf %s \"$1\"; printf %s \"$2\" >&2; exit 1";
    let mut shell = Command::new("sh");
    shell.args(["-c", script, "sh", printed, said]);
    shell.output().unwrap()
}

#[cfg(unix)]
#[test]
fn why_git_failed_is_all_that_it_said_without_credentials() {
    let refused = "fatal: unable to access 'https://someone:not-a-real-one@example.invalid/x'";
    let said = said_by(&failed("half an answer", &format!("{refused}\n")));
    assert!(!said.contains("not-a-real-one"), "{said}");
    assert!(
        said.starts_with("fatal: unable to access 'https://"),
        "{said}"
    );
    assert!(said.ends_with("@example.invalid/x'"), "{said}");

    // `git commit` prints what is wrong, and a Git that was killed says nothing.
    assert_eq!(
        said_by(&failed("nothing to commit\n", " \n")),
        "nothing to commit"
    );
    assert_eq!(said_by(&failed("", "")), "");

    // The reason can come after a warning for each file.
    let warnings = "warning: LF will be replaced by CRLF\n".repeat(100);
    let long = failed("", &format!("{warnings}fatal: adding files failed"));
    assert!(said_by(&long).ends_with("fatal: adding files failed"));
    assert!(printed_by(&long).unwrap_err().len() < said_by(&long).len());
}

fn printed(folder: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    let done = command.args(args).current_dir(folder).output().unwrap();
    assert!(done.status.success(), "git {args:?}");
    String::from_utf8_lossy(&done.stdout).trim().to_owned()
}

/// Lets Git run `script` when it has made a worktree.
#[cfg(unix)]
fn hook(project: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let hook = project.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_new_worktree_has_the_commit_that_was_asked_for_and_nothing_uncommitted() {
    let top = tempfile::tempdir().unwrap();
    let (project, _) = project_and_worktree(top.path());
    commit(&project, "a.txt");
    let start = printed(&project, &["rev-parse", "HEAD"]);
    commit(&project, "b.txt");
    std::fs::write(project.join("a.txt"), "not committed\n").unwrap();
    let folder = top.path().join("new");

    add_worktree(&project, "recode/new", &folder, &start).unwrap();

    assert_eq!(printed(&folder, &["rev-parse", "HEAD"]), start);
    assert_eq!(
        printed(&folder, &["branch", "--show-current"]),
        "recode/new"
    );
    let text = std::fs::read_to_string(folder.join("a.txt")).unwrap();
    assert_eq!(text.trim_end(), "work");
    assert!(!folder.join("b.txt").exists());
    let text = std::fs::read_to_string(project.join("a.txt")).unwrap();
    assert_eq!(text, "not committed\n");
    assert_eq!(printed(&project, &["branch", "--show-current"]), "main");
}

#[test]
fn a_branch_or_a_folder_that_is_there_is_refused_and_stays() {
    let top = tempfile::tempdir().unwrap();
    let (project, worktree) = project_and_worktree(top.path());
    commit(&worktree, "a.txt");
    let work = printed(&project, &["rev-parse", BRANCH]);
    let free = top.path().join("free");

    let refused = add_worktree(&project, BRANCH, &free, "HEAD").unwrap_err();
    assert!(refused.contains(BRANCH), "{refused}");
    assert_eq!(printed(&project, &["rev-parse", BRANCH]), work);
    assert!(!free.exists());

    for folder in [worktree.as_path(), Path::new("../worktree")] {
        let refused = add_worktree(&project, "recode/new", folder, "HEAD").unwrap_err();
        assert!(refused.contains("already exists"), "{refused}");
        assert!(worktree.join("a.txt").exists());
        assert_eq!(printed(&project, &["branch", "--list", "recode/new"]), "");
    }
}

#[cfg(unix)]
/// A repository made in a folder whose files another one has would take them out of that one.
#[test]
fn a_folder_with_files_of_a_repository_further_up_is_known() {
    let top = tempfile::tempdir().unwrap();
    let all = top.path().canonicalize().unwrap();
    for folder in ["web/src", "new", "own"] {
        std::fs::create_dir_all(all.join(folder)).unwrap();
        std::fs::write(all.join(folder).join("a.txt"), "a\n").unwrap();
    }
    assert_eq!(repository_above(&all.join("web")), Ok(None));
    git(&all, &["init", "-q"]);
    git(&all, &["add", "web"]);
    git(&all.join("own"), &["init", "-q"]);

    for folder in ["web", "web/src"] {
        let found = repository_above(&all.join(folder));
        assert_eq!(found, Ok(Some(all.clone())), "{folder}");
    }
    // A new project in a home folder that is a repository, for one, is not a part of that.
    for folder in ["", "new", "own"] {
        assert_eq!(repository_above(&all.join(folder)), Ok(None), "{folder}");
    }
    std::fs::write(all.join(".git/index"), "damaged").unwrap();
    assert!(repository_above(&all.join("web")).is_err());
}

#[test]
fn nothing_is_left_of_a_worktree_that_a_hook_stops() {
    let top = tempfile::tempdir().unwrap();
    let (project, _) = project_and_worktree(top.path());
    let before = printed(&project, &["worktree", "list"]);
    hook(&project, "echo stopped by the hook >&2; exit 1");
    let folder = top.path().join("new");

    let why = add_worktree(&project, "recode/new", &folder, "HEAD").unwrap_err();

    assert!(why.contains("stopped by the hook"), "{why}");
    assert!(!folder.exists());
    assert_eq!(printed(&project, &["branch", "--list", "recode/new"]), "");
    assert_eq!(printed(&project, &["worktree", "list"]), before);
}

#[cfg(unix)]
#[test]
fn worktrees_are_made_one_after_another() {
    let top = tempfile::tempdir().unwrap();
    let (project, _) = project_and_worktree(top.path());
    let [busy, overlap] = ["busy", "overlap"].map(|name| top.path().join(name));
    let (busy, seen) = (busy.display(), overlap.display());
    hook(
        &project,
        &format!("if mkdir '{busy}'; then sleep 1; rmdir '{busy}'; else : > '{seen}'; fi"),
    );

    std::thread::scope(|scope| {
        for name in ["one", "other"] {
            let (project, folder) = (&project, top.path().join(name));
            scope.spawn(move || add_worktree(project, name, &folder, "HEAD").unwrap());
        }
    });

    assert!(!overlap.exists());
}
