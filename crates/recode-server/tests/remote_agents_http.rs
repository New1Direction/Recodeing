//! What the dashboard keeps and says about remote agents is so: a damaged list is not replaced, an agent
//! that never ran is not ready for review, one that was stopped has stopped, and what one did is not lost.

#[cfg(unix)]
mod theirs;

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DAMAGED: &str = r#"{"orbs": [{"id": "orb_1", "title": "Do not lose me"#;
const LONG_ENOUGH: Duration = Duration::from_secs(30);

struct App {
    client: Client,
    origin: String,
    token: String,
    home: tempfile::TempDir,
}

fn git(folder: &Path, args: &[&str]) {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let done = Command::new("git")
        .current_dir(folder)
        .args(who)
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}");
}

/// What git says to `args` in `folder`.
fn said(folder: &Path, args: &[&str]) -> String {
    let done = Command::new("git")
        .current_dir(folder)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// A program that does `script` in place of `recode`.
#[cfg(unix)]
fn program(folder: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let program = folder.join("recode");
    fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    program
}

impl App {
    /// A dashboard whose agents are the program at `executable`.
    async fn start(executable: impl Into<PathBuf>) -> Self {
        Self::start_with(executable, false).await
    }

    async fn start_with(executable: impl Into<PathBuf>, force_bots: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(home.path().join("recode-home/data")).unwrap();
        fs::write(project.join("a.txt"), "a\n").unwrap();
        git(&project, &["init", "-q"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "one"]);
        let config = DashboardConfig {
            executable: executable.into(),
            project,
            child_args: Vec::new(),
            intro: SessionIntro {
                mode: "demo".into(),
                provider: Some("fixture".into()),
                model: Some("fixture-http".into()),
                gate: "ask".into(),
                booth: "off".into(),
                editor: None,
            },
            db_path: None,
            available_models: Vec::new(),
            port: 0,
            exit_after_session: false,
            initial_theme: None,
            initial_font: None,
            initial_subagent_provider: None,
            initial_subagent_model: None,
            ui_dir: None,
            pressings_origin: None,
        };
        let cloud = CloudBindOptions {
            recode_home: Some(home.path().join("recode-home")),
            labs: Some(true),
            force_bots,
            ..CloudBindOptions::default()
        };
        let dashboard = Dashboard::bind_with_cloud(config, cloud).await.unwrap();
        let url = dashboard.url();
        let (origin, token) = url.split_once("/#").unwrap();
        let (origin, token) = (origin.to_owned(), token.to_owned());
        tokio::spawn(dashboard.serve());
        Self {
            client: Client::new(),
            origin,
            token,
            home,
        }
    }

    fn project(&self) -> PathBuf {
        self.home.path().join("project")
    }

    /// Saves one agent with `changes` in the list, as an earlier dashboard would have left it.
    fn save(&self, changes: Value) {
        let mut store: Value = serde_json::from_str(&saved("local_orb", None)).unwrap();
        for (name, value) in changes.as_object().unwrap() {
            store["orbs"][0][name] = value.clone();
        }
        fs::write(self.file("orb-fleet.json"), store.to_string()).unwrap();
    }

    /// The file that a dashboard locks for as long as it looks after the saved agent.
    fn watch_file(&self) -> File {
        fs::create_dir_all(self.file("orb-watch")).unwrap();
        File::create(self.file("orb-watch/orb_1.lock")).unwrap()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.home.path().join("recode-home/data").join(name)
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let mut request = self
            .client
            .request(method.clone(), format!("{}{path}", self.origin))
            .bearer_auth(&self.token)
            .header("origin", &self.origin);
        if method != Method::GET {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn launch(&self, prompt: &str) -> (StatusCode, Value) {
        let body = json!({"prompt": prompt, "driver": "local_orb"});
        self.call(Method::POST, "/api/orbs/launch", body).await
    }

    async fn orbs(&self) -> Vec<Value> {
        let (_, list) = self.call(Method::GET, "/api/orbs", Value::Null).await;
        list["orbs"].as_array().cloned().unwrap_or_default()
    }

    /// The agent and its log, once `done` is true of them.
    async fn until(&self, id: &str, done: impl Fn(&Value, &str) -> bool) -> (Value, String) {
        let deadline = Instant::now() + LONG_ENOUGH;
        loop {
            let path = format!("/api/orbs/{id}/logs");
            let (_, answer) = self.call(Method::GET, &path, Value::Null).await;
            let log = answer["logs"].as_str().unwrap_or_default().to_owned();
            if done(&answer["orb"], &log) {
                return (answer["orb"].clone(), log);
            }
            assert!(Instant::now() < deadline, "{answer}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// A saved agent that is said to run as process `pid`.
fn saved(driver: &str, pid: Option<u32>) -> String {
    let orb = json!({
        "id": "orb_1", "title": "t", "prompt": "p", "driver": driver, "status": "RUNNING", "repo": "r",
        "branch": "orb/1", "region": "", "spend_cap_usd": 5.0, "close_laptop_safe": driver != "local_orb",
        "source": "manual", "remote_ref": null, "worktree_dir": null, "pid": pid, "created_unix": 1,
    });
    json!({"orbs": [orb]}).to_string()
}

#[tokio::test]
async fn a_damaged_list_is_reported_and_kept() {
    let app = App::start("/usr/bin/true").await;
    fs::write(app.file("orb-fleet.json"), DAMAGED).unwrap();
    let trigger = json!({"kind": "webhook"});
    for (method, path, body) in [
        (Method::GET, "/api/orbs", Value::Null),
        (Method::GET, "/api/orbs/status", Value::Null),
        (
            Method::POST,
            "/api/orbs/launch",
            json!({"prompt": "Tidy up"}),
        ),
        (Method::POST, "/api/orbs/config", json!({"fly_app": "mine"})),
        (Method::POST, "/api/orbs/triggers", trigger),
        (Method::DELETE, "/api/orbs/triggers/trg_1", json!({})),
        (Method::POST, "/api/orbs/orb_1/stop", json!({})),
    ] {
        let (status, answer) = app.call(method, path, body).await;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {answer}"
        );
        assert_eq!(answer["error"], "state_file_damaged", "{path}: {answer}");
    }
    assert_eq!(
        fs::read_to_string(app.file("orb-fleet.json")).unwrap(),
        DAMAGED
    );
}

#[tokio::test]
async fn saving_one_key_does_not_drop_the_keys_of_a_damaged_file() {
    let app = App::start("/usr/bin/true").await;
    let damaged = r#"{"hosted_api_token": "keep-this-one", "#;
    fs::write(app.file("orb-fleet-secrets.json"), damaged).unwrap();
    let key = json!({"linear_api_key": "a-new-one"});
    let (status, answer) = app.call(Method::POST, "/api/orbs/config", key).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert_eq!(answer["error"], "state_file_damaged");
    let kept = fs::read_to_string(app.file("orb-fleet-secrets.json")).unwrap();
    assert_eq!(kept, damaged);
}

#[tokio::test]
async fn agents_started_at_the_same_moment_are_all_listed() {
    const AT_ONCE: usize = 12;
    let app = Arc::new(App::start("/usr/bin/true").await);
    let mut starts = tokio::task::JoinSet::new();
    for number in 0..AT_ONCE {
        let app = app.clone();
        starts.spawn(async move { app.launch(&format!("Task {number}")).await });
    }
    let answers = starts.join_all().await;
    assert!(answers.iter().all(|(status, _)| status.is_success()));
    let listed = app.orbs().await;
    for (_, answer) in &answers {
        let id = &answer["orb"]["id"];
        assert!(listed.iter().any(|orb| &orb["id"] == id), "{id} is lost");
    }
}

#[tokio::test]
async fn an_agent_that_could_not_be_started_has_failed() {
    let app = App::start("/no/such/recode").await;
    let (_, answer) = app.launch("Tidy up").await;
    let id = answer["orb"]["id"].as_str().unwrap();
    let ended =
        |orb: &Value, _: &str| orb["status"] != "PROVISIONING" && orb["status"] != "RUNNING";
    let (orb, log) = app.until(id, ended).await;
    assert_eq!(orb["status"], "FAILED", "{log}");
    assert!(log.contains("could not be started"), "{log}");
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_that_was_stopped_stays_stopped() {
    let folder = tempfile::tempdir().unwrap();
    let agent = "trap 'kill $!; exit 1' TERM\necho half > half.txt\necho working\nsleep 60 &\nwait";
    let app = App::start(program(folder.path(), agent)).await;
    let (_, answer) = app.launch("Tidy up").await;
    let id = answer["orb"]["id"].as_str().unwrap();
    let working = |orb: &Value, log: &str| orb["pid"].is_u64() && log.contains("working");
    app.until(id, working).await;

    let stop = format!("/api/orbs/{id}/stop");
    let (_, stopped) = app.call(Method::POST, &stop, json!({})).await;
    assert_eq!(stopped["ok"], true, "{stopped}");
    // Its driver sees the end of the program after that, and says so last.
    let (orb, log) = app
        .until(id, |orb, log| {
            assert_eq!(orb["status"], "STOPPED", "{log}");
            log.contains("The agent ended")
        })
        .await;
    assert_eq!(orb["status"], "STOPPED", "{log}");
    let branch = orb["branch"].as_str().unwrap();
    let half = said(&app.project(), &["show", &format!("{branch}:half.txt")]);
    assert_eq!(half, "half", "what it had done is lost: {log}");
}

#[cfg(unix)]
#[tokio::test]
async fn stopping_an_old_agent_does_not_end_a_program_that_got_its_number() {
    let app = App::start("/usr/bin/true").await;
    let mut stranger = Command::new("sleep").arg("60").spawn().unwrap();
    let file = app.file("orb-fleet.json");
    fs::write(file, saved("local_orb", Some(stranger.id()))).unwrap();
    let (_, answer) = app
        .call(Method::POST, "/api/orbs/orb_1/stop", json!({}))
        .await;
    assert_eq!(answer["orb"]["status"], "STOPPED", "{answer}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let still_there = stranger.try_wait().unwrap().is_none();
    let _ = stranger.kill();
    let _ = stranger.wait();
    assert!(still_there, "another program was ended");
}

#[tokio::test]
async fn an_agent_on_a_service_is_not_said_to_have_stopped() {
    for driver in ["fly", "hosted_fleet"] {
        let app = App::start("/usr/bin/true").await;
        fs::write(app.file("orb-fleet.json"), saved(driver, None)).unwrap();
        let (_, answer) = app
            .call(Method::POST, "/api/orbs/orb_1/stop", json!({}))
            .await;
        assert_eq!(answer["ok"], false, "{answer}");
        assert_eq!(answer["error"], "stop_unconfirmed", "{answer}");
        assert_eq!(answer["orb"]["status"], "UNKNOWN", "{answer}");
        let (_, now) = app.call(Method::GET, "/api/orbs/status", Value::Null).await;
        assert_eq!(now["active_count"], 1, "it may still spend: {now}");
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains("$5.00"), "{message}");
    }
}

#[tokio::test]
async fn a_poll_that_reads_nothing_does_not_say_that_it_checked() {
    let app = App::start("/usr/bin/true").await;
    let linear = json!({"kind": "linear_issues", "label_or_filter": "bug"});
    let (_, made) = app.call(Method::POST, "/api/orbs/triggers", linear).await;
    let id = made["trigger"]["id"].as_str().unwrap();
    let poll = format!("/api/orbs/triggers/{id}/poll");
    let (_, polled) = app.call(Method::POST, &poll, json!({})).await;
    assert_eq!(polled["ok"], false, "{polled}");
    let (_, list) = app.call(Method::GET, "/api/orbs", Value::Null).await;
    let said = list["triggers"][0]["last_status"].as_str().unwrap();
    assert!(said.starts_with("Not checked"), "{said}");
}

#[tokio::test]
async fn the_settings_of_a_first_start_are_the_documented_ones() {
    let app = App::start("/usr/bin/true").await;
    let (_, list) = app.call(Method::GET, "/api/orbs", Value::Null).await;
    assert_eq!(list["config"]["default_driver"], "auto");
    assert_eq!(list["config"]["fly_region"], "iad");
    assert_eq!(list["config"]["orb_image"], "debian:bookworm-slim");
}

/// A service sends an event again when it had no answer in time, and one for each change of an issue.
#[tokio::test]
async fn an_issue_starts_one_agent_however_often_it_is_sent() {
    let app = App::start("/usr/bin/true").await;
    let wanted = json!({"kind": "webhook", "label_or_filter": "recode", "driver": "local_orb"});
    let (_, made) = app.call(Method::POST, "/api/orbs/triggers", wanted).await;
    let token = made["trigger"]["webhook_token"].as_str().unwrap();
    let hook = format!("/api/orbs/webhook/{token}");
    let issue = |number: u64, label: &str| {
        let labels = [json!({"name": label})];
        json!({"action": "edited", "issue": {"number": number, "title": "Fix it", "labels": labels}})
    };

    let (_, first) = app.call(Method::POST, &hook, issue(7, "recode")).await;
    assert_eq!(first["started"], true, "{first}");
    let (_, again) = app.call(Method::POST, &hook, issue(7, "recode")).await;
    assert_eq!(
        (&again["ok"], &again["started"]),
        (&json!(true), &json!(false)),
        "{again}"
    );
    let (_, other) = app.call(Method::POST, &hook, issue(8, "question")).await;
    assert_eq!(
        other["started"], false,
        "it does not have the label: {other}"
    );
    let (_, linear) = app
        .call(
            Method::POST,
            &hook,
            json!({"data": {"id": "a-1", "title": "x"}}),
        )
        .await;
    assert_eq!(linear["started"], true, "{linear}");

    let (_, list) = app.call(Method::GET, "/api/orbs", Value::Null).await;
    assert_eq!(list["orbs"].as_array().unwrap().len(), 2, "{list}");
}

/// Nothing ran and nothing was spent, so the issue has not had its agent.
#[tokio::test]
async fn an_issue_whose_agent_could_not_start_can_be_sent_again() {
    let app = App::start("/no/such/recode").await;
    let wanted = json!({"kind": "webhook", "driver": "local_orb"});
    let (_, made) = app.call(Method::POST, "/api/orbs/triggers", wanted).await;
    let token = made["trigger"]["webhook_token"].as_str().unwrap();
    let hook = format!("/api/orbs/webhook/{token}");
    let issue = json!({"action": "opened", "issue": {"number": 7, "title": "Fix it"}});
    let (_, first) = app.call(Method::POST, &hook, issue.clone()).await;
    let id = first["orb_id"].as_str().unwrap();
    app.until(id, |orb, _| orb["status"] == "FAILED").await;
    let (_, again) = app.call(Method::POST, &hook, issue).await;
    assert_eq!(again["started"], true, "{again}");
}

#[tokio::test]
async fn an_event_that_asks_for_no_work_starts_nothing() {
    let app = App::start("/usr/bin/true").await;
    let wanted = json!({"kind": "webhook", "driver": "local_orb"});
    let (_, made) = app.call(Method::POST, "/api/orbs/triggers", wanted).await;
    let token = made["trigger"]["webhook_token"].as_str().unwrap();
    let hook = format!("/api/orbs/webhook/{token}");
    for event in [
        json!({"zen": "Keep it logically awesome.", "hook_id": 1}),
        json!({"action": "closed", "issue": {"number": 7, "title": "Done"}}),
        json!({"action": "remove", "type": "Issue", "data": {"id": "a-1", "title": "Gone"}}),
    ] {
        let (_, answer) = app.call(Method::POST, &hook, event).await;
        assert_eq!(
            (&answer["ok"], &answer["started"]),
            (&json!(true), &json!(false)),
            "{answer}"
        );
        assert!(answer["message"].is_string(), "{answer}");
    }
    assert!(app.orbs().await.is_empty());
}

/// It was `RUNNING` for ever, and its issue was never worked on.
#[tokio::test]
async fn an_agent_that_a_closed_dashboard_never_began_has_failed_and_its_issue_can_have_another() {
    let app = App::start("/usr/bin/true").await;
    let wanted = json!({"kind": "webhook", "driver": "local_orb"});
    let (_, made) = app.call(Method::POST, "/api/orbs/triggers", wanted).await;
    let trigger = &made["trigger"];
    let hook = format!(
        "/api/orbs/webhook/{}",
        trigger["webhook_token"].as_str().unwrap()
    );
    let issue = json!({"action": "opened", "issue": {"number": 7, "title": "Fix it"}});
    let (_, first) = app.call(Method::POST, &hook, issue.clone()).await;
    let id = first["orb_id"].as_str().unwrap();
    app.until(id, |orb, _| orb["status"] == "COMPLETED").await;

    // As a dashboard leaves it that closes before the agent began.
    let list = fs::read_to_string(app.file("orb-fleet.json")).unwrap();
    let mut store: Value = serde_json::from_str(&list).unwrap();
    store["orbs"][0]["id"] = json!("orb_1");
    store["orbs"][0]["status"] = json!("PROVISIONING");
    fs::write(app.file("orb-fleet.json"), store.to_string()).unwrap();
    let watched = app.watch_file();
    watched.lock().unwrap();
    assert_eq!(
        app.orbs().await[0]["status"],
        "PROVISIONING",
        "another dashboard is at it"
    );
    let_go(watched);
    let (_, again) = app.call(Method::POST, &hook, issue).await;
    assert_eq!(again["started"], true, "{again}");
    let orbs = app.orbs().await;
    let left = orbs.iter().find(|orb| orb["id"] == "orb_1").unwrap();
    assert_eq!(left["status"], "FAILED");
}

#[tokio::test]
async fn an_agent_that_ended_while_no_dashboard_was_open_has_its_work_on_its_branch() {
    let app = App::start("/usr/bin/true").await;
    let worktree = app.home.path().join("worktree");
    let place = worktree.to_str().unwrap();
    git(
        &app.project(),
        &["worktree", "add", "-q", "-b", "orb/1", place],
    );
    fs::write(worktree.join("done.txt"), "done").unwrap();
    let mut ended = Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    app.save(json!({"worktree_dir": place, "pid": ended.id()}));
    let orbs = app.orbs().await;
    assert_eq!(orbs[0]["status"], "READY_FOR_REVIEW", "{}", orbs[0]);
    assert_eq!(said(&app.project(), &["show", "orb/1:done.txt"]), "done");
}

/// As the end of a dashboard does. Closing the file is not enough here: a program that another test is just
/// starting has a copy of it, and keeps the lock for a moment.
fn let_go(watched: fs::File) {
    watched.unlock().unwrap();
}

/// The connection went with the dashboard, and the container may go on and spend.
#[tokio::test]
async fn an_agent_on_a_host_whose_dashboard_closed_is_unknown() {
    let app = App::start("/usr/bin/true").await;
    app.save(json!({"driver": "ssh_docker", "place": "host.invalid"}));
    let watched = app.watch_file();
    watched.lock().unwrap();
    assert_eq!(app.orbs().await[0]["status"], "RUNNING");
    let_go(watched);
    assert_eq!(app.orbs().await[0]["status"], "UNKNOWN");
}

/// The usual image has neither `git` nor `recode`: a machine was paid for that could do nothing.
#[tokio::test]
async fn an_image_that_cannot_run_an_agent_is_refused_before_anything_starts() {
    let app = App::start("/usr/bin/true").await;
    let connect = json!({"fly_app": "mine", "ssh_host": "host.invalid"});
    app.call(Method::POST, "/api/orbs/config", connect).await;
    for driver in ["fly", "ssh_docker"] {
        let body = json!({"prompt": "Tidy up", "driver": driver});
        let (_, answer) = app.call(Method::POST, "/api/orbs/launch", body).await;
        let id = answer["orb"]["id"].as_str().unwrap();
        let ended = |orb: &Value, _: &str| orb["status"] != "PROVISIONING";
        let (orb, log) = app.until(id, ended).await;
        assert_eq!(orb["status"], "NEEDS_CONFIG", "{log}");
        assert!(log.contains("packaging/orb/Dockerfile"), "{log}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_begins_with_your_edits_although_one_folder_cannot_be_packed() {
    let folder = tempfile::tempdir().unwrap();
    let app = App::start(program(folder.path(), "cat a.txt")).await;
    fs::write(app.project().join("a.txt"), "an edit\n").unwrap();
    git(&app.project(), &["init", "-q", "nested"]);
    fs::write(app.project().join("nested/b.txt"), "b").unwrap();
    let (_, answer) = app.launch("Tidy up").await;
    let id = answer["orb"]["id"].as_str().unwrap();
    let (_, log) = app.until(id, |orb, _| orb["status"] == "COMPLETED").await;
    assert!(log.contains("an edit"), "{log}");
    assert!(log.contains("nested"), "it is told what it lacks: {log}");
}

#[cfg(unix)]
#[tokio::test]
async fn pulling_again_keeps_the_commits_you_added() {
    let folder = tempfile::tempdir().unwrap();
    let app = App::start(program(folder.path(), "echo done > done.txt")).await;
    let (_, answer) = app.launch("Tidy up").await;
    let id = answer["orb"]["id"].as_str().unwrap();
    let (orb, _) = app.until(id, |orb, _| orb["status"] == "COMPLETED").await;
    let branch = orb["branch"].as_str().unwrap();
    // Its folder is gone, and the person works on its branch.
    let place = orb["worktree_dir"].as_str().unwrap();
    let source = app.home.path().join("copy");
    fs::rename(place, &source).unwrap();
    git(
        &app.project(),
        &["worktree", "repair", source.to_str().unwrap()],
    );
    git(&source, &["checkout", "-q", "--detach"]);
    git(&app.project(), &["checkout", "-q", branch]);
    fs::write(app.project().join("mine.txt"), "mine").unwrap();
    git(&app.project(), &["add", "-A"]);
    git(&app.project(), &["commit", "-qm", "mine"]);
    let mut store: Value =
        serde_json::from_str(&fs::read_to_string(app.file("orb-fleet.json")).unwrap()).unwrap();
    store["orbs"][0]["worktree_dir"] = json!(source);
    fs::write(app.file("orb-fleet.json"), store.to_string()).unwrap();

    let pull = format!("/api/orbs/{id}/sync");
    let (_, pulled) = app.call(Method::POST, &pull, json!({})).await;
    assert_eq!(pulled["branch"], branch, "{pulled}");
    let last = said(&app.project(), &["log", "-1", "--format=%s", branch]);
    assert_eq!(last, "mine", "{pulled}");
    assert_eq!(said(&app.project(), &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn the_work_of_an_agent_does_not_land_in_another_project() {
    let app = App::start("/usr/bin/true").await;
    let place = app.project();
    app.save(json!({"status": "COMPLETED", "project": "/another/project", "worktree_dir": place}));
    let (status, answer) = app
        .call(Method::POST, "/api/orbs/orb_1/sync", json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("/another/project"), "{message}");
}

/// `docker stop` on the host that is set now would find nothing, which looks like an agent that ended.
#[tokio::test]
async fn an_old_agent_on_a_host_is_not_said_to_have_stopped() {
    let app = App::start("/usr/bin/true").await;
    let connect = json!({"ssh_host": "host.invalid"});
    app.call(Method::POST, "/api/orbs/config", connect).await;
    app.save(json!({"driver": "ssh_docker"}));
    let (_, answer) = app
        .call(Method::POST, "/api/orbs/orb_1/stop", json!({}))
        .await;
    assert_eq!(answer["orb"]["status"], "UNKNOWN", "{answer}");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("docker ps"), "{message}");
}

#[tokio::test]
async fn a_spending_limit_that_may_not_be_set_is_refused_and_not_changed() {
    let app = App::start_with("/usr/bin/true", true).await;
    for (path, too_little, too_much) in [
        ("/api/orbs/launch", 0.1, 250.01),
        ("/api/orbs/triggers", 0.25, 101.0),
        ("/api/bots/cloud/projects", 0.25, 101.0),
        ("/api/walkaway/launch", 0.0, -1.0),
    ] {
        for asked in [too_little, too_much] {
            let body = json!({
                "prompt": "Tidy up", "driver": "local_orb", "kind": "webhook", "spend_cap_usd": asked,
                "repo": app.home.path().join("project"),
            });
            let (status, answer) = app.call(Method::POST, path, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {asked}: {answer}");
        }
    }
    assert_eq!(app.orbs().await, Vec::<Value>::new());

    // What may be set is what is saved, to the cent.
    let body = json!({"kind": "webhook", "spend_cap_usd": 2.01});
    let (_, made) = app.call(Method::POST, "/api/orbs/triggers", body).await;
    assert_eq!(made["trigger"]["spend_cap_usd"], 2.01);
}

#[tokio::test]
async fn adding_a_project_again_raises_none_of_its_limits() {
    let app = App::start_with("/usr/bin/true", true).await;
    let project = app.home.path().join("project");
    let limits = json!({"max_micro_usd_per_task": 2_000_000, "max_micro_usd_per_day": 3_000_000});
    let bot = json!({
        "name": "Shop", "responsibility": "Keep it going", "project_path": project,
        "cloud": {"orbd": limits},
    });
    let (status, bot) = app.call(Method::POST, "/api/bots", bot).await;
    assert_eq!(status, StatusCode::OK, "{bot}");

    for (asked, wanted) in [
        (Value::Null, StatusCode::OK),
        (json!(10.0), StatusCode::BAD_REQUEST),
    ] {
        let body = json!({"repo": project, "spend_cap_usd": asked, "switch_active": false});
        let (status, answer) = app
            .call(Method::POST, "/api/bots/cloud/projects", body)
            .await;
        assert_eq!(status, wanted, "{asked}: {answer}");
        let path = format!("/api/bots/{}", bot["id"].as_str().unwrap());
        let (_, now) = app.call(Method::GET, &path, Value::Null).await;
        let kept = &now["cloud"]["orbd"];
        assert_eq!(
            kept["max_micro_usd_per_task"], limits["max_micro_usd_per_task"],
            "{asked}: {now}"
        );
        assert_eq!(
            kept["max_micro_usd_per_day"], limits["max_micro_usd_per_day"],
            "{asked}: {now}"
        );
    }
}

/// A command of another agent can put a link there: the folder is among the temporary files.
#[cfg(unix)]
#[tokio::test]
async fn what_is_behind_a_link_is_not_taken_for_the_work_of_an_agent() {
    let app = App::start("/usr/bin/true").await;
    let place = app.home.path().join("worktree");
    let place = place.to_str().unwrap();
    git(
        &app.project(),
        &["worktree", "add", "-q", "-b", "orb/1", place],
    );
    let theirs = theirs::Theirs::like(Path::new(place), "orb/1");
    theirs.take_place(Path::new(place));
    let mut ended = Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    app.save(json!({"worktree_dir": place, "pid": ended.id()}));
    // The launch of an agent makes the folder for its log.
    fs::create_dir_all(app.home.path().join("recode-home/cache/orb-logs")).unwrap();

    let is_over = |orb: &Value, _: &str| orb["status"] == "READY_FOR_REVIEW";
    app.orbs().await;
    let (orb, log) = app.until("orb_1", is_over).await;
    let sync = "/api/orbs/orb_1/sync";
    let (status, pulled) = app.call(Method::POST, sync, json!({})).await;

    assert!(log.contains(theirs::MOVED), "{log}");
    assert_eq!(orb["remote_ref"], Value::Null, "{orb}");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{pulled}");
    let why = pulled["message"].as_str().unwrap();
    assert!(why.contains(theirs::MOVED), "{why}");
    theirs.assert_untouched();
    assert_eq!(
        said(&app.project(), &["log", "--format=%s", "orb/1"]),
        "one"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_on_this_computer_does_not_start_behind_a_link() {
    let folder = tempfile::tempdir().unwrap();
    let app = App::start(program(folder.path(), "echo work > new.txt")).await;
    let theirs = theirs::Theirs::like(&app.project(), "main");
    // Git runs it in the folder of the agent, as soon as that is made.
    let hook = app.project().join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let swap = r#"own=$(pwd -P); mv "$own" "$own.moved"; ln -s"#;
    let there = theirs.folder.display();
    theirs::program(&hook, &format!("{swap} '{there}' \"$own\""));

    let (_, answer) = app.launch("Tidy up").await;
    let id = answer["orb"]["id"].as_str().unwrap();
    let (orb, log) = app.until(id, |orb, _| orb["status"] == "FAILED").await;

    assert!(log.contains(theirs::MOVED), "{log}");
    theirs.assert_untouched();
    let place = Path::new(orb["worktree_dir"].as_str().unwrap());
    fs::remove_file(place).unwrap();
    fs::remove_dir_all(place.with_extension("moved")).unwrap();
}
