//! What a commit of everything may not take, and what it leaves out.

use super::super::ship_release::git_changes;
use super::tests::Project;
use super::*;
use recode_tape::checkout::everything::WORKTREES;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

const WHO: [&str; 6] = [
    "-c",
    "user.name=t",
    "-c",
    "user.email=t@example.invalid",
    "-c",
    "commit.gpgsign=false",
];

impl Project {
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.folder.path().join(name)).unwrap()
    }

    /// The files that the newest commit has.
    async fn committed(&self) -> Vec<String> {
        let files = self.git(&["ls-tree", "-r", "--name-only", "HEAD"]).await;
        files.lines().map(str::to_owned).collect()
    }

    /// A folder that is a repository of its own, with a commit or without one.
    async fn start_inside(&self, name: &str, has_commit: bool) {
        let folder = self.folder.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("page.js"), "page\n").unwrap();
        run_git(&folder, &["init", "-q"]).await.unwrap();
        if has_commit {
            save_all(&folder).await;
        }
    }

    /// Nothing was committed, and nothing is staged that was not before.
    async fn is_refused(&self, branch: &str, error: &str) -> String {
        let [before, staged] = [&["for-each-ref"][..], &["diff", "--cached", "--name-only"]];
        let was = (self.git(before).await, self.git(staged).await);
        let stopped = self.commit(branch).await.err().expect(error);
        assert_eq!(stopped.error, error, "{stopped:?}");
        assert_eq!(stopped.status, StatusCode::CONFLICT);
        assert!(stopped.message.starts_with("Nothing was committed"));
        assert_eq!((self.git(before).await, self.git(staged).await), was);
        stopped.message
    }
}

async fn save_all(folder: &Path) {
    run_git(folder, &["add", "-A"]).await.unwrap();
    let save = [&WHO[..], &["commit", "-q", "-m", "work"]].concat();
    run_git(folder, &save).await.unwrap();
}

#[tokio::test]
async fn the_marks_of_a_conflict_are_not_committed() {
    for (what, begin) in [
        ("A merge", &["merge", "other"][..]),
        ("A cherry-pick", &["cherry-pick", "other"]),
        ("A rebase", &["rebase", "other"]),
        ("A revert", &["revert", "--no-edit", "HEAD~1"]),
    ] {
        let project = Project::new().await;
        project.save("app.js", "three\n").await;
        project.save("app.js", "four\n").await;
        let begun = run_git(project.folder.path(), begin).await;
        assert!(begun.is_err(), "{what}: there is a conflict");
        assert!(project.read("app.js").contains("<<<<<<<"), "{what}");

        let told = project.is_refused("main", "git_operation_unfinished").await;
        assert!(told.contains(&format!("{what} in this project")), "{told}");
        assert!(told.contains("`app.js`"), "{told}");
        assert!(project.read("app.js").contains("<<<<<<<"), "{what}");

        // Solved, and still to be finished: the commit would be another one than Git is about to make.
        project.write("app.js", "both\n");
        project.git(&["add", "app.js"]).await;
        let told = project.is_refused("main", "git_operation_unfinished").await;
        assert!(!told.contains("app.js"), "{told}");
    }
}

#[tokio::test]
async fn a_conflict_that_no_merge_left_is_not_committed_either() {
    let project = Project::new().await;
    project.write("app.js", "mine\n");
    project.git(&["stash", "-q"]).await;
    project.save("app.js", "theirs\n").await;
    let back = run_git(project.folder.path(), &["stash", "pop"]).await;
    assert!(back.is_err(), "there is a conflict");

    let told = project.is_refused("main", "unmerged_files").await;
    assert!(told.contains("`app.js`"), "{told}");

    project.write("app.js", "both\n");
    project.git(&["add", "app.js"]).await;
    assert!(project.commit("main").await.unwrap().committed);
}

#[tokio::test]
async fn the_worktrees_of_threads_are_never_committed() {
    for is_ignored in [false, true] {
        let project = Project::new().await;
        let add = ["worktree", "add", "-q", "-b", "thread"];
        let add = [&add[..], &[".recode/worktrees/one"]].concat();
        project.git(&add).await;
        project.write(".recode/settings.json", "{}\n");
        // As an earlier version did it.
        project.git(&["add", "-A"]).await;
        project.git(&["commit", "-q", "-m", "work"]).await;
        let link = ".recode/worktrees/one".to_owned();
        assert!(project.committed().await.contains(&link));
        if is_ignored {
            project.write(".gitignore", ".recode\n");
        }

        project.write("new.js", "new\n");
        project.write(".recode/worktrees/one/app.js", "work\n");
        let listed = git_changes(project.folder.path(), false).await.unwrap();
        assert!(listed.uncommitted.contains(&"new.js".into()));
        let is_listed = |file: &PathBuf| file.starts_with(WORKTREES);
        assert!(!listed.uncommitted.iter().any(is_listed), "{listed:?}");
        let shipped = project.commit("main").await.unwrap();

        assert!(shipped.committed);
        assert_eq!(shipped.left_out(), "", "{is_ignored}");
        let files = project.committed().await;
        assert!(files.contains(&"new.js".to_owned()), "{files:?}");
        assert!(files.contains(&".recode/settings.json".to_owned()));
        assert!(!files.contains(&link), "{files:?}");
        assert_eq!(project.read(".recode/worktrees/one/app.js"), "work\n");
        let again = project.commit("main").await.unwrap();
        assert!(!again.committed, "they are nothing new: {is_ignored}");
    }
}

#[tokio::test]
async fn what_was_changed_inside_a_submodule_stops_no_commit_and_is_said() {
    let project = Project::new().await;
    let library = Project::new().await;
    let from = library.folder.path().to_str().unwrap();
    let add = ["-c", "protocol.file.allow=always", "submodule", "--quiet"];
    project
        .git(&[&add[..], &["add", from, "lib"]].concat())
        .await;
    project.git(&["commit", "-q", "-m", "with a library"]).await;
    let before = project.git(&["rev-parse", "main"]).await;

    project.write("lib/app.js", "changed\n");
    let shipped = project.commit("main").await.unwrap();
    assert!(!shipped.committed);
    assert_eq!(project.git(&["rev-parse", "main"]).await, before);
    let told = shipped.left_out();
    assert!(told.contains("what was changed in `lib`"), "{told}");

    project.write("new.js", "new\n");
    let shipped = project.commit("main").await.unwrap();
    assert!(shipped.committed);
    assert!(shipped.left_out().contains("`lib`"));

    // Committed there, it is a change of the project as well.
    save_all(&project.folder.path().join("lib")).await;
    let shipped = project.commit("main").await.unwrap();
    assert!(shipped.committed);
    assert_eq!(shipped.left_out(), "");
    let [link, newest] = [
        &["rev-parse", "main:lib"][..],
        &["-C", "lib", "rev-parse", "HEAD"],
    ];
    assert_eq!(project.git(link).await, project.git(newest).await);
}

#[tokio::test]
async fn a_folder_with_a_repository_of_its_own_is_named_before_anything_is_committed() {
    for has_commit in [true, false] {
        let project = Project::new().await;
        project.start_inside("site/shop", has_commit).await;
        let told = project.is_refused("main", "repository_inside").await;
        assert!(told.contains("`site/shop` has a Git repository"), "{told}");
        assert!(told.contains("`.gitignore`"), "{told}");

        // Left out on purpose, on this branch. The other one knows nothing of that.
        project.write(".gitignore", "/site/shop\n");
        assert!(project.commit("main").await.unwrap().committed);
        let told = project.is_refused("other", "repository_inside").await;
        assert!(told.contains("is on `other`"), "{told}");
        project.git(&["switch", "-q", "main"]).await;

        fs::remove_file(project.folder.path().join(".gitignore")).unwrap();
        fs::remove_dir_all(project.folder.path().join("site/shop/.git")).unwrap();
        assert!(project.commit("main").await.unwrap().committed);
        let files = project.committed().await;
        assert!(files.contains(&"site/shop/page.js".to_owned()), "{files:?}");
    }
}

#[tokio::test]
async fn a_folder_without_a_repository_gets_none_when_one_is_inside() {
    let folder = tempfile::tempdir().unwrap();
    let project = Project { folder };
    project.start_inside("shop", true).await;
    let stopped = commit(project.folder.path(), None, "Ship").await;
    let stopped = stopped.err().unwrap();
    assert_eq!(stopped.error, "repository_inside", "{stopped:?}");
    assert!(!project.folder.path().join(".git").exists());
}

#[tokio::test]
async fn a_link_that_is_staged_is_refused_and_one_that_was_committed_is_said() {
    let project = Project::new().await;
    project.start_inside("shop", true).await;
    project.git(&["add", "shop"]).await;
    let told = project.is_refused("main", "repository_inside").await;
    assert!(told.contains("`shop` has a Git repository"), "{told}");

    project.git(&["commit", "-q", "-m", "a link"]).await;
    project.write("new.js", "new\n");
    let shipped = project.commit("main").await.unwrap();
    assert!(shipped.committed);
    let told = shipped.left_out();
    assert!(told.contains("the files in `shop`"), "{told}");
    assert!(told.contains("git submodule add"), "{told}");
}

/// Git is killed after the commit was made and before it could say so.
#[tokio::test]
async fn a_commit_that_may_be_there_is_not_called_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new().await;
    let hooks = project.folder.path().join(".git/own-hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-commit");
    fs::write(&hook, "#!/bin/sh\nkill -9 $PPID\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let hooks = hooks.to_str().unwrap();
    project.git(&["config", "core.hooksPath", hooks]).await;
    let before = project.git(&["rev-parse", "main"]).await;

    project.write("new.js", "new\n");
    let stopped = project.commit("main").await.err().unwrap();

    assert_ne!(project.git(&["rev-parse", "main"]).await, before);
    assert_eq!(stopped.error, "commit_unknown", "{stopped:?}");
    assert!(stopped.message.contains("may have been made"));
    assert!(!stopped.message.contains("Nothing was committed"));
}

#[test]
fn what_git_lists_is_read_as_it_is_written() {
    let status = "1 .M N... 100644 100644 100644 aa bb a file.js\0\
        1 A. N... 000000 100644 100644 00 aa new.js\0\
        1 A. S... 000000 160000 160000 00 cc staged link\0\
        1 .M S.M. 160000 160000 160000 cc cc lib\0\
        1 .M SC.. 160000 160000 160000 cc cc moved\0\
        1 .M S..U 160000 160000 160000 cc cc old link\0\
        u UU N... 100644 100644 100644 100644 aa bb cc in conflict.js\0\
        ? notes.txt\0? a shop/\0? .recode/worktrees/one/\0? .recode/worktrees-of-mine/";
    let index = "100644 aa 0\ta file.js\x00160000 cc 0\tlib\x00160000 cc 0\tmoved\x00\
        160000 cc 0\told link\x00160000 cc 0\tstaged link\x00160000 cc 0\t.recode/worktrees/two\x00";
    let own = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    let expected = Found {
        unfinished: None,
        unmerged: own(&["in conflict.js"]),
        repositories: own(&["a shop", ".recode/worktrees-of-mine", "staged link"]),
        links: own(&["old link"]),
        submodules: own(&["lib"]),
    };
    let submodules = BTreeSet::from(["lib", "moved"]);
    assert_eq!(Found::read(status, index, &submodules), expected);
    assert_eq!(Found::read("", "", &submodules), Found::default());
}
