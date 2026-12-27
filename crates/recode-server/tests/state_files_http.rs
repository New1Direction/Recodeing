//! The dashboard's own state files through the real routes: a file that cannot be understood is
//! reported and left as it is until the person has it set aside, and changes made at once are all kept.

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use tokio::task::JoinSet;

#[path = "state_files/run_now.rs"]
mod run_now;
#[path = "state_files/set_aside.rs"]
mod set_aside;

type Call = (Method, String, Value);

fn get(path: &str) -> Call {
    (Method::GET, path.to_owned(), Value::Null)
}

fn post(path: &str, body: Value) -> Call {
    (Method::POST, path.to_owned(), body)
}

fn delete(path: &str) -> Call {
    (Method::DELETE, path.to_owned(), Value::Null)
}

#[derive(Clone)]
struct Caller {
    client: Client,
    origin: String,
    token: String,
}

impl Caller {
    async fn call(&self, (method, path, body): Call) -> (StatusCode, Value) {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.origin))
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        if !body.is_null() {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        (status, response.json().await.unwrap_or_default())
    }

    /// The answer to a call that must be carried out.
    async fn ok(&self, call: Call) -> Value {
        let path = call.1.clone();
        let (status, answer) = self.call(call).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        answer
    }

    async fn all_at_once(&self, calls: impl IntoIterator<Item = Call>) {
        let mut running = JoinSet::new();
        for call in calls {
            let caller = self.clone();
            running.spawn(async move { caller.ok(call).await });
        }
        while let Some(done) = running.join_next().await {
            done.unwrap();
        }
    }
}

struct Place {
    caller: Caller,
    project: PathBuf,
    home: PathBuf,
    _temp: tempfile::TempDir,
}

impl Deref for Place {
    type Target = Caller;

    fn deref(&self) -> &Caller {
        &self.caller
    }
}

impl Place {
    async fn open() -> Self {
        Self::open_with(Path::new("/usr/bin/true")).await
    }

    async fn open_with(executable: &Path) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("team-board");
        let home = temp.path().join("recode-home");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("index.html"), "<!doctype html><h1>One</h1>").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &["commit", "-qm", "First"],
        ] {
            assert!(git(&project, args).status.success());
        }
        let cloud = CloudBindOptions {
            recode_home: Some(home.clone()),
            ..CloudBindOptions::default()
        };
        let dashboard = Dashboard::bind_with_cloud(config(&project, executable), cloud)
            .await
            .unwrap();
        let url = dashboard.url();
        let (origin, token) = url.split_once("/#").unwrap();
        let caller = Caller {
            client: Client::new(),
            origin: origin.to_owned(),
            token: token.to_owned(),
        };
        tokio::spawn(dashboard.serve());
        Self {
            caller,
            project,
            home,
            _temp: temp,
        }
    }

    /// The only state file in a folder of Recodeing's own, whatever its name is.
    fn only_file(&self, folder: &str) -> PathBuf {
        let files: Vec<PathBuf> = fs::read_dir(self.home.join(folder))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| !name_of(path).starts_with('.') && name_of(path).ends_with(".json"))
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        files[0].clone()
    }

    /// Damages the file, makes each of the calls, and puts it right again. Each call must answer
    /// with what is wrong and leave the file as it is.
    async fn refuses_while_damaged(&self, file: &Path, calls: impl IntoIterator<Item = Call>) {
        let whole = fs::read(file).unwrap();
        let damaged = &whole[..whole.len() - 2];
        let mut wrong = Vec::new();
        for call in calls {
            fs::write(file, damaged).unwrap();
            let name = format!("{} {}", call.0, call.1);
            let (status, answer) = self.call(call).await;
            let message = answer["message"].as_str().unwrap_or_default();
            let is_honest = status == StatusCode::INTERNAL_SERVER_ERROR
                && answer["error"] == "state_file_damaged"
                && says_where(message, file);
            if !is_honest {
                wrong.push(format!("{name} answered {status} {answer}"));
            }
            if fs::read(file).ok().as_deref() != Some(damaged) {
                wrong.push(format!("{name} changed the file"));
            }
        }
        fs::write(file, &whole).unwrap();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Damages the file and makes a call that a visitor or a preview page can make too. The answer
    /// must not say where the person's files are.
    async fn hides_where_the_file_is(&self, file: &Path, call: Call) {
        let whole = fs::read(file).unwrap();
        fs::write(file, "[").unwrap();
        let (status, answer) = self.call(call).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
        assert_eq!(answer["error"], "state_file_damaged");
        assert!(!answer.to_string().contains(name_of(file)), "{answer}");
        assert_eq!(fs::read(file).unwrap(), b"[");
        fs::write(file, whole).unwrap();
    }
}

/// Whether the text gives the full path of a damaged file. A temporary folder can have two.
fn says_where(message: &str, file: &Path) -> bool {
    let real = fs::canonicalize(file).unwrap();
    [file, real.as_path()]
        .iter()
        .any(|path| message.contains(&format!("`{}` is damaged", path.display())))
}

// The integration test executable and /usr/bin/true cannot process a native jail request.
// Use the same real launcher as the server unit tests, inside this test's temporary folder.
fn native_launcher() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().display();
    let built = Command::new("make")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../native"))
        .args([format!("BUILD={root}"), format!("{root}/test_jail")])
        .status()
        .unwrap();
    assert!(built.success());
    dir
}

fn config(project: &Path, executable: &Path) -> DashboardConfig {
    DashboardConfig {
        executable: executable.to_owned(),
        project: project.to_path_buf(),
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
    }
}

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap()
}

fn name_of(path: &Path) -> &str {
    path.file_name().unwrap().to_str().unwrap()
}

/// How many of the entries in `list` have different values in `field`.
fn different(list: &Value, field: &str) -> usize {
    let values = list.as_array().unwrap().iter();
    let values: BTreeSet<&str> = values.map(|entry| entry[field].as_str().unwrap()).collect();
    values.len()
}

#[tokio::test]
async fn damaged_automation_files_are_reported_and_kept() {
    let launcher = native_launcher();
    let place = Place::open_with(&launcher.path().join("test_jail")).await;
    let new = |name: &str| {
        let command = format!("echo {name} >> ran.txt");
        post(
            "/api/automations",
            json!({"name": name, "command": command}),
        )
    };
    let saved = place.ok(new("first")).await;
    let id = saved["automation"]["id"].as_str().unwrap();
    let run_path = format!("/api/automations/{id}/run");
    let run = post(
        &run_path,
        json!({"run_revision":saved["automation"]["run_revision"]}),
    );
    let ran = place.ok(run.clone()).await;
    let read_path = format!(
        "/api/automations/runs/{}/read",
        ran["run"]["id"].as_str().unwrap()
    );

    let jobs = place.project.join(".recode/automations.json");
    let calls = [
        get("/api/automations"),
        new("second"),
        run.clone(),
        delete(&format!("/api/automations/{id}")),
    ];
    place.refuses_while_damaged(&jobs, calls).await;

    let runs = place.project.join(".recode/automation_runs.json");
    let calls = [run.clone(), post(&read_path, json!({}))];
    place.refuses_while_damaged(&runs, calls).await;

    let approvals = find(&place.home, "automation-approvals.json").unwrap();
    place
        .refuses_while_damaged(&approvals, [new("third")])
        .await;

    // Neither hides the automations. What is not known is null, not empty.
    for (file, unknown, error) in [
        (&runs, "/runs", "/runs_error/message"),
        (
            &approvals,
            "/automations/0/approved",
            "/approvals_error/message",
        ),
    ] {
        let whole = fs::read(file).unwrap();
        fs::write(file, "[").unwrap();
        let listed = place.ok(get("/api/automations")).await;
        assert_eq!(listed["automations"][0]["name"], "first");
        assert_eq!(listed.pointer(unknown), Some(&Value::Null), "{listed}");
        let message = listed.pointer(error).and_then(Value::as_str).unwrap();
        assert!(says_where(message, file), "{message}");
        fs::write(file, whole).unwrap();
    }

    // What was refused was not done either, and everything is there once the files are whole.
    let ran = fs::read_to_string(place.project.join("ran.txt")).unwrap();
    assert_eq!(ran, "first\n");
    let listed = place.ok(get("/api/automations")).await;
    assert_eq!(different(&listed["automations"], "name"), 1);
    assert_eq!(listed["runs"].as_array().unwrap().len(), 1);
    assert_eq!(listed["automations"][0]["approved"], true);
}

fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(folder).ok()?;
    entries.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return find(&path, name);
        }
        (name_of(&path) == name).then_some(path)
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automations_saved_and_run_at_once_are_all_kept() {
    const JOBS: usize = 16;
    let launcher = native_launcher();
    let place = Place::open_with(&launcher.path().join("test_jail")).await;
    let new = |job| {
        let body = json!({"name": format!("job {job}"), "command": format!("echo {job}")});
        post("/api/automations", body)
    };
    place.all_at_once((0..JOBS).map(new)).await;
    let listed = place.ok(get("/api/automations")).await;
    assert_eq!(different(&listed["automations"], "name"), JOBS);
    let approved = listed["automations"].as_array().unwrap().iter();
    assert!(approved.clone().all(|job| job["approved"] == true));

    let run = |job: &Value| {
        let path = format!("/api/automations/{}/run", job["id"].as_str().unwrap());
        post(&path, json!({"run_revision":job["run_revision"]}))
    };
    place.all_at_once(approved.map(run)).await;
    let listed = place.ok(get("/api/automations")).await;
    assert_eq!(different(&listed["runs"], "automation_id"), JOBS);
    let jobs = listed["automations"].as_array().unwrap();
    assert!(jobs.iter().all(|job| job["last_status"] == "ok"));
}

#[tokio::test]
async fn damaged_pins_are_reported_and_kept() {
    let place = Place::open().await;
    let pin = post("/api/pins", json!({"kind": "shell_cmd", "target": "true"}));
    let made = place.ok(pin.clone()).await;
    let id = made["pin"]["id"].as_str().unwrap();
    let calls = [
        get("/api/pins"),
        pin,
        post("/api/pins/verify", json!({})),
        delete(&format!("/api/pins/{id}")),
    ];
    let file = place.only_file("data/behavioral-pins");
    place.refuses_while_damaged(&file, calls).await;
    assert_eq!(place.ok(get("/api/pins")).await["count"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pins_made_and_checked_at_once_are_all_kept() {
    const PINS: usize = 20;
    let place = Place::open().await;
    let calls = (0..PINS).flat_map(|pin| {
        let body = json!({"kind": "shell_cmd", "target": "true", "title": format!("pin {pin}")});
        [post("/api/pins", body), post("/api/pins/verify", json!({}))]
    });
    place.all_at_once(calls).await;
    let listed = place.ok(get("/api/pins")).await;
    assert_eq!(different(&listed["pins"], "title"), PINS);
}

#[tokio::test]
async fn damaged_runtime_errors_are_reported_and_kept_until_they_are_cleared() {
    let place = Place::open().await;
    let report = |message: &str| {
        let body = json!({"kind": "console_error", "message": message});
        post("/api/runtime/telemetry", body)
    };
    place.ok(report("first")).await;
    let pin = post(
        "/api/pins",
        json!({"kind": "web_dom", "target": "index.html"}),
    );
    place.ok(pin).await;
    let file = place.only_file("data/runtime-telemetry");
    let calls = [get("/api/runtime/telemetry")];
    place.refuses_while_damaged(&file, calls).await;
    place.hides_where_the_file_is(&file, report("second")).await;
    assert_eq!(place.ok(get("/api/runtime/telemetry")).await["count"], 1);

    // A pin that forbids runtime errors cannot pass while nobody can tell whether there are any.
    fs::write(&file, "[{").unwrap();
    let checked = place.ok(post("/api/pins/verify", json!({}))).await;
    let detail = checked["failures"][0]["detail"]
        .as_str()
        .unwrap_or_default();
    assert!(detail.contains("could not be checked"), "{checked}");
    let look = post("/api/visual/audit", json!({"synthesize": false}));
    let look = place.ok(look).await;
    assert_eq!(look["runtime_error_count"], Value::Null, "{look}");
    let summary = look["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("could not be checked"), "{look}");

    // Clearing throws all of it away, which is what the person asked for.
    place.ok(delete("/api/runtime/telemetry")).await;
    assert_eq!(place.ok(get("/api/runtime/telemetry")).await["count"], 0);
    place.ok(report("third")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runtime_errors_reported_at_once_are_all_kept() {
    const ERRORS: usize = 32;
    let place = Place::open().await;
    let report = |error| {
        let body = json!({"kind": "console_error", "message": format!("error {error}")});
        post("/api/runtime/telemetry", body)
    };
    place.all_at_once((0..ERRORS).map(report)).await;
    let listed = place.ok(get("/api/runtime/telemetry")).await;
    assert_eq!(different(&listed["errors"], "message"), ERRORS);
}

#[tokio::test]
async fn damaged_lessons_are_reported_and_kept() {
    let place = Place::open().await;
    let lesson = |topic: &str| {
        let body = json!({"topic": topic, "lesson": "Use --locked."});
        post("/api/memory/lessons", body)
    };
    let made = place.ok(lesson("build")).await;
    let id = made["lessons"][0]["id"].as_str().unwrap();
    let calls = [
        get("/api/memory/lessons"),
        lesson("test"),
        delete(&format!("/api/memory/lessons/{id}")),
    ];
    let file = place.only_file("data/lessons");
    place.refuses_while_damaged(&file, calls).await;
    let listed = place.ok(get("/api/memory/lessons")).await;
    assert_eq!(listed["lessons"][0]["topic"], "build");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lessons_added_at_once_are_all_kept() {
    const LESSONS: usize = 24;
    let place = Place::open().await;
    let lesson = |topic| {
        let body = json!({"topic": format!("topic {topic}"), "lesson": "Use --locked."});
        post("/api/memory/lessons", body)
    };
    place.all_at_once((0..LESSONS).map(lesson)).await;
    let listed = place.ok(get("/api/memory/lessons")).await;
    assert_eq!(different(&listed["lessons"], "topic"), LESSONS);
}

#[tokio::test]
async fn damaged_routines_are_reported_and_kept() {
    let place = Place::open().await;
    let routine = |name: &str| {
        let body = json!({"name": name, "steps": [{"action": "snapshot"}]});
        post("/api/field/routines", body)
    };
    place.ok(routine("look")).await;
    let calls = [
        get("/api/field/routines"),
        routine("again"),
        post("/api/field/routines/run", json!({"id": "look"})),
        post("/api/field/routines/delete", json!({"id": "look"})),
    ];
    let file = place.project.join(".recode/field/routines.json");
    place.refuses_while_damaged(&file, calls).await;
    let listed = place.ok(get("/api/field/routines")).await;
    assert_eq!(listed["routines"][0]["id"], "look");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn routines_saved_at_once_are_all_kept() {
    const ROUTINES: usize = 24;
    let place = Place::open().await;
    let routine = |name| {
        let body = json!({"name": format!("routine {name}"), "steps": [{"action": "snapshot"}]});
        post("/api/field/routines", body)
    };
    place.all_at_once((0..ROUTINES).map(routine)).await;
    let listed = place.ok(get("/api/field/routines")).await;
    assert_eq!(different(&listed["routines"], "id"), ROUTINES);
}

#[tokio::test]
async fn a_damaged_index_of_published_apps_is_reported_and_kept() {
    let place = Place::open().await;
    let publish = post("/api/ship/publish-app", json!({"slug": "board"}));
    let published = place.ok(publish.clone()).await;
    let live = published["live_path"].as_str().unwrap();
    let served = place
        .home
        .join("data/published-apps/board/files/index.html");
    let first = fs::read(&served).unwrap();

    fs::write(place.project.join("index.html"), "<h1>Two</h1>").unwrap();
    let index = place.home.join("data/published-apps/index.json");
    place.refuses_while_damaged(&index, [publish.clone()]).await;
    place.hides_where_the_file_is(&index, get(live)).await;
    assert_eq!(
        fs::read(&served).unwrap(),
        first,
        "the live app was replaced"
    );

    // Shipping with git does not need the index, so that part of the answer stays.
    let whole = fs::read(&index).unwrap();
    fs::write(&index, "[").unwrap();
    let preflight = place.ok(get("/api/ship/preflight")).await;
    assert_eq!(preflight["is_git_repo"], true, "{preflight}");
    assert_eq!(preflight["published_apps"], Value::Null);
    let error = &preflight["published_apps_error"]["error"];
    assert_eq!(error, "state_file_damaged");
    fs::write(&index, whole).unwrap();

    // The app keeps its link.
    let again = place.ok(publish).await;
    assert_eq!(again["live_path"], published["live_path"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn apps_published_at_once_are_all_in_the_index() {
    const APPS: usize = 8;
    let place = Place::open().await;
    let publish = |app| {
        post(
            "/api/ship/publish-app",
            json!({"slug": format!("app-{app}")}),
        )
    };
    place.all_at_once((0..APPS).map(publish)).await;
    let preflight = place.ok(get("/api/ship/preflight")).await;
    assert_eq!(different(&preflight["published_apps"], "slug"), APPS);
}

#[tokio::test]
async fn damaged_bake_offs_are_reported_and_kept() {
    let place = Place::open().await;
    let start = post(
        "/api/bakeoff",
        json!({"prompt": "New header", "auto_run": false}),
    );
    let started = place.ok(start.clone()).await;
    let id = started["bakeoff"]["id"].as_str().unwrap();
    let one = format!("/api/bakeoff/{id}");
    let calls = [
        get("/api/bakeoff"),
        get(&one),
        start,
        post(&format!("{one}/apply"), json!({"winner": "a"})),
    ];
    let file = place.home.join("data/bakeoffs.json");
    place.refuses_while_damaged(&file, calls).await;
    let preview = get(&format!("{one}/preview/a/"));
    place.hides_where_the_file_is(&file, preview).await;
    let branches = git(&place.project, &["branch", "--list", "bakeoff/*"]).stdout;
    let branches = String::from_utf8(branches).unwrap();
    assert_eq!(branches.lines().count(), 2, "{branches}");
    assert_eq!(place.ok(get(&one)).await["bakeoff"]["id"], id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bake_offs_applied_while_others_are_looked_at_are_all_noted() {
    const BAKE_OFFS: usize = 5;
    let place = Place::open().await;
    let mut calls = Vec::new();
    for _ in 0..BAKE_OFFS {
        let start = json!({"prompt": "New header", "auto_run": false});
        let started = place.ok(post("/api/bakeoff", start)).await;
        let one = format!(
            "/api/bakeoff/{}",
            started["bakeoff"]["id"].as_str().unwrap()
        );
        calls.push(get(&one));
        calls.push(post(&format!("{one}/apply"), json!({"winner": "b"})));
        calls.push(get(&one));
    }
    place.all_at_once(calls).await;
    let listed = place.ok(get("/api/bakeoff")).await;
    let listed = listed["bakeoffs"].as_array().unwrap();
    assert_eq!(listed.len(), BAKE_OFFS);
    for bake_off in listed {
        assert_eq!(bake_off["applied_winner"], "b", "{}", bake_off["id"]);
    }
}

#[tokio::test]
async fn a_damaged_trace_vault_is_reported_and_kept() {
    let place = Place::open().await;
    let config = "/api/traces/vault/config";
    place.ok(post(config, json!({"cadence_days": 7}))).await;
    let calls = [
        get("/api/traces/vault"),
        post(config, json!({"license": "mit"})),
        post("/api/traces/vault/export", json!({"only_new": true})),
    ];
    let file = place.home.join("data/trace-vault/vault_state.json");
    place.refuses_while_damaged(&file, calls).await;
    let vault = place.ok(get("/api/traces/vault")).await;
    assert_eq!(vault["config"]["cadence_days"], 7);
}

#[tokio::test]
async fn a_damaged_wallpaper_choice_is_reported_and_kept() {
    let place = Place::open().await;
    let upload = place
        .client
        .post(format!(
            "{}/api/wallpapers/upload?name=sea.png",
            place.origin
        ))
        .bearer_auth(&place.token)
        .header("Origin", &place.origin)
        .body("a picture")
        .send()
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::OK);
    let choose = |dim: u8| {
        let body = json!({"source": "file:sea.png", "dim": dim, "blur": 0, "reactive": false});
        post("/api/wallpapers/selection", body)
    };
    place.ok(choose(40)).await;
    let calls = [choose(10), delete("/api/wallpapers/sea.png")];
    let file = find(&place.home, "selection.json").unwrap();
    place.refuses_while_damaged(&file, calls).await;

    // The library is shown all the same.
    let whole = fs::read(&file).unwrap();
    fs::write(&file, "{").unwrap();
    let listed = place.ok(get("/api/wallpapers")).await;
    assert_eq!(listed["items"][0]["name"], "sea.png");
    assert_eq!(listed["selection"], Value::Null);
    let message = listed["selection_error"]["message"].as_str().unwrap();
    assert!(says_where(message, &file), "{message}");
    fs::write(&file, whole).unwrap();
    let listed = place.ok(get("/api/wallpapers")).await;
    assert_eq!(listed["items"][0]["name"], "sea.png");
    assert_eq!(listed["selection"]["dim"], 40);

    let left = place.ok(delete("/api/wallpapers/sea.png")).await;
    assert_eq!(left["selection"]["source"], "none");
    assert_eq!(left["selection"]["dim"], 40);
}

#[tokio::test]
async fn damaged_materials_are_reported_and_kept() {
    let place = Place::open().await;
    let materials = "/api/appearance/materials";
    let save = |scope: &str| post(materials, json!({"scope": scope, "state": {"glass": 1}}));
    place.ok(save("global")).await;
    let calls = [
        get(materials),
        save("global"),
        save("project"),
        delete(&format!("{materials}?scope=project")),
    ];
    let file = find(&place.home, "materials.json").unwrap();
    place.refuses_while_damaged(&file, calls).await;

    // Projects that are not a table are damage too. What a later version added is kept.
    let odd = r#"{"global":{"glass":1},"projects":[]}"#;
    fs::write(&file, odd).unwrap();
    let (status, _) = place.call(save("project")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(fs::read_to_string(&file).unwrap(), odd);
    fs::write(&file, r#"{"later":true,"projects":{"/else":{"glass":2}}}"#).unwrap();
    place.ok(save("project")).await;
    let held: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(held["later"], true);
    assert_eq!(held["projects"]["/else"]["glass"], 2);
    assert_eq!(held["projects"].as_object().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn materials_saved_at_once_are_all_kept() {
    let place = Place::open().await;
    let materials = "/api/appearance/materials";
    for round in 0..40 {
        let save = |scope: &str| {
            post(
                materials,
                json!({"scope": scope, "state": {"round": round}}),
            )
        };
        place.all_at_once([save("global"), save("project")]).await;
        let held = place.ok(get(materials)).await;
        assert_eq!(held["global"]["round"], round);
        assert_eq!(held["project"]["round"], round);
    }
}

#[tokio::test]
async fn a_damaged_undo_journal_is_reported_and_kept() {
    let place = Place::open().await;
    let undo = place.home.join("data/undo");
    let guard = recode_ext::turn_undo::TurnUndoGuard::capture(&place.project, &undo, "Header");
    fs::write(place.project.join("index.html"), "<h1>Two</h1>").unwrap();
    drop(guard);
    let calls = [
        get("/api/undo"),
        post("/api/undo/apply", json!({})),
        post("/api/undo/redo", json!({})),
    ];
    let file = find(&undo, "journal.json").unwrap();
    place.refuses_while_damaged(&file, calls).await;
    let page = || fs::read_to_string(place.project.join("index.html")).unwrap();
    assert_eq!(page(), "<h1>Two</h1>");
    place.ok(post("/api/undo/apply", json!({}))).await;
    assert_eq!(page(), "<!doctype html><h1>One</h1>");
}
