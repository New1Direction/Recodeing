//! Ways in which a checkpoint or a rewind could lose or change what somebody wrote.

use super::{Project, git};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

impl Project {
    /// Go back to what was there before the rewind that answered `after`.
    async fn undo(&self, after: &Value) -> Value {
        let safety = after["rewind"]["safety_checkpoint"].as_str();
        self.rewind(safety.expect("a copy of what was there")).await
    }

    /// What the Changes panel shows.
    pub(super) async fn view(&self) -> Value {
        let reply = reqwest::Client::new()
            .get(format!("{}/api/changes", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap();
        reply.json().await.unwrap()
    }

    /// Open another folder in the dashboard.
    pub(super) async fn switch(&self, folder: &Path) {
        let reply = reqwest::Client::new()
            .post(format!("{}/api/workspaces/switch", self.base))
            .header("Origin", &self.base)
            .bearer_auth(&self.token)
            .json(&json!({ "path": folder }))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
    }

    fn mode(&self, name: &str) -> u32 {
        let meta = std::fs::metadata(self.root().join(name)).unwrap();
        meta.permissions().mode() & 0o777
    }

    fn set_mode(&self, name: &str, mode: u32) {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(self.root().join(name), mode).unwrap();
    }

    fn remove(&self, name: &str) {
        std::fs::remove_file(self.root().join(name)).unwrap();
    }

    pub(super) fn commit_all(&self) {
        git(&self.root(), &["add", "-A"]);
        git(&self.root(), &["commit", "-q", "-m", "more"]);
    }

    /// Have the project's Git delete everything that no branch, tag or staged file needs.
    fn delete_unused_objects(&self) {
        let expire = ["reflog", "expire", "--expire=now"];
        let everything = ["--expire-unreachable=now", "--all"];
        git(&self.root(), &[&expire[..], &everything[..]].concat());
        let _ = std::fs::remove_file(self.root().join(".git/ORIG_HEAD"));
        git(&self.root(), &["gc", "--quiet", "--prune=now"]);
    }
}

#[tokio::test]
async fn an_edit_that_git_was_told_not_to_look_at_is_saved_and_comes_back() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let project = Project::open().await;
        git(&project.root(), &["update-index", flag, "a.txt"]);
        project.write("a.txt", "my settings\n");
        let saved = project.checkpoint("with a hidden edit").await;
        project.write("b.txt", "b2\n");
        project.rewind(&saved).await;
        assert_eq!(project.read("a.txt").unwrap(), "my settings\n", "{flag}");

        project.write("a.txt", "an hour of work\n");
        let after = project.rewind(&saved).await;
        assert_eq!(project.read("a.txt").unwrap(), "my settings\n", "{flag}");
        project.undo(&after).await;
        assert_eq!(project.read("a.txt").unwrap(), "an hour of work\n");
    }
}

#[tokio::test]
async fn files_come_back_byte_for_byte_whatever_git_is_set_to_convert() {
    let project = Project::open().await;
    let root = project.root();
    git(&root, &["config", "core.autocrlf", "true"]);
    git(&root, &["config", "filter.strip.clean", "sed /output/d"]);
    git(&root, &["config", "filter.strip.smudge", "cat"]);
    let rules =
        "*.nb filter=strip\n*.id ident\n*.eol text eol=crlf\n*.u16 working-tree-encoding=UTF-16\n";
    project.write(".gitattributes", rules);
    let files: [(&str, &[u8]); 6] = [
        ("notes.nb", b"code\noutput 1\n"),
        ("unix.txt", b"one\ntwo\n"),
        ("mixed.txt", b"one\r\ntwo\n"),
        ("mixed.eol", b"one\r\ntwo\n"),
        ("name.id", b"$Id: mine $\n"),
        ("wide.u16", b"\xff\xfeh\0i\0\n\0"),
    ];
    let bytes = |name: &str| std::fs::read(root.join(name)).unwrap();
    for (name, text) in files {
        std::fs::write(root.join(name), text).unwrap();
    }
    project.commit_all();
    let saved = project.checkpoint("as they are").await;

    project.write("b.txt", "b2\n");
    project.write("notes.nb", "code 2\noutput 2\n");
    let after = project.rewind(&saved).await;
    assert_eq!(after["rewind"]["restored"], 2, "{after}");
    for (name, text) in files {
        assert_eq!(bytes(name), text, "{name} is as it was");
    }
    project.undo(&after).await;
    assert_eq!(bytes("notes.nb"), b"code 2\noutput 2\n");
}

#[tokio::test]
async fn checkpoints_and_the_copy_a_rewind_made_are_there_after_a_restart() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "an hour of work\n");
    let after = project.rewind(&saved).await;

    let project = project.restart().await;
    let view = project.view().await;
    let labels: Vec<&str> = view["checkpoints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|checkpoint| checkpoint["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["Before going back to \"good\"", "good"]);
    project.undo(&after).await;
    assert_eq!(project.read("a.txt").unwrap(), "an hour of work\n");
}

#[tokio::test]
async fn checkpoints_are_kept_for_each_project() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    let saved = project.checkpoint("good").await;
    let other = project.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    git(
        &other,
        &["commit", "-q", "--allow-empty", "-m", "nothing yet"],
    );

    project.switch(&other).await;
    assert_eq!(project.view().await["checkpoints"], json!([]));
    project.switch(&project.root()).await;
    project.write("a.txt", "a3\n");
    project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
}

#[tokio::test]
async fn cleaning_up_the_project_does_not_delete_what_was_saved() {
    let project = Project::open().await;
    project.write("a.txt", "staged, then replaced\n");
    git(&project.root(), &["add", "a.txt"]);
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "an hour of work\n");
    git(&project.root(), &["add", "a.txt"]);
    project.delete_unused_objects();

    let after = project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "staged, then replaced\n");
    git(&project.root(), &["reset", "-q"]);
    project.delete_unused_objects();
    project.undo(&after).await;
    assert_eq!(project.read("a.txt").unwrap(), "an hour of work\n");
}

/// A project with a checkpoint of `a.txt`, whose content Git has deleted from the project since.
async fn with_a_deleted_commit() -> (Project, String) {
    let project = Project::open().await;
    project.write("a.txt", "only in the last commit\n");
    project.commit_all();
    let saved = project.checkpoint("good").await;
    let root = project.root();
    git(&root, &["reset", "-q", "--soft", "HEAD~1"]);
    git(&root, &["rm", "-q", "--cached", "a.txt"]);
    git(&root, &["commit", "-q", "-m", "without it"]);
    project.delete_unused_objects();
    (project, saved)
}

#[tokio::test]
async fn a_checkpoint_that_lost_a_file_is_refused_before_anything_is_written() {
    let (project, saved) = with_a_deleted_commit().await;
    project.write("a.txt", "a3\n");
    project.write("b.txt", "b3\n");
    let (status, body) = project
        .post("rewind", json!({ "checkpoint_id": saved }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "checkpoint_incomplete");
    assert_eq!(project.read("a.txt").unwrap(), "a3\n");
    assert_eq!(project.read("b.txt").unwrap(), "b3\n");
    let listed = project.view().await["checkpoints"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
}

#[tokio::test]
async fn a_file_whose_saved_content_is_gone_is_read_again() {
    let (project, _) = with_a_deleted_commit().await;
    // The file did not change since the first checkpoint, so Git would not look at it by itself.
    let saved = project.checkpoint("after that").await;
    project.write("a.txt", "a3\n");
    project.rewind(&saved).await;
    let there = project.read("a.txt").unwrap();
    assert_eq!(there, "only in the last commit\n");
}

#[tokio::test]
async fn a_folder_in_which_git_tracks_nothing_can_be_saved() {
    let project = Project::open().await;
    git(&project.root(), &["rm", "-q", "a.txt", "b.txt"]);
    git(&project.root(), &["commit", "-q", "-m", "empty"]);
    let below = project.root().join("below");
    std::fs::create_dir(&below).unwrap();
    for folder in ["", "below/"] {
        let file = format!("{folder}new.txt");
        project.write(&file, "first\n");
        let saved = project.checkpoint("good").await;
        project.write(&file, "second\n");
        project.rewind(&saved).await;
        assert_eq!(project.read(&file).unwrap(), "first\n");
        project.switch(&below).await;
    }
}

#[tokio::test]
async fn undoing_a_rewind_removes_the_files_it_brought_back() {
    let project = Project::open().await;
    std::fs::create_dir(project.root().join("notes")).unwrap();
    project.write("notes/one.txt", "one\n");
    project.write("notes/two.txt", "two\n");
    let saved = project.checkpoint("with notes").await;
    std::fs::remove_dir_all(project.root().join("notes")).unwrap();
    let after = project.rewind(&saved).await;
    assert_eq!(project.read("notes/one.txt").unwrap(), "one\n");

    // One of them was written to since: that is somebody's work now, and stays.
    project.write("notes/two.txt", "two and more\n");
    let undone = project.undo(&after).await;
    assert_eq!(project.read("notes/one.txt"), None);
    assert_eq!(project.read("notes/two.txt").unwrap(), "two and more\n");
    assert_eq!(undone["rewind"]["removed"], 1, "{undone}");
    assert_eq!(undone["rewind"]["not_in_checkpoint"], 1, "{undone}");

    // What was removed is in the copy made just before.
    project.undo(&undone).await;
    assert_eq!(project.read("notes/one.txt").unwrap(), "one\n");
    project.write("notes/two.txt", "two\n");
    project.undo(&after).await;
    assert!(!project.root().join("notes").exists(), "as it was before");
}

#[tokio::test]
async fn a_rewind_that_fails_half_way_puts_the_files_back_and_says_so() {
    let project = Project::open().await;
    std::fs::create_dir(project.root().join("locked")).unwrap();
    project.write("locked/c.txt", "c1\n");
    project.write("gone.txt", "gone\n");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a2\n");
    project.write("locked/c.txt", "c2\n");
    project.remove("gone.txt");
    project.set_mode("locked", 0o555);

    let (status, body) = project
        .post("rewind", json!({ "checkpoint_id": saved }))
        .await;
    project.set_mode("locked", 0o755);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], "rewind_failed", "{body}");
    assert_eq!(body["put_back"], true, "{body}");
    let label = "Before going back to \"good\"";
    assert_eq!(body["safety_label"], label, "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("locked/c.txt"), "{message}");
    assert!(message.contains("put back as they were"), "{message}");
    assert!(message.contains(label), "{message}");
    assert_eq!(project.read("a.txt").unwrap(), "a2\n", "as before");
    assert_eq!(project.read("gone.txt"), None, "as before");
    let safety = body["safety_checkpoint"].as_str().unwrap();
    assert_eq!(project.view().await["checkpoints"][0]["id"], safety);
}

#[tokio::test]
async fn a_failed_rewind_leaves_what_others_wrote_meanwhile() {
    const TOO_LARGE_FOR_A_NEW_FILE: usize = 8 * 1024 * 1024 + 1;
    let project = Project::open().await;
    std::fs::create_dir(project.root().join("locked")).unwrap();
    project.write("locked/c.txt", "c1\n");
    project.write("server.log", "one\n");
    project.commit_all();
    project.write("data.txt", "small\n");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a2\n");
    project.write("locked/c.txt", "c2\n");
    project.set_mode("locked", 0o555);

    let (rewind, held) = project.held_rewind(&saved).await;
    // Neither file is one that the rewind changes.
    project.write("server.log", "one\ntwo\n");
    project.write("data.txt", &"x".repeat(TOO_LARGE_FOR_A_NEW_FILE));
    drop(held);
    let (status, body) = rewind.await.unwrap();
    project.set_mode("locked", 0o755);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["put_back"], true, "{body}");
    assert_eq!(project.read("a.txt").unwrap(), "a2\n", "as before");
    assert_eq!(project.read("server.log").unwrap(), "one\ntwo\n");
    let data = project.read("data.txt").unwrap();
    assert_eq!(data.len(), TOO_LARGE_FOR_A_NEW_FILE);
}

#[tokio::test]
async fn a_rewind_that_was_cut_short_is_marked_and_can_be_undone() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a2\n");
    project.write("b.txt", "b2\n");
    let after = project.rewind(&saved).await;
    let safety = after["rewind"]["safety_checkpoint"].as_str().unwrap();
    // As if Recodeing had been killed when it had written `a.txt` and not `b.txt`.
    project.write("b.txt", "b2\n");
    std::fs::write(project.kept_in().join("unfinished-rewind"), safety).unwrap();

    let project = project.restart().await;
    let list = project.view().await["checkpoints"].clone();
    assert_eq!(list[0]["id"], safety, "{list}");
    assert_eq!(list[0]["unfinished"], true, "{list}");
    assert_eq!(list[1]["unfinished"], false, "{list}");
    let undone = project.undo(&after).await;
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
    assert_eq!(project.read("b.txt").unwrap(), "b2\n");
    let marked = |entry: &Value| entry["unfinished"] == true;
    let list = undone["checkpoints"].as_array().unwrap();
    assert!(!list.iter().any(marked), "the files are whole again");
}

#[tokio::test]
async fn a_file_keeps_who_may_read_it() {
    let project = Project::open().await;
    project.write("run.sh", "#!/bin/sh\n");
    project.set_mode("run.sh", 0o700);
    project.set_mode("a.txt", 0o600);
    project.set_mode("b.txt", 0o600);
    project.commit_all();
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a2\n");
    project.remove("b.txt");
    project.write("run.sh", "#!/bin/sh\necho\n");
    project.set_mode("run.sh", 0o600);
    project.rewind(&saved).await;
    assert_eq!(project.mode("a.txt"), 0o600, "written over");
    assert_eq!(project.mode("b.txt"), 0o600, "brought back");
    assert_eq!(project.mode("run.sh"), 0o700, "can be run again");
}

#[tokio::test]
async fn a_file_that_is_still_there_gets_its_permission_bits_back() {
    let project = Project::open().await;
    project.write("run.sh", "#!/bin/sh\n");
    for (name, mode) in [("a.txt", 0o600), ("b.txt", 0o600), ("run.sh", 0o700)] {
        project.set_mode(name, mode);
    }
    project.commit_all();
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a2\n");
    for (name, mode) in [("a.txt", 0o644), ("b.txt", 0o644), ("run.sh", 0o755)] {
        project.set_mode(name, mode);
    }
    let after = project.rewind(&saved).await;
    assert_eq!(project.mode("a.txt"), 0o600, "edited since");
    assert_eq!(project.mode("b.txt"), 0o600, "not edited");
    assert_eq!(project.mode("run.sh"), 0o700);
    assert_eq!(project.read("b.txt").unwrap(), "b1\n");
    assert_eq!(after["rewind"]["restored"], 3, "{after}");

    project.undo(&after).await;
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
    for (name, mode) in [("a.txt", 0o644), ("b.txt", 0o644), ("run.sh", 0o755)] {
        assert_eq!(project.mode(name), mode, "{name} as before the rewind");
    }
}

#[tokio::test]
async fn a_file_that_comes_back_has_the_permission_bits_it_had() {
    let project = Project::open().await;
    project.write("run.sh", "#!/bin/sh\n");
    // What a person whose new files can be written by their group has.
    project.set_mode("a.txt", 0o664);
    project.set_mode("run.sh", 0o775);
    let untouched = project.mode("b.txt");
    project.commit_all();
    let saved = project.checkpoint("good").await;
    project.remove("a.txt");
    project.remove("run.sh");
    project.rewind(&saved).await;
    assert_eq!(project.mode("a.txt"), 0o664);
    assert_eq!(project.mode("run.sh"), 0o775);
    assert_eq!(project.mode("b.txt"), untouched);
}

/// In a process of its own for each umask, because a process has only one.
#[tokio::test]
async fn the_umask_does_not_decide_the_permission_bits_of_a_file_that_comes_back() {
    const CHILD: &str = "RECODE_TEST_UMASK";
    if std::env::var_os(CHILD).is_none() {
        let test = "changes_api::checkpoint_tests::loss::the_umask_does_not_decide_the_permission_bits_of_a_file_that_comes_back";
        for umask in ["002", "022", "077"] {
            let run = std::process::Command::new("sh")
                .args(["-c", "umask \"$0\" && exec \"$@\"", umask])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", test])
                .env(CHILD, umask)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(said.contains("1 passed"), "umask {umask}: {said}");
        }
        return;
    }
    let project = Project::open().await;
    let given = [
        ("a.txt", 0o644),
        ("b.txt", 0o600),
        ("group.txt", 0o664),
        ("run.sh", 0o755),
    ];
    for (name, mode) in given {
        project.write(name, "one\n");
        project.set_mode(name, mode);
    }
    // This one has what the umask gave it.
    project.write("new.txt", "one\n");
    let own = project.mode("new.txt");
    let all = given.into_iter().chain([("new.txt", own)]);
    project.commit_all();
    let saved = project.checkpoint("good").await;

    for (name, _) in all.clone() {
        project.remove(name);
    }
    project.rewind(&saved).await;
    for (name, mode) in all.clone() {
        assert_eq!(project.mode(name), mode, "{name} was gone");
    }
    for (name, _) in all.clone() {
        project.write(name, "two\n");
        project.set_mode(name, 0o640);
    }
    project.rewind(&saved).await;
    for (name, mode) in all {
        assert_eq!(project.read(name).unwrap(), "one\n");
        assert_eq!(project.mode(name), mode, "{name} was edited");
    }
}

#[tokio::test]
async fn an_edit_of_the_same_length_in_the_same_second_is_saved() {
    let project = Project::open().await;
    // Git goes by the times of the file and of its index. They are set here, so that the commit and the
    // edit are in the same second however slow the machine is. Nobody can set the time of the last
    // change of a file's notes, which Git compares too unless it is told not to.
    git(&project.root(), &["config", "core.trustctime", "false"]);
    let second = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let set_time = |name: &str| {
        let file = project.root().join(name);
        let file = std::fs::OpenOptions::new().write(true).open(file).unwrap();
        file.set_modified(second).unwrap();
    };
    project.write("a.txt", "a2\n");
    set_time("a.txt");
    project.commit_all();
    set_time(".git/index");
    project.write("a.txt", "a3\n");
    set_time("a.txt");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "something longer\n");
    project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a3\n");
}

#[tokio::test]
async fn an_ignored_file_that_a_rewind_writes_over_is_saved_first() {
    let project = Project::open().await;
    project.write("local.cfg", "first\n");
    let saved = project.checkpoint("good").await;
    project.write(".gitignore", "local.cfg\n");
    project.write("local.cfg", "an hour of work\n");
    let after = project.rewind(&saved).await;
    assert_eq!(project.read("local.cfg").unwrap(), "first\n");
    project.undo(&after).await;
    assert_eq!(project.read("local.cfg").unwrap(), "an hour of work\n");
}

#[tokio::test]
async fn a_tracked_file_that_is_also_ignored_is_in_the_checkpoint() {
    let project = Project::open().await;
    project.write(".gitignore", "a.txt\n");
    project.write("a.txt", "a2\n");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a3\n");
    project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
}

#[tokio::test]
async fn the_projects_own_repository_is_not_touched() {
    let project = Project::open().await;
    let root = project.root();
    project.write("new.txt", "new\n");
    let own = || {
        let objects = git(&root, &["count-objects", "-v"]);
        let refs = git(&root, &["for-each-ref"]);
        format!("{objects}{refs}{}", git(&root, &["ls-files", "--stage"]))
    };
    let before = own();
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a2\n");
    project.rewind(&saved).await;
    assert_eq!(own(), before);
    let mode = std::fs::metadata(project.kept_in()).unwrap().permissions();
    assert_eq!(
        mode.mode() & 0o077,
        0,
        "only the person can read the copies"
    );
}

#[tokio::test]
async fn the_projects_git_settings_decide_what_is_ignored_and_nothing_else() {
    let project = Project::open().await;
    let root = project.root();
    let hooks = project.dir.path().join("hooks");
    std::fs::create_dir(&hooks).unwrap();
    for hook in ["post-checkout", "reference-transaction", "pre-commit"] {
        let script = hooks.join(hook);
        std::fs::write(&script, "#!/bin/sh\ntouch \"$0.ran\"\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let ignored = project.dir.path().join("my-ignores");
    std::fs::write(&ignored, "scratch.txt\n").unwrap();
    std::fs::write(root.join(".git/info/exclude"), "mine.txt\n").unwrap();
    for (name, value) in [
        ("core.hooksPath", hooks.to_str().unwrap()),
        ("core.excludesFile", ignored.to_str().unwrap()),
        ("core.fileMode", "false"),
        ("commit.gpgSign", "true"),
        ("gpg.program", "false"),
    ] {
        git(&root, &["config", name, value]);
    }
    for name in ["scratch.txt", "mine.txt", "new.txt"] {
        project.write(name, "text\n");
    }
    let saved = project.checkpoint("good").await;
    let view = project.view().await;
    let held = project.held(view["checkpoints"][0]["git_ref"].as_str().unwrap());
    assert_eq!(held, "a.txt\nb.txt\nnew.txt\n");
    project.write("a.txt", "a2\n");
    let was = project.mode("b.txt");
    project.set_mode("b.txt", 0o755);
    project.rewind(&saved).await;
    assert_eq!(project.mode("b.txt"), was, "what was there, not a setting");
    assert_eq!(std::fs::read_dir(&hooks).unwrap().count(), 3, "no hook ran");
}

#[tokio::test]
async fn newer_checkpoints_do_not_push_out_the_copy_a_rewind_made() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "an hour of work\n");
    let after = project.rewind(&saved).await;
    for turn in 0..21 {
        project.checkpoint(&format!("turn {turn}")).await;
    }
    let listed = project.view().await["checkpoints"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 21, "20 and the copy");
    project.undo(&after).await;
    assert_eq!(project.read("a.txt").unwrap(), "an hour of work\n");
}

#[tokio::test]
async fn a_file_whose_name_git_refuses_is_counted_as_left_out() {
    let project = Project::open().await;
    project.write("git~1", "text\n");
    project.write("new.txt", "text\n");
    project.checkpoint("good").await;
    let view = project.view().await;
    assert_eq!(view["checkpoints"][0]["left_out"], 1, "{view}");
}

#[tokio::test]
async fn a_checkpoint_that_was_cut_short_does_not_block_the_next_one() {
    let project = Project::open().await;
    project.checkpoint("first").await;
    // What Git leaves when it is killed while it writes its index.
    let kept = project.kept_in();
    assert_ne!(
        kept,
        project.root(),
        "checkpoints have a place of their own"
    );
    std::fs::write(kept.join("index.lock"), "half of").unwrap();
    std::fs::write(kept.join("index"), "damaged").unwrap();
    project.write("a.txt", "a2\n");
    let saved = project.checkpoint("second").await;
    project.write("a.txt", "a3\n");
    project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a2\n");
}
