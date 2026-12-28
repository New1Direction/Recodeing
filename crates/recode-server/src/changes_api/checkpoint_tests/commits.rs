//! The Commit button takes everything, and nothing that makes no sense in a commit.

use super::{Project, git};
use crate::changes_api::commit::commit_everything;
use crate::tests::test_state;
use crate::theirs::Theirs;
use reqwest::StatusCode;
use serde_json::{Value, json};

impl Project {
    async fn commit(&self) -> (StatusCode, Value) {
        self.post("commit", json!({ "message": "All of it" })).await
    }

    fn newest(&self) -> String {
        git(&self.root(), &["log", "-1", "--format=%s"])
    }
}

#[tokio::test]
async fn a_commit_of_everything_has_everything_and_says_when_there_is_nothing() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    project.write("new.txt", "new\n");
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["committed"], true);
    assert_eq!(answer["left_out"], "");
    assert_eq!(git(&project.root(), &["show", "HEAD:new.txt"]), "new\n");
    assert_eq!(git(&project.root(), &["show", "HEAD:a.txt"]), "a2\n");

    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], "nothing_to_commit");
}

/// A project can lie in a folder that the commands of an agent somewhere else may write.
#[tokio::test]
async fn nothing_behind_a_link_in_the_place_of_the_project_is_committed() {
    let project = Project::open().await;
    let theirs = Theirs::like(&project.root(), "main");
    theirs.take_place(&project.root());

    let (status, answer) = project.commit().await;

    assert!(!status.is_success(), "{answer}");
    theirs.assert_untouched();
}

#[tokio::test]
async fn an_unfinished_merge_and_a_repository_inside_are_not_committed() {
    let project = Project::open().await;
    let root = project.root();
    conflicting(&project);
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "git_operation_unfinished");
    assert_eq!(project.newest(), "ours\n");
    git(&root, &["merge", "--abort"]);

    std::fs::create_dir(root.join("site")).unwrap();
    git(&root.join("site"), &["init", "-q"]);
    project.write("site/page.html", "work\n");
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "repository_inside");
    assert!(answer["message"].as_str().unwrap().contains("`site`"));
    assert_eq!(project.newest(), "ours\n");
}

/// `git merge theirs`, or `git rebase theirs`. Git asks who does it, and ends before the conflict when it cannot tell.
fn stops_at_a_conflict(root: &std::path::Path, what: &str) {
    let mut command = std::process::Command::new("git");
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    command.args(who).args([what, "theirs"]).current_dir(root);
    let done = command.output().unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(
        !done.status.success() && said.contains("CONFLICT"),
        "{said}"
    );
}

/// Two branches that changed the same line, and a merge of them that stopped there.
fn conflicting(project: &Project) {
    let root = project.root();
    git(&root, &["switch", "-q", "-c", "theirs"]);
    project.write("a.txt", "theirs\n");
    git(&root, &["commit", "-q", "-a", "-m", "theirs"]);
    git(&root, &["switch", "-q", "main"]);
    project.write("a.txt", "ours\n");
    git(&root, &["commit", "-q", "-a", "-m", "ours"]);
    stops_at_a_conflict(&root, "merge");
}

#[tokio::test]
async fn a_merge_ends_with_the_commit_once_its_conflicts_are_solved() {
    let project = Project::open().await;
    let root = project.root();
    conflicting(&project);
    project.write("a.txt", "both\n");
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::CONFLICT, "not marked yet: {answer}");
    git(&root, &["add", "a.txt"]);
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let parents = git(&root, &["log", "-1", "--format=%P %s"]);
    assert_eq!(parents.split(' ').count(), 5, "two parents: {parents}");
    assert_eq!(git(&root, &["show", "HEAD:a.txt"]), "both\n");
    let (_, answer) = project.commit().await;
    assert_eq!(answer["error"], "nothing_to_commit", "it is over");
}

/// Git records a merge also when all of it was decided for the branch that is there.
#[tokio::test]
async fn a_merge_that_changes_no_file_is_committed_too() {
    let project = Project::open().await;
    conflicting(&project);
    project.write("a.txt", "ours\n");
    git(&project.root(), &["add", "a.txt"]);
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(project.newest(), "All of it\n");
}

#[tokio::test]
async fn a_rebase_that_stopped_does_not_end_with_the_commit() {
    let project = Project::open().await;
    let root = project.root();
    conflicting(&project);
    git(&root, &["merge", "--abort"]);
    stops_at_a_conflict(&root, "rebase");
    project.write("a.txt", "both\n");
    git(&root, &["add", "a.txt"]);
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let said = answer["message"].as_str().unwrap();
    assert!(said.contains("A rebase"), "{said}");
}

/// A hook can run the tests for minutes.
#[tokio::test]
async fn a_message_reaches_the_agent_while_a_hook_of_the_commit_runs() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::open().await;
    let root = project.root();
    let hook = root.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let text = "#!/bin/sh\n: > .git/begun\nwhile ! test -e .git/go; do sleep 0.05; done\n";
    std::fs::write(&hook, text).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut state = std::sync::Arc::into_inner(test_state("demo", None)).unwrap();
    state.project_dir = std::sync::RwLock::new(root.clone());
    project.write("a.txt", "a2\n");
    let state = std::sync::Arc::new(state);
    let shared = state.clone();
    let commit =
        tokio::spawn(
            async move { commit_everything(&shared, br#"{"message":"All of it"}"#).await },
        );
    let is_in_the_hook = async {
        while !root.join(".git/begun").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let wait = std::time::Duration::from_secs(20);
    tokio::time::timeout(wait, is_in_the_hook).await.unwrap();

    let line = r#"{"type":"user","message":{"content":"go on"}}"#;
    let soon = std::time::Duration::from_secs(2);
    let handed_on = tokio::time::timeout(soon, state.files_gate.message(line)).await;
    assert!(handed_on.is_ok_and(|handed_on| handed_on.is_ok()));
    assert!(!commit.is_finished());

    std::fs::write(root.join(".git/go"), "").unwrap();
    let (status, answer) = commit.await.unwrap().unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[tokio::test]
async fn a_commit_waits_for_a_rewind_and_has_all_of_it() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a3\n");
    let (rewind, held) = project.held_rewind(&saved).await;
    let commit = project.request("commit", &json!({ "message": "All of it" }));
    let commit = tokio::spawn(async move { commit.send().await.unwrap().status() });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!commit.is_finished(), "it waits");
    assert_eq!(project.newest(), "init\n");

    drop(held);
    assert_eq!(rewind.await.unwrap().0, StatusCode::OK);
    assert_eq!(commit.await.unwrap(), StatusCode::OK);
    assert_eq!(git(&project.root(), &["show", "HEAD:a.txt"]), "a2\n");
}

#[tokio::test]
async fn a_project_in_a_folder_of_a_repository_is_committed_with_its_submodule() {
    let project = Project::open().await;
    let root = project.root();
    let top = root.parent().unwrap();
    std::fs::rename(root.join(".git"), top.join(".git")).unwrap();
    let library = tempfile::tempdir().unwrap();
    git(library.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(library.path().join("lib.txt"), "1\n").unwrap();
    git(library.path(), &["add", "."]);
    git(library.path(), &["commit", "-q", "-m", "lib"]);
    let from = library.path().to_str().unwrap();
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    git(&root, &[&add[..], &[from, "lib"]].concat());
    project.write("new.txt", "new\n");
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["left_out"], "");
    assert_eq!(git(&root, &["show", "HEAD:project/new.txt"]), "new\n");

    project.write("lib/lib.txt", "2\n");
    project.write("new.txt", "newer\n");
    let (status, answer) = project.commit().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let left_out = answer["left_out"].as_str().unwrap();
    assert!(left_out.contains("`project/lib`"), "{left_out}");
}
