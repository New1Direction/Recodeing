//! Keeping one variant of a bake-off: what it changed comes into the project, and nothing else.

use super::super::snapshot::{Moment, act};
use super::super::winner::{Winner, keep_winner};
use super::{Project, git};
use crate::tests::{temp_dirs, test_state};
use crate::theirs::{MOVED, SWAPS, Theirs};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A bake-off that was started and whose variants did nothing yet.
struct BakeOff {
    id: String,
    /// The folder of variant A.
    a: PathBuf,
}

impl BakeOff {
    fn put(&self, name: &str, text: &str) {
        let file = self.a.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn remove(&self, name: &str) {
        std::fs::remove_file(self.a.join(name)).unwrap();
    }
}

impl Project {
    async fn bake_off_request(&self, route: &str, body: &Value) -> (StatusCode, Value) {
        let reply = reqwest::Client::new()
            .post(format!("{}/api/bakeoff{route}", self.base))
            .header("Origin", &self.base)
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    async fn bake_off(&self) -> BakeOff {
        let start = json!({ "prompt": "New header", "auto_run": false });
        let (status, started) = self.bake_off_request("", &start).await;
        assert_eq!(status, StatusCode::OK, "{started}");
        let started = &started["bakeoff"];
        BakeOff {
            id: started["id"].as_str().unwrap().to_owned(),
            a: PathBuf::from(started["variant_a"]["worktree_dir"].as_str().unwrap()),
        }
    }

    async fn try_to_keep(&self, bake: &BakeOff, anyway: &Value) -> (StatusCode, Value) {
        let body = json!({ "winner": "a", "anyway": anyway });
        self.bake_off_request(&format!("/{}/apply", bake.id), &body)
            .await
    }

    async fn keep(&self, bake: &BakeOff) -> Value {
        let (status, answer) = self.try_to_keep(bake, &Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    }

    /// Keeping the variant is refused as `error`, and nothing has changed or is on the list.
    async fn refused(&self, bake: &BakeOff, error: &str) -> Value {
        let files = || git(&self.root(), &["status", "--porcelain", "-uall"]);
        let (before, listed) = (files(), self.view().await["checkpoints"].clone());
        let (status, answer) = self.try_to_keep(bake, &Value::Null).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["error"], error, "{answer}");
        assert_eq!(files(), before, "{answer}");
        assert_eq!(self.view().await["checkpoints"], listed);
        answer
    }
}

fn said(answer: &Value) -> &str {
    answer["message"].as_str().unwrap()
}

#[tokio::test]
async fn only_what_the_variant_changed_comes_into_the_project() {
    let project = Project::open().await;
    project.write("gone.txt", "gone\n");
    project.write("b.txt", "b2 not committed\n");
    let bake = project.bake_off().await;
    bake.put("a.txt", "a of the variant\n");
    bake.put("new/page.html", "<h1>new</h1>\n");
    bake.remove("gone.txt");
    // Meanwhile, files that the variant did not touch.
    project.write("b.txt", "b3 an hour of work\n");
    project.write("mine.txt", "mine\n");

    let answer = project.keep(&bake).await;
    assert_eq!(project.read("a.txt").unwrap(), "a of the variant\n");
    assert_eq!(project.read("new/page.html").unwrap(), "<h1>new</h1>\n");
    assert_eq!(project.read("gone.txt"), None);
    assert_eq!(project.read("b.txt").unwrap(), "b3 an hour of work\n");
    assert_eq!(project.read("mine.txt").unwrap(), "mine\n");
    assert_eq!(answer["applied"], true, "{answer}");
    assert_eq!(answer["files_applied"], 2, "{answer}");
    assert_eq!(answer["files_removed"], 1, "{answer}");
    assert_eq!(answer["safety_label"], "Before keeping variant A");

    // All of it can be taken back.
    let copy = answer["safety_checkpoint"].as_str().unwrap();
    project.write("b.txt", "b4\n");
    project.rewind(copy).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    assert_eq!(project.read("gone.txt").unwrap(), "gone\n");
    assert_eq!(project.read("new/page.html"), None);
    assert_eq!(project.read("b.txt").unwrap(), "b3 an hour of work\n");
}

#[tokio::test]
async fn a_file_that_you_changed_as_well_is_not_replaced_unless_you_say_so() {
    let project = Project::open().await;
    project.write("both.txt", "start\n");
    project.write("gone.txt", "start\n");
    let bake = project.bake_off().await;
    bake.put("both.txt", "of the variant\n");
    bake.remove("gone.txt");
    bake.put("added.txt", "of the variant\n");
    bake.put("a.txt", "a of the variant\n");
    project.write("both.txt", "mine\n");
    project.write("gone.txt", "mine\n");
    // Made since, by the same name.
    project.write("added.txt", "mine\n");

    let answer = project.refused(&bake, "changed_since_bakeoff").await;
    let names = json!(["added.txt", "both.txt", "gone.txt"]);
    assert_eq!(answer["files"], names, "{answer}");
    assert!(said(&answer).contains("`both.txt`"), "{answer}");

    // "Anyway" is for what was named, as it was then.
    let anyway = answer["anyway"].clone();
    project.write("both.txt", "mine, and more\n");
    let (status, answer) = project.try_to_keep(&bake, &anyway).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(project.read("both.txt").unwrap(), "mine, and more\n");
    assert_ne!(answer["anyway"], anyway);

    let (status, answer) = project.try_to_keep(&bake, &answer["anyway"]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(project.read("both.txt").unwrap(), "of the variant\n");
    assert_eq!(project.read("added.txt").unwrap(), "of the variant\n");
    assert_eq!(project.read("gone.txt"), None);
    project
        .rewind(answer["safety_checkpoint"].as_str().unwrap())
        .await;
    assert_eq!(project.read("both.txt").unwrap(), "mine, and more\n");
    assert_eq!(project.read("added.txt").unwrap(), "mine\n");
    assert_eq!(project.read("gone.txt").unwrap(), "mine\n");
}

#[tokio::test]
async fn a_file_that_is_already_as_the_variant_has_it_is_no_conflict() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    bake.put("a.txt", "the same\n");
    bake.remove("b.txt");
    project.write("a.txt", "the same\n");
    std::fs::remove_file(project.root().join("b.txt")).unwrap();
    let answer = project.keep(&bake).await;
    assert_eq!(answer["files_applied"], 0, "{answer}");
    assert_eq!(answer["files_removed"], 0, "{answer}");
}

/// Git ignores it, so it is in no snapshot, and it is the person's all the same.
#[tokio::test]
async fn an_ignored_file_by_the_name_of_a_new_one_is_a_conflict() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    bake.put("local.cfg", "of the variant\n");
    project.write(".git/info/exclude", "");
    project.write("local.cfg", "mine\n");
    // Ignored in the project only, not where the variant is.
    project.write(".gitignore", "local.cfg\n");
    let answer = project.refused(&bake, "changed_since_bakeoff").await;
    assert_eq!(answer["files"], json!(["local.cfg"]), "{answer}");
    let (status, answer) = project.try_to_keep(&bake, &answer["anyway"]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let copy = answer["safety_checkpoint"].as_str().unwrap();
    project.rewind(copy).await;
    assert_eq!(project.read("local.cfg").unwrap(), "mine\n");
}

#[tokio::test]
async fn the_winner_of_another_project_is_not_written_into_this_one() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    bake.put("a.txt", "a of the variant\n");
    let other = project.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    std::fs::write(other.join("a.txt"), "of the other project\n").unwrap();
    let is_open = async || {
        project.get(&format!("/api/bakeoff/{}", bake.id)).await["bakeoff"]["is_of_open_project"]
            .clone()
    };
    assert_eq!(is_open().await, true);
    project.switch(&other).await;
    assert_eq!(is_open().await, false, "so the page offers no button");
    let listed = project.get("/api/bakeoff").await;
    assert_eq!(listed["bakeoffs"][0]["is_of_open_project"], false);

    let (status, answer) = project.try_to_keep(&bake, &Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "other_project", "{answer}");
    assert!(said(&answer).contains("/project`"), "{answer}");
    let there = std::fs::read_to_string(other.join("a.txt")).unwrap();
    assert_eq!(there, "of the other project\n");
}

#[tokio::test]
async fn files_come_as_they_are_with_links_and_the_right_to_run() {
    let project = Project::open().await;
    project.write("run.sh", "#!/bin/sh\n");
    project.write("private.txt", "1\n");
    let mode = |name: &str| {
        let meta = std::fs::metadata(project.root().join(name)).unwrap();
        meta.permissions().mode() & 0o777
    };
    let only_me = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(project.root().join("private.txt"), only_me).unwrap();
    std::os::unix::fs::symlink("a.txt", project.root().join("link")).unwrap();
    let bake = project.bake_off().await;
    let runs = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(bake.a.join("run.sh"), runs).unwrap();
    bake.put("private.txt", "2\r\n\u{fffd}\n");
    std::fs::write(bake.a.join("bytes"), b"\xff\x00\r\n").unwrap();
    bake.remove("link");
    std::os::unix::fs::symlink("b.txt", bake.a.join("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", bake.a.join("new link")).unwrap();

    project.keep(&bake).await;
    assert_eq!(mode("run.sh") & 0o100, 0o100);
    assert_eq!(mode("private.txt"), 0o600, "still private");
    assert_eq!(project.read("private.txt").unwrap(), "2\r\n\u{fffd}\n");
    let bytes = std::fs::read(project.root().join("bytes")).unwrap();
    assert_eq!(bytes, b"\xff\x00\r\n");
    let leads = |name: &str| std::fs::read_link(project.root().join(name)).unwrap();
    assert_eq!(leads("link"), Path::new("b.txt"));
    assert_eq!(leads("new link"), Path::new("nowhere"));
}

#[tokio::test]
async fn what_cannot_be_read_stops_it_and_is_named() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    let bake = project.bake_off().await;
    bake.put("a.txt", "a of the variant\n");
    bake.put("closed/new.txt", "new\n");
    bake.put("locked.txt", "new\n");
    let set = |name: &str, mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(bake.a.join(name), mode).unwrap();
    };
    for (name, back) in [("closed", 0o755), ("locked.txt", 0o644)] {
        set(name, 0o000);
        let (status, answer) = project.try_to_keep(&bake, &Value::Null).await;
        set(name, back);
        assert!(!status.is_success(), "{answer}");
        assert!(said(&answer).contains(name), "{answer}");
        assert_eq!(project.read("a.txt").unwrap(), "a2\n");
    }
    project.keep(&bake).await;
}

#[tokio::test]
async fn what_is_not_taken_over_is_named() {
    let project = Project::open().await;
    project.write(".gitignore", "dist/\n*.log\n");
    let bake = project.bake_off().await;
    bake.put("a.txt", "a of the variant\n");
    bake.put("dist/index.html", "built\n");
    bake.put("run.log", "log\n");
    bake.put("node_modules/x/index.js", "x\n");
    bake.put(".recode/state.json", "{}\n");
    bake.put("inner/file", "x\n");
    git(&bake.a.join("inner"), &["init", "-q"]);
    git(&bake.a.join("inner"), &["add", "."]);
    git(&bake.a.join("inner"), &["commit", "-q", "-m", "inner"]);
    let answer = project.keep(&bake).await;
    assert_eq!(answer["files_applied"], 1, "{answer}");
    let left = &answer["not_applied"];
    assert_eq!(left["count"], 5, "{answer}");
    let names: Vec<&str> = left["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    for name in [
        "dist/",
        "run.log",
        "node_modules/x/index.js",
        ".recode/state.json",
        "inner",
    ] {
        assert!(names.contains(&name), "{name}: {answer}");
        assert!(!project.root().join(name).exists(), "{name}");
    }
}

/// A checkpoint leaves out new files of this size, but not those that are about to be replaced.
#[tokio::test]
async fn a_large_file_is_taken_over_and_the_old_one_is_in_the_copy() {
    const LARGE: usize = 9 * 1024 * 1024;
    let project = Project::open().await;
    project.write("film.bin", &"1".repeat(LARGE));
    let bake = project.bake_off().await;
    bake.put("film.bin", &"2".repeat(LARGE));
    bake.put("new.bin", &"3".repeat(LARGE));
    let answer = project.keep(&bake).await;
    assert_eq!(answer["files_applied"], 2, "{answer}");
    assert!(project.read("film.bin").unwrap().starts_with('2'));
    let copy = answer["safety_checkpoint"].as_str().unwrap();
    project.rewind(copy).await;
    assert!(project.read("film.bin").unwrap().starts_with('1'));
    assert_eq!(project.read("new.bin"), None);
}

/// A full disk at the second file.
#[tokio::test]
async fn one_that_stops_half_way_puts_back_what_was_written() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    for name in ["a.txt", "b.txt", "new.txt"] {
        bake.put(name, "of the variant\n");
    }
    act(|moment, path| match (moment, path.to_str()) {
        (Moment::Writing, Some("b.txt")) => Err(std::io::ErrorKind::StorageFull.into()),
        _ => Ok(()),
    });
    let (status, answer) = project.try_to_keep(&bake, &Value::Null).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert_eq!(answer["error"], "apply_failed", "{answer}");
    assert_eq!(answer["put_back"], true, "{answer}");
    assert!(said(&answer).contains("`b.txt`"), "{answer}");
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    assert_eq!(project.read("b.txt").unwrap(), "b1\n");
    assert_eq!(project.read("new.txt"), None);
    let noted = project.get(&format!("/api/bakeoff/{}", bake.id)).await;
    assert_eq!(noted["bakeoff"]["applied_winner"], Value::Null);
}

#[tokio::test]
async fn an_edit_while_the_winner_is_written_is_kept() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    bake.put("a.txt", "of the variant\n");
    bake.remove("b.txt");
    let root = project.root();
    act(move |moment, path| {
        if moment == Moment::Looked && path == Path::new("b.txt") {
            std::fs::write(root.join(path), "an hour of work\n").unwrap();
        }
        Ok(())
    });
    let (status, answer) = project.try_to_keep(&bake, &Value::Null).await;
    assert!(!status.is_success(), "{answer}");
    assert_eq!(project.read("b.txt").unwrap(), "an hour of work\n");
    assert_eq!(project.read("a.txt").unwrap(), "a1\n", "put back");
}

#[tokio::test]
async fn it_waits_for_a_rewind_and_does_not_start_while_the_agent_works() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    bake.put("a.txt", "of the variant\n");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a2\n");
    let (rewind, held) = project.held_rewind(&saved).await;
    let nothing = Value::Null;
    let mut keep = Box::pin(project.try_to_keep(&bake, &nothing));
    let early = tokio::time::timeout(std::time::Duration::from_millis(1500), &mut keep).await;
    drop(held);
    let (status, answer) = rewind.await.unwrap();
    assert!(early.is_err(), "it did not wait");
    assert_eq!(status, StatusCode::OK, "{answer}");
    // The rewind took the edit back, so there is no conflict now.
    let (status, answer) = keep.await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(project.read("a.txt").unwrap(), "of the variant\n");

    let project = Project::open_in("live", true).await;
    let bake = project.bake_off().await;
    bake.put("a.txt", "of the variant\n");
    project.refused(&bake, "turn_running").await;
}

/// Messages to the agent wait there as well, so that no turn begins meanwhile.
#[tokio::test]
async fn it_goes_through_the_gate_of_rewinds_and_messages() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    bake.put("a.txt", "of the variant\n");
    let mut state = Arc::into_inner(test_state("demo", None)).expect("the only owner");
    state.project_dir = std::sync::RwLock::new(project.root());
    state.dirs_override = Some(temp_dirs(project.dir.path()));
    let base = git(&bake.a, &["rev-parse", "HEAD"]);
    let winner = Winner {
        project: &project.root(),
        folder: &bake.a,
        base: base.trim(),
        name: "variant A",
        anyway: None,
    };
    let held = state.files_gate.alone().await;
    let mut keep = Box::pin(keep_winner(&state, winner));
    let early = tokio::time::timeout(std::time::Duration::from_millis(1500), &mut keep).await;
    assert!(early.is_err(), "it did not wait");
    drop(held);
    let kept = keep.await.unwrap_or_else(|refused| panic!("{refused:?}"));
    assert_eq!(kept["files_applied"], 1, "{kept}");
}

/// Its folder is among the temporary files, and the system deletes old ones there.
#[tokio::test]
async fn files_that_are_missing_from_the_folder_of_a_variant_are_not_deleted() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    bake.put("a.txt", "of the variant\n");
    git(&bake.a, &["commit", "-qam", "Bake-off"]);
    bake.remove("b.txt");
    let answer = project.refused(&bake, "variant_incomplete").await;
    assert!(said(&answer).contains("`b.txt`"), "{answer}");
    // One that the variant deleted itself is no longer in its branch.
    git(&bake.a, &["commit", "-qam", "Without b"]);
    project.keep(&bake).await;
    assert_eq!(project.read("b.txt"), None);
}

#[tokio::test]
async fn a_variant_whose_folder_is_gone_names_the_branch_with_its_work() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    std::fs::remove_dir_all(&bake.a).unwrap();
    let (status, answer) = project.try_to_keep(&bake, &Value::Null).await;
    assert_eq!(status, StatusCode::GONE, "{answer}");
    assert_eq!(answer["error"], "worktree_missing", "{answer}");
    let branch = format!("`bakeoff/{}-a`", bake.id);
    assert!(said(&answer).contains(&branch), "{answer}");
}

/// Where upper and lower case are not told apart, both names are one file.
#[tokio::test]
async fn a_file_whose_name_only_changed_in_case_is_not_lost() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    std::fs::rename(bake.a.join("a.txt"), bake.a.join("A.txt")).unwrap();
    bake.put("A.txt", "of the variant\n");
    // Git goes by the names it knows.
    git(&bake.a, &["rm", "-q", "--cached", "a.txt"]);
    git(&bake.a, &["-c", "core.ignoreCase=false", "add", "A.txt"]);
    git(&bake.a, &["commit", "-qm", "case"]);
    project.keep(&bake).await;
    assert_eq!(project.read("A.txt").unwrap(), "of the variant\n");
}

#[tokio::test]
async fn a_variant_that_changed_nothing_is_noted_as_kept() {
    let project = Project::open().await;
    let bake = project.bake_off().await;
    let answer = project.keep(&bake).await;
    assert_eq!(answer["applied"], true, "{answer}");
    assert_eq!(answer["files_applied"], 0, "{answer}");
    assert_eq!(answer["safety_checkpoint"], Value::Null, "{answer}");
    let noted = project.get(&format!("/api/bakeoff/{}", bake.id)).await;
    assert_eq!(noted["bakeoff"]["applied_winner"], "a");
}

/// A command of another agent can put it there: the folders of the variants are among the temporary files.
#[tokio::test]
async fn nothing_behind_a_link_is_taken_for_the_work_of_a_variant() {
    for swap in SWAPS {
        let project = Project::open().await;
        let bake = project.bake_off().await;
        let theirs = Theirs::like(&bake.a, "main");
        swap(&theirs, &bake.a);

        let answer = project.refused(&bake, "variant_unreadable").await;

        assert!(said(&answer).contains(MOVED), "{answer}");
        theirs.assert_untouched();
    }
}
