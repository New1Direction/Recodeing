//! No work of a thread is lost: what Git cannot tell or refuses stops the merge, and the worktree stays.

use super::candidates::run_best_of_n;
use super::git::{read_git_head, read_worktree_diff_detail, text_of_changes};
use super::pull_request::commit_and_push;
use super::run::run_attempt;
use super::start::{add_thread_worktree, starting_thread};
use super::tests::init_git_repo;
use super::{ThreadRunContext, WorktreeManager, WorktreeThread};
use crate::run_access::RunAccess;
use crate::tests::{spawn_test_server, temp_dirs, test_state};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// A dashboard in demo mode on a project with one commit.
pub(super) struct Place {
    _temp: tempfile::TempDir,
    pub(super) project: PathBuf,
    /// The permits of the runs that may go on at the same time.
    pub(super) runs: Arc<Semaphore>,
    base: String,
    token: String,
    client: reqwest::Client,
}

pub(super) fn git(folder: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {said}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

impl Place {
    pub(super) async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dirs = temp_dirs(&temp.path().join("home"));
        fs::create_dir_all(&dirs.data).unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        init_git_repo(&project);
        let mut shared =
            Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
        shared.dirs_override = Some(dirs);
        shared.config.project.clone_from(&project);
        *shared.project_dir.write().unwrap() = project.clone();
        let runs = Arc::clone(&shared.agent_run_semaphore);
        let (base, token, _) = spawn_test_server(shared).await;
        Self {
            _temp: temp,
            project,
            runs,
            base,
            token,
            client: reqwest::Client::new(),
        }
    }

    pub(super) async fn post(&self, route: &str, body: Value) -> (u16, Value) {
        let request = self
            .client
            .post(format!("{}/api/threads{route}", self.base));
        let request = request
            .bearer_auth(&self.token)
            .header("origin", &self.base);
        let answer = request.json(&body).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    pub(super) async fn delete(&self, route: &str) -> (u16, Value) {
        let address = format!("{}/api/threads{route}", self.base);
        let request = self.client.delete(address).bearer_auth(&self.token);
        let answer = request.header("origin", &self.base).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    pub(super) async fn get(&self, route: &str) -> Value {
        let request = self.client.get(format!("{}/api/threads{route}", self.base));
        let answer = request.bearer_auth(&self.token).send().await.unwrap();
        answer.json().await.unwrap()
    }

    pub(super) async fn thread(&self, id: &str) -> Value {
        let all = self.get("").await;
        let mut threads = all["threads"].as_array().unwrap().iter();
        threads.find(|thread| thread["id"] == id).unwrap().clone()
    }

    /// A thread that has ended, with its worktree and its branch.
    pub(super) async fn ended_thread(&self) -> (String, PathBuf, String) {
        let (_, created) = self.post("", json!({ "prompt": "Change a file" })).await;
        let thread = &created["thread"];
        let [id, folder, branch] =
            ["id", "worktree_path", "branch"].map(|name| thread[name].as_str().unwrap().to_owned());
        assert_eq!(thread["isolated_worktree"], true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while self.thread(&id).await["status"] == "running" {
            assert!(tokio::time::Instant::now() < deadline, "the thread ends");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (id, folder.into(), branch)
    }

    /// Asks for a merge that must be refused with `reason`, and looks that nothing is gone.
    async fn merge_is_refused(&self, id: &str, folder: &Path, reason: &str) {
        let (status, answer) = self.post(&format!("/{id}/merge"), json!({})).await;
        let error = answer["error"].as_str().unwrap_or_default();
        assert_eq!(status, 400, "{answer}");
        assert!(error.contains(reason), "{error}");
        assert_eq!(
            fs::read_to_string(folder.join("new.txt")).unwrap(),
            "work\n"
        );
        let thread = self.thread(id).await;
        assert_eq!(thread["status"], "done");
        assert_eq!(thread["isolated_worktree"], true);
    }
}

#[tokio::test]
async fn a_thread_whose_changes_cannot_be_read_is_not_merged_and_keeps_its_worktree() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    let index = git(&folder, &["rev-parse", "--git-path", "index"]);
    fs::write(folder.join(index), "damaged").unwrap();

    place
        .merge_is_refused(&id, &folder, "Git cannot tell what is uncommitted")
        .await;
    git(&place.project, &["rev-parse", "--verify", &branch]);
}

#[tokio::test]
async fn a_thread_with_a_repository_in_its_worktree_is_not_merged_without_it() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    let site = folder.join("site");
    fs::create_dir(&site).unwrap();
    init_git_repo(&site);

    place.merge_is_refused(&id, &folder, "`site`").await;
    assert!(site.join("calc.py").exists());
    assert_eq!(git(&folder, &["status", "--short"]).lines().count(), 2);

    // The agent can have committed it itself: then the link is on the branch.
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-qm", "all"]);
    let (_, answer) = place.post(&format!("/{id}/merge"), json!({})).await;
    assert_eq!(answer["code"], "own_repository", "{answer}");
    assert!(site.join("calc.py").exists());
    git(&place.project, &["rev-parse", "--verify", &branch]);

    fs::remove_dir_all(site.join(".git")).unwrap();
    git(&folder, &["rm", "-q", "--cached", "site"]);
    let (status, answer) = place.post(&format!("/{id}/merge"), json!({})).await;
    assert_eq!(status, 200, "{answer}");
    assert!(place.project.join("site/calc.py").exists());
}

#[tokio::test]
async fn a_thread_with_work_that_is_nowhere_else_is_removed_only_on_purpose() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    let (route, on_purpose) = (format!("/{id}"), format!("/{id}?discard_work=true"));
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    let (status, answer) = place.delete(&route).await;
    assert_eq!((status, &answer["code"]), (409, &json!("unsaved_work")));
    let error = answer["error"].as_str().unwrap();
    assert!(error.contains("uncommitted file(s)"), "{error}");

    // The branch goes too, so a commit there is no safer.
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "work"]);
    let (status, answer) = place.delete(&route).await;
    let error = answer["error"].as_str().unwrap_or_default();
    assert_eq!(status, 409, "{answer}");
    assert!(error.contains(&format!("only `{branch}` has")), "{error}");
    assert!(folder.join("new.txt").exists());
    assert_eq!(place.thread(&id).await["isolated_worktree"], true);

    assert_eq!(place.delete(&on_purpose).await.0, 200);
    assert!(!folder.exists());
    assert_eq!(git(&place.project, &["branch", "--list", &branch]), "");
}

#[tokio::test]
async fn a_thread_whose_work_is_merged_is_removed_without_a_question() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "--allow-empty", "-m", "work"]);
    git(&place.project, &["merge", "-q", &branch]);
    let (status, answer) = place.delete(&format!("/{id}")).await;
    assert_eq!(status, 200, "{answer}");
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_diff_that_git_cannot_make_is_not_shown_as_no_changes() {
    let place = Place::new().await;
    let (id, folder, _) = place.ended_thread().await;
    fs::write(folder.join("calc.py"), "work\n").unwrap();
    let route = format!("/{id}/diff");
    let shown = place.get(&route).await;
    assert!(shown["diff"].as_str().unwrap().contains("+work"), "{shown}");

    let index = git(&folder, &["rev-parse", "--git-path", "index"]);
    fs::write(folder.join(index), "damaged").unwrap();

    let shown = place.get(&route).await;
    let said = shown["diff"].as_str().unwrap();
    assert!(said.starts_with("Git cannot show the changes"), "{shown}");
}

#[tokio::test]
async fn work_that_the_agent_committed_is_in_the_diff_of_its_thread() {
    let place = Place::new().await;
    let (id, folder, _) = place.ended_thread().await;
    let route = format!("/{id}/diff");
    let shown = place.get(&route).await;
    assert!(shown["diff"].as_str().unwrap().contains("clean"), "{shown}");

    fs::write(folder.join("calc.py"), "committed\n").unwrap();
    git(&folder, &["commit", "-qam", "by the agent"]);
    let shown = place.get(&route).await;
    let diff = shown["diff"].as_str().unwrap();
    assert!(diff.contains("+committed"), "{shown}");
    assert_eq!([&shown["files_changed"], &shown["added"]], [1, 1]);
    let card = place.thread(&id).await;
    assert_eq!([&card["diff_files"], &card["diff_added"]], [1, 1]);

    fs::write(folder.join("calc.py"), "committed\nand not\n").unwrap();
    let shown = place.get(&route).await;
    let diff = shown["diff"].as_str().unwrap();
    assert!(diff.contains("+committed") && diff.contains("+and not"));
}

#[tokio::test]
async fn a_run_whose_changes_cannot_be_read_is_not_done() {
    // Git stops at this setting when it is asked for the status.
    let worker = "echo work > new.txt; git config status.showUntrackedFiles nonsense";
    let run = Run::new("single", worker).await;

    run_attempt(&run.context, &run.worker).await;

    let thread = run.thread();
    assert_eq!(thread.status, "failed");
    let said = &thread.output_tail;
    assert!(
        said.starts_with("Git cannot tell what was changed"),
        "{said}"
    );
}

#[tokio::test]
async fn a_repository_without_a_commit_can_be_read() {
    let folder = tempfile::tempdir().unwrap();
    git(folder.path(), &["init", "-q"]);
    fs::write(folder.path().join("new.txt"), "work\n").unwrap();

    let (changed, ..) = read_worktree_diff_detail(folder.path(), folder.path(), None)
        .await
        .unwrap();
    assert_eq!(changed, ["new.txt"]);
    let (_, text) = text_of_changes(folder.path(), folder.path(), None)
        .await
        .unwrap();
    assert!(text.contains("new.txt"), "{text}");
}

#[tokio::test]
async fn new_files_are_merged_also_where_git_is_set_to_hide_them() {
    let place = Place::new().await;
    git(
        &place.project,
        &["config", "status.showUntrackedFiles", "no"],
    );
    let (id, folder, _) = place.ended_thread().await;
    fs::write(folder.join("new.txt"), "work\n").unwrap();

    let (status, answer) = place.post(&format!("/{id}/merge"), json!({})).await;

    assert_eq!(status, 200, "{answer}");
    let merged = fs::read_to_string(place.project.join("new.txt"));
    assert_eq!(merged.unwrap_or_default(), "work\n");
}

#[tokio::test]
async fn a_thread_whose_work_is_not_on_its_branch_is_not_merged() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    git(&folder, &["checkout", "-q", "--detach"]);
    fs::write(folder.join("new.txt"), "work\n").unwrap();

    let reason = format!("the folder is not on `{branch}`");
    place.merge_is_refused(&id, &folder, &reason).await;
}

#[tokio::test]
async fn a_merge_of_your_own_that_is_not_finished_stays_as_it_is() {
    let place = Place::new().await;
    let (id, folder, _) = place.ended_thread().await;
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    let file = place.project.join("calc.py");
    git(&place.project, &["checkout", "-q", "-b", "theirs"]);
    fs::write(&file, "theirs\n").unwrap();
    git(&place.project, &["commit", "-qam", "theirs"]);
    git(&place.project, &["checkout", "-q", "-"]);
    fs::write(&file, "ours\n").unwrap();
    git(&place.project, &["commit", "-qam", "ours"]);
    let mut merge = std::process::Command::new("git");
    let merge = merge.args(["merge", "theirs"]).current_dir(&place.project);
    assert!(!merge.output().unwrap().status.success(), "it conflicts");
    fs::write(&file, "solved by hand\n").unwrap();
    git(&place.project, &["add", "calc.py"]);

    let (status, answer) = place.post(&format!("/{id}/merge"), json!({})).await;

    assert_eq!(status, 409, "{answer}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "solved by hand\n");
    git(&place.project, &["rev-parse", "--verify", "MERGE_HEAD"]);
    assert!(folder.join("new.txt").exists());
}

#[tokio::test]
async fn a_thread_is_merged_only_into_a_branch_which_the_answer_names() {
    let place = Place::new().await;
    let (id, folder, branch) = place.ended_thread().await;
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    git(&place.project, &["checkout", "-q", "--detach"]);

    let (status, answer) = place.post(&format!("/{id}/merge"), json!({})).await;

    assert_eq!(status, 409, "{answer}");
    assert_eq!(answer["code"], "detached_head", "{answer}");
    assert!(folder.join("new.txt").exists());
    git(&place.project, &["rev-parse", "--verify", &branch]);

    git(&place.project, &["checkout", "-q", "-b", "topic"]);
    let (status, answer) = place.post(&format!("/{id}/merge"), json!({})).await;
    assert_eq!(
        (status, &answer["into"]),
        (200, &json!("topic")),
        "{answer}"
    );
    assert_eq!(git(&place.project, &["show", "topic:new.txt"]), "work");
}

#[tokio::test]
async fn a_merge_that_could_not_be_undone_is_not_called_undone() {
    let place = Place::new().await;
    let (id, folder, _) = place.ended_thread().await;
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    // The lock stays, so Git cannot undo the merge that it has begun either.
    let hook = place.project.join(".git/hooks/pre-merge-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script =
        r#": > "$(git rev-parse --git-path index.lock)"; echo refused by the hook >&2; exit 1"#;
    write_program(&hook, script);

    let (status, answer) = place.post(&format!("/{id}/merge"), json!({})).await;

    assert_eq!(status, 409, "{answer}");
    let error = answer["error"].as_str().unwrap();
    assert!(error.contains("still in the middle"), "{error}");
    assert!(error.contains("refused by the hook"), "{error}");
    git(&place.project, &["rev-parse", "--verify", "MERGE_HEAD"]);
    assert!(folder.join("new.txt").exists());
}

#[tokio::test]
async fn a_merge_that_git_did_not_begin_is_not_called_a_conflict() {
    let place = Place::new().await;
    let (id, folder, _) = place.ended_thread().await;
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    fs::write(place.project.join("new.txt"), "mine\n").unwrap();

    let (status, answer) = place.post(&format!("/{id}/merge"), json!({})).await;

    assert_eq!(status, 409, "{answer}");
    let error = answer["error"].as_str().unwrap();
    assert!(error.contains("Git did not begin"), "{error}");
    let mine = fs::read_to_string(place.project.join("new.txt")).unwrap();
    assert_eq!(mine, "mine\n");
}

#[tokio::test]
async fn one_thread_at_a_time_works_in_a_folder_without_a_repository() {
    let place = Place::new().await;
    fs::remove_dir_all(place.project.join(".git")).unwrap();
    // The one that is taken waits for its turn, so it has not ended when the others are asked for.
    let all = u32::try_from(place.runs.available_permits()).unwrap();
    let _busy = place.runs.acquire_many(all).await.unwrap();
    let ask = || {
        place.post(
            "",
            json!({ "prompt": "Change it", "isolated_worktree": false }),
        )
    };

    let answers = tokio::join!(ask(), ask(), ask());

    let answers = [answers.0, answers.1, answers.2].map(|(_, answer)| answer);
    let (started, refused): (Vec<_>, Vec<_>) = answers
        .iter()
        .partition(|answer| answer["thread"].is_object());
    assert_eq!(started.len(), 1, "{answers:?}");
    for answer in refused {
        let why = answer["error"].as_str().unwrap();
        assert!(why.contains("Another agent is at work"), "{why}");
    }
}

#[tokio::test]
async fn a_thread_that_can_get_no_worktree_does_not_run_in_your_own_files() {
    let place = Place::new().await;
    fs::create_dir(place.project.join(".recode")).unwrap();
    fs::write(place.project.join(".recode/worktrees"), "in the way").unwrap();

    let (status, answer) = place.post("", json!({ "prompt": "Change a file" })).await;
    assert_eq!(status, 400, "{answer}");
    assert!(answer["error"].as_str().unwrap().starts_with("Not started"));

    // Git reads no commit here either, but that is not because there is none.
    let head = place.project.join(".git/HEAD");
    let before = fs::read_to_string(&head).unwrap();
    fs::write(&head, "damaged").unwrap();
    let (status, answer) = place.post("", json!({ "prompt": "Change a file" })).await;
    assert_eq!(status, 400, "{answer}");
    fs::write(&head, before).unwrap();

    let tasks = json!({ "tasks": ["One", "Two"] });
    let (status, answer) = place.post("/batch", tasks).await;
    assert_eq!(status, 400, "{answer}");
    assert_eq!(answer["not_started"][1]["task"], "Two");
}

/// A thread in live mode on a project with one commit, whose worker is a shell script.
pub(super) struct Run {
    _temp: tempfile::TempDir,
    pub(super) project: PathBuf,
    pub(super) worker: PathBuf,
    pub(super) context: ThreadRunContext,
    pub(super) base: String,
}

/// Copied by another program: one that this process has open for writing cannot be run.
pub(super) fn write_program(path: &Path, script: &str) {
    let draft = path.with_extension("draft");
    fs::write(&draft, format!("#!/bin/sh\n{script}\n")).unwrap();
    let mut install = std::process::Command::new("install");
    let status = install.args(["-m", "755"]).arg(&draft).arg(path).status();
    assert!(status.unwrap().success());
}

impl Run {
    /// The worker is good when it leaves `new.txt`.
    pub(super) async fn new(strategy: &str, worker_script: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        init_git_repo(&project);
        let worker = temp.path().join("worker");
        write_program(&worker, worker_script);
        let base = read_git_head(&project).await.unwrap();
        let branch = "recode/change-1";
        let work_dir = add_thread_worktree(&project, branch, "change-1").await;
        let context = ThreadRunContext {
            manager: Arc::new(WorktreeManager::default()),
            id: "thr-1".into(),
            prompt: "Change a file".into(),
            project_root: project.clone(),
            work_dir: work_dir.unwrap(),
            branch: branch.into(),
            isolated_worktree: true,
            base_commit: Some(base.clone()),
            live_mode: true,
            access: RunAccess::unchanged("workspace", "off"),
            provider: None,
            model: None,
            strategy: strategy.into(),
            verify_command: Some("test -f new.txt".into()),
            fast_model: Some("fast".into()),
            strong_model: Some("strong".into()),
            candidates: 2,
            adversarial_review: false,
            pref_dir: None,
            stop: Arc::default(),
        };
        let thread = starting_thread(&context, "Change a file".into(), "smart".into());
        let listed = context.manager.list(thread, Arc::clone(&context.stop));
        listed.unwrap();
        Self {
            _temp: temp,
            project,
            worker,
            context,
            base,
        }
    }

    pub(super) fn thread(&self) -> WorktreeThread {
        self.context.manager.snapshot().remove(0)
    }

    /// The worktrees of attempts that are still there.
    pub(super) fn attempts(&self) -> Vec<PathBuf> {
        let folders = fs::read_dir(self.project.join(".recode/worktrees")).unwrap();
        let folders = folders.map(|entry| entry.unwrap().path());
        folders
            .filter(|folder| {
                folder
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("cand-")
            })
            .collect()
    }

    /// Looks that the best attempt is still there and that the thread says where.
    pub(super) fn best_attempt_is_kept(&self) -> PathBuf {
        let [kept]: [PathBuf; 1] = self.attempts().try_into().expect("one attempt is left");
        assert_eq!(fs::read_to_string(kept.join("new.txt")).unwrap(), "work\n");
        let thread = self.thread();
        assert_eq!(thread.status, "failed");
        let error = thread.error.unwrap_or_default();
        assert!(error.contains(&kept.display().to_string()), "{error}");
        assert!(thread.output_tail.starts_with(&error), "the card shows it");
        kept
    }
}

#[tokio::test]
async fn the_best_attempt_is_put_into_the_threads_worktree() {
    let run = Run::new("best_of_n", "echo work > new.txt").await;

    assert!(run_best_of_n(&run.context, &run.worker, &run.base).await);

    let thread = run.thread();
    assert_eq!(
        (thread.status.as_str(), &thread.error),
        ("verified_ready", &None)
    );
    assert!(run.context.work_dir.join("new.txt").exists());
    assert!(run.attempts().is_empty());
}

#[tokio::test]
async fn a_best_attempt_that_could_not_be_committed_is_kept() {
    let run = Run::new("best_of_n", "echo work > new.txt").await;
    let hook = run.project.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    write_program(&hook, "echo refused by the hook >&2; exit 1");

    assert!(run_best_of_n(&run.context, &run.worker, &run.base).await);

    run.best_attempt_is_kept();
    let error = run.thread().error.unwrap();
    assert!(error.contains("refused by the hook"), "{error}");
}

#[tokio::test]
async fn a_stronger_attempt_that_could_not_be_taken_over_is_kept_beside_the_first() {
    // The first attempt leaves a lock that Git stops at in the thread's worktree.
    let worker = r#"case "$*" in
*strong*) echo work > new.txt;;
*) echo first > first.txt; : > "$(git rev-parse --git-path index.lock)"; exit 1;;
esac"#;
    let run = Run::new("cascade", worker).await;

    run_attempt(&run.context, &run.worker).await;

    run.best_attempt_is_kept();
    let first = fs::read_to_string(run.context.work_dir.join("first.txt"));
    assert_eq!(
        first.unwrap_or_default(),
        "first\n",
        "it is not thrown away for nothing"
    );
}

#[tokio::test]
async fn nothing_is_left_of_attempts_that_a_hook_of_the_project_stops() {
    let run = Run::new("best_of_n", "echo work > new.txt").await;
    let hook = run.project.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    write_program(&hook, "exit 1");

    run_best_of_n(&run.context, &run.worker, &run.base).await;

    assert_eq!(run.attempts(), Vec::<PathBuf>::new());
    let branches = git(&run.project, &["branch", "--list", "recode/cand-*"]);
    assert_eq!(branches, "");
    // The thread had its worktree before the hook was there.
    assert!(run.context.work_dir.is_dir());
}

#[tokio::test]
async fn a_branch_is_not_pushed_without_changes_that_could_not_be_committed() {
    let run = Run::new("single", "").await;
    let folder = &run.context.work_dir;
    let remote = run.project.with_file_name("remote.git");
    git(
        &run.project,
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    git(
        &run.project,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    fs::write(folder.join("new.txt"), "work\n").unwrap();
    let hook = run.project.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    write_program(&hook, "echo refused by the hook >&2; exit 1");

    let refused = commit_and_push(&run.project, folder, &run.context.branch, "feat: a file").await;

    let refused = refused.expect_err("the pull request would lack new.txt");
    assert!(refused.error.contains("refused by the hook"), "{refused}");
    assert_eq!(git(&remote, &["branch", "--list"]), "");

    fs::remove_file(hook).unwrap();
    let pushed = commit_and_push(&run.project, folder, &run.context.branch, "feat: a file").await;
    pushed.unwrap();
    let sent = git(
        &remote,
        &["show", &format!("{}:new.txt", run.context.branch)],
    );
    assert_eq!(sent, "work");
}
