//! A project's own `.git/config` can name programs. To look at the project must not run them.

use super::{Project, git};
use crate::project_git;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

impl Project {
    /// A command for a setting. It notes in `ran` that it was run.
    fn program(&self, name: &str, then: &str) -> String {
        let ran = self.dir.path().join("ran");
        std::fs::create_dir_all(&ran).unwrap();
        format!("touch '{}/{name}'; {then}", ran.display())
    }

    /// The programs that were run.
    fn ran(&self) -> Vec<String> {
        let listed = std::fs::read_dir(self.dir.path().join("ran")).unwrap();
        listed
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    fn set(&self, name: &str, value: &str) {
        git(&self.root(), &["config", name, value]);
    }

    fn script(&self, file: &Path, name: &str) {
        let text = format!("#!/bin/sh\n{}\n", self.program(name, "exit 0"));
        std::fs::write(file, text).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(file, mode).unwrap();
    }

    pub(super) async fn get(&self, route: &str) -> Value {
        let (status, answer) = self.try_get(route).await;
        assert_eq!(status, StatusCode::OK, "{route}: {answer}");
        answer
    }

    pub(super) async fn try_get(&self, route: &str) -> (StatusCode, Value) {
        let request = reqwest::Client::new().get(format!("{}{route}", self.base));
        let reply = request.bearer_auth(&self.token).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    /// Everything the dashboard does to show the project's changes.
    async fn look(&self) -> Value {
        self.get("/api/ship/preflight").await;
        self.get("/api/changes/tour/ranges").await;
        self.post("tour", json!({ "range": "working" })).await;
        self.get("/api/changes").await
    }
}

/// The files that `/api/changes` lists.
fn shown(view: &Value) -> Vec<&str> {
    let files = view["files"].as_array().unwrap().iter();
    files.map(|file| file["path"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn looking_at_a_project_runs_nothing_that_its_settings_name() {
    let project = Project::open().await;
    let root = project.root();
    let names = ["one.f", "two.g", "three.d", "four.t"];
    for name in names {
        project.write(name, "1\n");
    }
    let rules = "*.f filter=f\n*.g filter=a=b\n*.d diff=d\n*.t diff=t\n";
    project.write(".gitattributes", rules);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "more"]);
    let hooks = project.dir.path().join("hooks");
    std::fs::create_dir(&hooks).unwrap();
    project.script(&hooks.join("post-index-change"), "hook");
    let gpg = project.dir.path().join("gpg");
    project.script(&gpg, "gpg");

    project.set("filter.f.clean", &project.program("clean", "cat"));
    project.set("filter.f.required", "true");
    project.set("filter.a=b.process", &project.program("process", "exit 1"));
    project.set("diff.external", &project.program("external", "exit 0"));
    project.set("diff.d.command", &project.program("command", "exit 0"));
    project.set("diff.t.textconv", &project.program("textconv", "exit 0"));
    project.set("core.fsmonitor", &project.program("fsmonitor", "exit 1"));
    project.set("core.hooksPath", hooks.to_str().unwrap());
    project.set("log.showSignature", "true");
    project.set("gpg.program", gpg.to_str().unwrap());
    // Git 2.54 and later.
    project.set("hook.mine.event", "post-index-change");
    project.set("hook.mine.command", &project.program("named-hook", ":"));
    for name in names {
        // As long as before, so that Git has to look into it.
        project.write(name, "2\n");
    }

    let view = project.look().await;
    assert_eq!(project.ran(), Vec::<String>::new(), "{view}");
    assert_eq!(shown(&view).len(), names.len(), "{view}");
    assert_eq!(
        view["files"][0]["hunks"][0]["lines"],
        json!(["-1", "+2"]),
        "{view}"
    );

    let saved = project.checkpoint("good").await;
    project.write("one.f", "3\n");
    let after = project.rewind(&saved).await;
    assert_eq!(after["rewind"]["restored"], 1, "{after}");
    let seen = project.seen("four.t").await;
    let hunk = json!({ "hunk_index": 0 });
    project.changed("revert-hunk", &seen, hunk).await;
    assert_eq!(project.read("four.t").unwrap(), "1\n");
    assert_eq!(project.ran(), Vec::<String>::new());
}

#[tokio::test]
async fn looking_at_a_project_does_not_run_what_would_fetch_a_missing_file() {
    let project = Project::open().await;
    let root = project.root();
    let object = git(&root, &["rev-parse", "HEAD:a.txt"]);
    let (folder, file) = object.trim().split_at(2);
    let object = root.join(".git/objects").join(folder).join(file);
    std::fs::remove_file(object).unwrap();
    project.set("core.repositoryFormatVersion", "1");
    project.set("extensions.partialClone", "origin");
    project.set("remote.origin.url", root.to_str().unwrap());
    project.set("remote.origin.promisor", "true");
    let fetch = project.program("fetch", "exit 1");
    project.set("remote.origin.uploadpack", &fetch);
    project.write("a.txt", "a2\n");
    project.look().await;
    assert_eq!(project.ran(), Vec::<String>::new());
}

/// Git can also take a missing file from a bundle. That runs nothing, but it writes into the repository.
#[tokio::test]
async fn looking_at_a_project_brings_nothing_into_its_repository() {
    let project = Project::open().await;
    let root = project.root();
    let bundle = project.dir.path().join("more.bundle");
    let bundle = bundle.to_str().unwrap();
    git(&root, &["bundle", "create", "--quiet", bundle, "main"]);
    let object = git(&root, &["rev-parse", "HEAD:a.txt"]);
    let (folder, file) = object.trim().split_at(2);
    let object = root.join(".git/objects").join(folder).join(file);
    std::fs::remove_file(object).unwrap();
    project.set("core.repositoryFormatVersion", "1");
    project.set("extensions.partialClone", "origin");
    project.set("remote.origin.url", root.to_str().unwrap());
    project.set("remote.origin.promisor", "true");
    project.set("fetch.bundleURI", bundle);
    project.write("a.txt", "a2\n");
    let before = git(&root, &["for-each-ref"]);
    project.look().await;
    assert_eq!(git(&root, &["for-each-ref"]), before);
}

#[tokio::test]
async fn looking_at_a_merge_does_not_run_the_projects_merge_programs() {
    let project = Project::open().await;
    let root = project.root();
    git(&root, &["checkout", "-q", "-b", "side"]);
    project.write("a.txt", "side\n");
    git(&root, &["commit", "-q", "-a", "-m", "side"]);
    git(&root, &["checkout", "-q", "main"]);
    project.write("a.txt", "main\n");
    git(&root, &["commit", "-q", "-a", "-m", "main"]);
    let ours = ["merge", "-q", "-s", "ours", "-m", "merged", "side"];
    git(&root, &ours);
    project.write(".gitattributes", "*.txt merge=m\n");
    project.set("merge.m.driver", &project.program("merge", "exit 0"));
    project.set("log.diffMerges", "remerge");
    let merges = ["log", "-m", "-p"];
    let shown = project_git::look(&root, &merges).await.output().await;
    let shown = shown.unwrap();
    assert!(shown.status.success(), "{shown:?}");
    assert_eq!(project.ran(), Vec::<String>::new());
}

#[tokio::test]
async fn looking_at_a_project_does_not_run_what_its_submodule_names() {
    let project = Project::open().await;
    let root = project.root();
    let library = project.dir.path().join("library");
    std::fs::create_dir(&library).unwrap();
    git(&library, &["init", "-q", "-b", "main"]);
    std::fs::write(library.join("l.txt"), "l1\n").unwrap();
    std::fs::write(library.join(".gitattributes"), "*.txt filter=f\n").unwrap();
    git(&library, &["add", "."]);
    git(&library, &["commit", "-q", "-m", "library"]);
    let from = library.to_str().unwrap();
    let allow = ["-c", "protocol.file.allow=always"];
    let add = ["submodule", "--quiet", "add", from, "lib"];
    git(&root, &[&allow[..], &add[..]].concat());
    git(&root, &["commit", "-q", "-m", "with a library"]);
    let lib: PathBuf = root.join("lib");
    let clean = project.program("clean", "cat");
    git(&lib, &["config", "filter.f.clean", &clean]);
    let external = project.program("external", "exit 0");
    git(&lib, &["config", "diff.external", &external]);
    project.write("lib/l.txt", "l2\n");
    let view = project.look().await;
    assert_eq!(project.ran(), Vec::<String>::new(), "{view}");

    git(
        &lib,
        &["-c", "filter.f.clean=", "commit", "-q", "-am", "new"],
    );
    // Whether the project asks for the edits in it, or only for its commits.
    for shown_as in ["diff", "log", "short"] {
        project.set("diff.submodule", shown_as);
        let view = project.look().await;
        assert_eq!(shown(&view), ["lib"], "at another commit");
        assert_eq!(project.ran(), Vec::<String>::new(), "{shown_as}");
    }
}

/// Without the filter, a commit would hold what the filter is there to keep out of it.
#[tokio::test]
async fn a_commit_still_goes_through_the_projects_filter() {
    let project = Project::open().await;
    project.write(".gitattributes", "*.key filter=hide\n");
    let hide = project.program("clean", "tr a-z A-Z");
    project.set("filter.hide.clean", &hide);
    project.set("user.name", "Test");
    project.set("user.email", "test@example.com");
    project.write("my.key", "secret\n");
    let (status, body) = project.post("commit", json!({ "message": "a key" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(git(&project.root(), &["show", "HEAD:my.key"]), "SECRET\n");

    // The page shows what is in the file. To stage that would go around the filter, and to take a part
    // of it back would write what Git stores into the file.
    project.write("my.key", "another secret\n");
    let seen = project.seen("my.key").await;
    for action in ["stage-hunk", "revert-hunk", "revert-line"] {
        let hunk = json!({ "hunk_index": 0, "line": 1 });
        let (status, body) = project.change(action, &seen, hunk).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"], "filtered_file", "{body}");
    }
    assert_eq!(git(&project.root(), &["show", ":my.key"]), "SECRET\n");
    assert_eq!(project.read("my.key").unwrap(), "another secret\n");
}
