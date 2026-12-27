//! What a project can hold besides plain files that stay where they are.

use super::{Project, git};
use reqwest::StatusCode;
use serde_json::json;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

impl Project {
    fn leads_to(&self, link: &str) -> PathBuf {
        std::fs::read_link(self.root().join(link)).unwrap()
    }
}

#[tokio::test]
async fn a_link_comes_back_and_what_it_leads_to_is_left_alone() {
    let project = Project::open().await;
    let root = project.root();
    let outside = project.dir.path().join("outside.txt");
    std::fs::write(&outside, "mine\n").unwrap();
    symlink("a.txt", root.join("link")).unwrap();
    symlink("../outside.txt", root.join("out")).unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "links"]);
    let saved = project.checkpoint("good").await;
    std::fs::remove_file(root.join("link")).unwrap();
    symlink("b.txt", root.join("link")).unwrap();
    std::fs::remove_file(root.join("out")).unwrap();
    project.write("out", "a plain file now\n");
    std::fs::write(&outside, "an hour of work\n").unwrap();

    let after = project.rewind(&saved).await;
    assert_eq!(project.leads_to("link"), PathBuf::from("a.txt"));
    assert_eq!(project.leads_to("out"), PathBuf::from("../outside.txt"));
    let read = || std::fs::read_to_string(&outside).unwrap();
    assert_eq!(read(), "an hour of work\n", "not in the project");
    let safety = after["rewind"]["safety_checkpoint"].as_str().unwrap();
    project.rewind(safety).await;
    assert_eq!(project.leads_to("link"), PathBuf::from("b.txt"));
    assert_eq!(project.read("out").unwrap(), "a plain file now\n");
    assert_eq!(read(), "an hour of work\n");
    assert_eq!(project.read("b.txt").unwrap(), "b1\n");
}

#[tokio::test]
async fn a_rewind_does_not_write_through_a_folder_that_leads_out_of_the_project() {
    let project = Project::open().await;
    let root = project.root();
    let outside = project.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("x.txt"), "mine\n").unwrap();
    std::fs::create_dir(root.join("folder")).unwrap();
    project.write("folder/x.txt", "x1\n");
    let saved = project.checkpoint("good").await;
    std::fs::remove_dir_all(root.join("folder")).unwrap();
    symlink("../outside", root.join("folder")).unwrap();
    project.write("a.txt", "a2\n");

    let body = json!({ "checkpoint_id": saved });
    let (status, body) = project.post("rewind", body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "rewind_blocked");
    let text = std::fs::read_to_string(outside.join("x.txt")).unwrap();
    assert_eq!(text, "mine\n");
    assert_eq!(project.leads_to("folder"), PathBuf::from("../outside"));
    assert_eq!(project.read("a.txt").unwrap(), "a2\n", "nothing changed");
}

#[tokio::test]
async fn a_submodule_is_left_alone() {
    let project = Project::open().await;
    let root = project.root();
    let library = project.dir.path().join("library");
    std::fs::create_dir(&library).unwrap();
    git(&library, &["init", "-q", "-b", "main"]);
    std::fs::write(library.join("l.txt"), "l1\n").unwrap();
    git(&library, &["add", "."]);
    git(&library, &["commit", "-q", "-m", "library"]);
    let from = library.to_str().unwrap();
    let allow = ["-c", "protocol.file.allow=always"];
    let add = ["submodule", "--quiet", "add", from, "lib"];
    git(&root, &[&allow[..], &add[..]].concat());
    git(&root, &["commit", "-q", "-m", "with a library"]);
    let commit = || git(&root.join("lib"), &["rev-parse", "HEAD"]);
    let before = commit();

    project.write("a.txt", "a2\n");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a3\n");
    project.write("lib/l.txt", "an hour of work\n");
    let after = project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
    assert_eq!(project.read("lib/l.txt").unwrap(), "an hour of work\n");
    assert_eq!(after["rewind"]["restored"], 1, "{after}");
    assert_eq!(commit(), before);
}

#[tokio::test]
async fn files_that_are_not_checked_out_stay_away() {
    let project = Project::open().await;
    let root = project.root();
    for folder in ["docs", "src"] {
        std::fs::create_dir(root.join(folder)).unwrap();
        project.write(&format!("{folder}/one.txt"), "one\n");
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "two folders"]);
    git(&root, &["sparse-checkout", "set", "docs"]);
    assert_eq!(project.read("src/one.txt"), None);
    let marks = || git(&root, &["ls-files", "-t"]);
    let before = marks();

    let saved = project.checkpoint("good").await;
    project.write("docs/one.txt", "an hour of work\n");
    let after = project.rewind(&saved).await;
    assert_eq!(project.read("docs/one.txt").unwrap(), "one\n");
    assert_eq!(project.read("src/one.txt"), None);
    assert_eq!(after["rewind"]["restored"], 1, "{after}");
    let safety = after["rewind"]["safety_checkpoint"].as_str().unwrap();
    project.rewind(safety).await;
    assert_eq!(project.read("docs/one.txt").unwrap(), "an hour of work\n");
    assert_eq!(project.read("src/one.txt"), None);
    assert_eq!(marks(), before, "Git still knows them as not checked out");
}

#[tokio::test]
async fn a_renamed_file_comes_back_under_its_old_name_and_undoing_that_removes_it() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    git(&project.root(), &["mv", "a.txt", "renamed.txt"]);
    project.write("renamed.txt", "an hour of work\n");
    let after = project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    assert_eq!(project.read("renamed.txt").unwrap(), "an hour of work\n");
    assert_eq!(after["rewind"]["not_in_checkpoint"], 1, "{after}");

    let safety = after["rewind"]["safety_checkpoint"].as_str().unwrap();
    project.rewind(safety).await;
    assert_eq!(project.read("a.txt"), None);
    assert_eq!(project.read("renamed.txt").unwrap(), "an hour of work\n");
}

/// Only where `README.md` and `Readme.md` are the same file.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_rename_that_only_changes_the_case_is_not_counted_as_a_file_left_alone() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    git(&project.root(), &["mv", "a.txt", "A.txt"]);
    project.write("A.txt", "an hour of work\n");
    let after = project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    assert_eq!(after["rewind"]["not_in_checkpoint"], 0, "{after}");
    let safety = after["rewind"]["safety_checkpoint"].as_str().unwrap();
    project.rewind(safety).await;
    assert_eq!(project.read("A.txt").unwrap(), "an hour of work\n");
}
