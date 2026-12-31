//! Checkpoints through the HTTP routes, in a real Git repository.

mod commits;
mod kinds;
mod listed;
mod loss;
mod programs;
mod reverts;
mod turns;
mod undo;
mod unreadable;
mod winners;

use crate::tests::{spawn_test_server, temp_dirs, test_state};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A rewind that was asked for, and what it will answer.
type Rewind = tokio::task::JoinHandle<(StatusCode, Value)>;

struct Project {
    /// `project` is the open folder, `data` is Recodeing's data folder.
    dir: Arc<tempfile::TempDir>,
    base: String,
    token: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Project {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Project {
    /// A repository with `a.txt` and `b.txt` committed, open in a dashboard.
    async fn open() -> Self {
        Self::open_in("demo", false).await
    }

    async fn open_in(mode: &str, turn_running: bool) -> Self {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "a1\n").unwrap();
        std::fs::write(root.join("b.txt"), "b1\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "init"]);
        Self::serve(dir, mode, turn_running, PathBuf::new()).await
    }

    /// Start a dashboard on the project in `dir`. `agent` is the program a live chat runs.
    async fn serve(
        dir: Arc<tempfile::TempDir>,
        mode: &str,
        turn_running: bool,
        agent: PathBuf,
    ) -> Self {
        let mut state = Arc::try_unwrap(test_state(mode, None))
            .ok()
            .expect("the only owner of a new state");
        if let Some(manager) = &state.live_manager {
            manager.set_turn_running_for_test(turn_running).await;
        }
        state.project_dir = std::sync::RwLock::new(dir.path().join("project"));
        state.dirs_override = Some(temp_dirs(dir.path()));
        state.config.executable = agent;
        let (base, token, server) = spawn_test_server(state).await;
        Self {
            dir,
            base,
            token,
            server,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    /// The same project in a dashboard that was started anew.
    async fn restart(self) -> Self {
        let dir = self.dir.clone();
        drop(self);
        Self::serve(dir, "demo", false, PathBuf::new()).await
    }

    /// The repository that holds the checkpoints.
    fn kept_in(&self) -> PathBuf {
        let own = std::fs::read_dir(self.dir.path().join("data/checkpoints"));
        own.ok()
            .and_then(|mut found| found.next())
            .map_or_else(|| self.root(), |found| found.unwrap().path())
    }

    /// The names of the files that the checkpoint saved as `commit` holds.
    fn held(&self, commit: &str) -> String {
        git(&self.kept_in(), &["ls-tree", "-r", "--name-only", commit])
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.root().join(name), text).unwrap();
    }

    /// The file's text, or `None` when it is not there.
    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.root().join(name)).ok()
    }

    fn request(&self, route: &str, body: &Value) -> reqwest::RequestBuilder {
        reqwest::Client::new()
            .post(format!("{}/api/changes/{route}", self.base))
            .header("Origin", &self.base)
            .bearer_auth(&self.token)
            .json(body)
    }

    async fn post(&self, route: &str, body: Value) -> (StatusCode, Value) {
        let reply = self.request(route, &body).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    /// Save a checkpoint and return its id.
    async fn checkpoint(&self, label: &str) -> String {
        let (status, saved) = self.post("checkpoint", json!({ "label": label })).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["checkpoints"][0]["label"], label);
        saved["checkpoints"][0]["id"].as_str().unwrap().to_owned()
    }

    /// Go back to `id`, and return when Git is held up in the middle of that: the files are saved and
    /// nothing is written yet. It goes on when the second value is dropped.
    ///
    /// Git looks up attributes when it has to look into a file: `b.txt`, edited here and as long as
    /// before. `info/attributes` is a pipe, so that look lasts until somebody closes the other end.
    async fn held_rewind(&self, id: &str) -> (Rewind, std::fs::File) {
        assert_eq!(self.read("b.txt").unwrap(), "b1\n");
        self.write("b.txt", "b2\n");
        let info = self.root().join(".git/info");
        std::fs::create_dir_all(&info).unwrap();
        let pipe = info.join("attributes");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let request = self.request("rewind", &json!({ "checkpoint_id": id }));
        let rewind = tokio::spawn(async move {
            let reply = request.send().await.unwrap();
            (reply.status(), reply.json().await.unwrap())
        });
        // A pipe opens when both ends do, so this waits for Git. It may never come: the thread is left.
        let (tell, opened) = tokio::sync::oneshot::channel();
        let end = pipe.clone();
        std::thread::spawn(move || {
            let _ = tell.send(std::fs::OpenOptions::new().write(true).open(end));
        });
        let opened = tokio::time::timeout(std::time::Duration::from_secs(20), opened).await;
        let held = opened.expect("the rewind gets to Git").unwrap().unwrap();
        // Any other Git finds a plain file.
        let plain = info.join("plain");
        std::fs::write(&plain, "").unwrap();
        std::fs::rename(plain, pipe).unwrap();
        (rewind, held)
    }

    async fn rewind(&self, id: &str) -> Value {
        let (status, body) = self.post("rewind", json!({ "checkpoint_id": id })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?} failed: {error}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[tokio::test]
async fn edits_made_after_a_checkpoint_can_be_brought_back_after_a_rewind() {
    let project = Project::open().await;
    project.write("a.txt", "a2 at the checkpoint\n");
    let saved = project.checkpoint("good").await;
    project.write("a.txt", "a3 an hour of work\n");
    project.write("b.txt", "b2 more work\n");

    let after = project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a2 at the checkpoint\n");
    assert_eq!(project.read("b.txt").unwrap(), "b1\n");

    let safety = after["rewind"]["safety_checkpoint"]
        .as_str()
        .expect("the reply names the copy of what was there");
    project.rewind(safety).await;
    assert_eq!(project.read("a.txt").unwrap(), "a3 an hour of work\n");
    assert_eq!(project.read("b.txt").unwrap(), "b2 more work\n");
}

#[tokio::test]
async fn a_new_file_is_in_the_checkpoint_and_comes_back() {
    let project = Project::open().await;
    project.write("new.txt", "made by the agent\n");
    let saved = project.checkpoint("with a new file").await;
    project.write("new.txt", "spoiled\n");
    project.rewind(&saved).await;
    assert_eq!(project.read("new.txt").unwrap(), "made by the agent\n");

    std::fs::remove_file(project.root().join("new.txt")).unwrap();
    project.rewind(&saved).await;
    assert_eq!(project.read("new.txt").unwrap(), "made by the agent\n");
}

#[tokio::test]
async fn a_rewind_keeps_files_made_later_and_says_so() {
    let project = Project::open().await;
    let saved = project.checkpoint("start").await;
    project.write("a.txt", "a2\n");
    project.write("later.txt", "keep me\n");
    let after = project.rewind(&saved).await;
    assert_eq!(project.read("later.txt").unwrap(), "keep me\n");
    assert_eq!(after["rewind"]["restored"], 1, "a.txt went back: {after}");
    assert_eq!(after["rewind"]["not_in_checkpoint"], 1, "{after}");
}

#[tokio::test]
async fn a_rewind_leaves_what_is_staged_alone() {
    let project = Project::open().await;
    let saved = project.checkpoint("start").await;
    project.write("a.txt", "staged\n");
    git(&project.root(), &["add", "a.txt"]);
    project.write("a.txt", "newer than what is staged\n");
    project.rewind(&saved).await;
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
    assert_eq!(git(&project.root(), &["show", ":a.txt"]), "staged\n");
}

#[tokio::test]
async fn a_checkpoint_changes_neither_the_files_nor_the_index() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    project.write("new.txt", "new\n");
    let before = git(&project.root(), &["status", "--porcelain"]);
    project.checkpoint("look only").await;
    assert_eq!(git(&project.root(), &["status", "--porcelain"]), before);
}

#[tokio::test]
async fn a_checkpoint_that_cannot_hold_the_edits_is_refused() {
    let project = Project::open().await;
    project.write("a.txt", "a2\n");
    // Git cannot write its objects, as on a full disk.
    let data = project.dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let objects = project.root().join(".git/objects");
    std::fs::rename(&objects, project.root().join(".git/objects-real")).unwrap();
    std::fs::create_dir_all(objects.join("info")).unwrap();
    let real = project.root().join(".git/objects-real");
    std::fs::write(
        objects.join("info/alternates"),
        format!("{}\n", real.display()),
    )
    .unwrap();
    let set_mode = |mode: u32| {
        for folder in [&objects, &data] {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
            std::fs::set_permissions(folder, mode).unwrap();
        }
    };
    set_mode(0o555);

    let (status, body) = project.post("checkpoint", json!({})).await;
    set_mode(0o755);
    assert_ne!(status, StatusCode::OK, "nothing was saved: {body}");
    assert_eq!(body["error"], "checkpoint_failed");
}

#[tokio::test]
async fn a_private_file_is_left_out_of_a_checkpoint_and_counted() {
    let project = Project::open().await;
    project.write(".env", "TOKEN=abc\n");
    project.write("new.txt", "new\n");
    let (status, saved) = project.post("checkpoint", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["checkpoints"][0]["left_out"], 1, "{saved}");
    let held = saved["checkpoints"][0]["git_ref"].as_str().unwrap();
    assert_eq!(project.held(held), "a.txt\nb.txt\nnew.txt\n");
}

#[tokio::test]
async fn a_folder_made_where_the_checkpoint_has_a_file_is_never_deleted() {
    let project = Project::open().await;
    let saved = project.checkpoint("start").await;
    std::fs::remove_file(project.root().join("a.txt")).unwrap();
    std::fs::create_dir(project.root().join("a.txt")).unwrap();
    project.write("a.txt/mine.txt", "only copy\n");
    project.write("b.txt", "b2\n");

    let (status, body) = project
        .post("rewind", json!({ "checkpoint_id": saved }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "rewind_blocked");
    assert!(body["message"].as_str().unwrap().contains("a.txt"));
    assert_eq!(project.read("a.txt/mine.txt").unwrap(), "only copy\n");
    assert_eq!(
        project.read("b.txt").unwrap(),
        "b2\n",
        "nothing was changed"
    );
}

#[tokio::test]
async fn a_file_made_where_the_checkpoint_has_a_folder_is_never_deleted() {
    let project = Project::open().await;
    std::fs::create_dir(project.root().join("notes")).unwrap();
    project.write("notes/one.txt", "one\n");
    let saved = project.checkpoint("with a folder").await;
    std::fs::remove_dir_all(project.root().join("notes")).unwrap();
    project.write("notes", "a file now\n");

    let (status, body) = project
        .post("rewind", json!({ "checkpoint_id": saved }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(project.read("notes").unwrap(), "a file now\n");
}

#[tokio::test]
async fn a_rewind_with_nothing_to_change_adds_no_checkpoint() {
    let project = Project::open().await;
    let saved = project.checkpoint("start").await;
    let after = project.rewind(&saved).await;
    assert_eq!(after["rewind"]["restored"], 0, "{after}");
    assert_eq!(after["rewind"]["safety_checkpoint"], Value::Null);
    assert_eq!(after["checkpoints"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn checkpoints_saved_in_the_same_second_are_told_apart_when_the_list_is_full() {
    let project = Project::open().await;
    for turn in 0..23 {
        project.write("a.txt", &format!("a{turn}\n"));
        project.checkpoint(&format!("turn {turn}")).await;
    }
    let (_, listed) = project.post("checkpoint", json!({ "label": "last" })).await;
    let listed = listed["checkpoints"].as_array().unwrap().clone();
    let ids: std::collections::HashSet<&str> =
        listed.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), listed.len(), "every id is its own");
}

#[tokio::test]
async fn a_rewind_waits_until_the_agent_is_done() {
    let project = Project::open_in("live", true).await;
    let saved = project.checkpoint("start").await;
    project.write("a.txt", "being written by the agent\n");
    let (status, body) = project
        .post("rewind", json!({ "checkpoint_id": saved }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "turn_running");
    let kept = "being written by the agent\n";
    assert_eq!(project.read("a.txt").unwrap(), kept);
}
