//! The labs switch: phone pairing, shared rooms, jam links and portals answer
//! nothing until it is on, and only the dashboard itself can turn it on. In a build without labs they
//! never answer, and neither do remote agents and Walk Away, and all of them say why
//! (`cargo test -p recode-server --no-default-features --test labs_http`).

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use reqwest::{Client, Method, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// One request for each labs feature, and for each kind of path it answers on.
const LABS_REQUESTS: [(&str, &str); 10] = [
    ("GET", "/api/phone-pair"),
    ("GET", "/api/multiplayer/rooms"),
    ("GET", "/shared/mp_some_room"),
    ("POST", "/api/jam/invites"),
    ("GET", "/jam/some-link"),
    ("GET", "/portal/p-1/"),
    ("GET", "/box/demo/"),
    ("POST", "/api/bots/bot_1/portals"),
    ("POST", "/api/bots/bot_1/portal-feedback"),
    ("GET", "/api/bots/cloud/ports"),
];

/// What needs no switch, and is only in a build with labs.
#[cfg(not(feature = "labs"))]
const WITHOUT_SWITCH: [(&str, &str); 3] = [
    ("GET", "/api/orbs/status"),
    ("POST", "/api/orbs/webhook/some-token"),
    ("GET", "/api/walkaway/runs"),
];

/// Routes that are not labs features and sit next to ones that are.
const OTHER_REQUESTS: [&str; 6] = [
    "/api/orbs/status",
    "/api/walkaway/runs",
    "/api/app-db",
    "/api/bots/status",
    "/walkaway.js",
    "/multiplayer.js",
];

struct Running {
    origin: String,
    token: String,
    client: Client,
}

impl Running {
    fn request(&self, method: &str, path: &str) -> RequestBuilder {
        let method = Method::from_bytes(method.as_bytes()).expect("method");
        self.client
            .request(method, format!("{}{path}", self.origin))
            .header("Origin", &self.origin)
            .header("Authorization", format!("Bearer {}", self.token))
    }

    /// The status and, when the body is JSON, its `error` field.
    async fn answer(&self, method: &str, path: &str) -> (StatusCode, String) {
        let response = self.request(method, path).send().await.expect("response");
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        (
            status,
            body["error"].as_str().unwrap_or_default().to_owned(),
        )
    }

    async fn labs_state(&self) -> Value {
        let response = self
            .request("GET", "/api/labs")
            .send()
            .await
            .expect("labs state");
        assert_eq!(response.status(), StatusCode::OK);
        response.json().await.expect("labs json")
    }

    async fn switch(&self, enabled: bool) -> StatusCode {
        self.request("POST", "/api/labs")
            .json(&json!({ "enabled": enabled }))
            .send()
            .await
            .expect("switch")
            .status()
    }
}

async fn start(home: &Path, labs: Option<bool>) -> Running {
    let project: PathBuf = home.join("project");
    fs::create_dir_all(&project).expect("project");
    let dashboard = Dashboard::bind_with_cloud(
        DashboardConfig {
            executable: PathBuf::from("/usr/bin/true"),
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
        },
        CloudBindOptions {
            recode_home: Some(home.join("recode-home")),
            labs,
            ..CloudBindOptions::default()
        },
    )
    .await
    .expect("bind dashboard");
    let url = dashboard.url();
    let (origin, token) = url.split_once("/#").expect("origin and token");
    let (origin, token) = (origin.to_owned(), token.to_owned());
    tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });
    Running {
        origin,
        token,
        client: Client::new(),
    }
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn labs_features_answer_nothing_until_the_switch_is_on() {
    let temp = tempfile::tempdir().expect("tempdir");
    let app = start(temp.path(), None).await;

    assert_eq!(app.labs_state().await["enabled"], false);
    for (method, path) in LABS_REQUESTS {
        let (status, error) = app.answer(method, path).await;
        assert_eq!(
            (status, error.as_str()),
            (StatusCode::FORBIDDEN, "labs_off"),
            "{method} {path}"
        );
    }

    assert_eq!(app.switch(true).await, StatusCode::OK);

    assert_eq!(app.labs_state().await["enabled"], true);
    for (method, path) in LABS_REQUESTS {
        let (_status, error) = app.answer(method, path).await;
        assert_ne!(error, "labs_off", "{method} {path}");
    }
}

#[tokio::test]
async fn the_switch_leaves_other_routes_alone() {
    let temp = tempfile::tempdir().expect("tempdir");
    let app = start(temp.path(), None).await;

    for path in OTHER_REQUESTS {
        let (status, error) = app.answer("GET", path).await;
        assert_ne!(error, "labs_off", "{path}");
        assert_ne!(status, StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn the_state_names_each_feature_and_its_limit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let app = start(temp.path(), None).await;

    let state = app.labs_state().await;

    let features = state["features"].as_array().expect("features");
    let names: Vec<&str> = features.iter().filter_map(|f| f["name"].as_str()).collect();
    let switched = [
        "Phone pairing",
        "Shared rooms",
        "Jam links",
        "Preview links",
    ];
    // A build without labs lists all that it does not have.
    let missing: &[&str] = if cfg!(feature = "labs") {
        &[]
    } else {
        &["Remote agents", "Background runs"]
    };
    assert_eq!(names, [missing, &switched].concat());
    for feature in features {
        assert!(
            feature["limit"]
                .as_str()
                .is_some_and(|limit| limit.len() > 20),
            "{feature}"
        );
    }
}

#[tokio::test]
async fn only_the_dashboard_can_turn_labs_on() {
    let temp = tempfile::tempdir().expect("tempdir");
    let app = start(temp.path(), None).await;
    let body = json!({ "enabled": true });
    let preview_origin = app.origin.replacen("127.0.0.1", "localhost", 1);

    let without_token = app
        .client
        .post(format!("{}/api/labs", app.origin))
        .header("Origin", &app.origin)
        .json(&body)
        .send()
        .await
        .expect("no token")
        .status();
    let from_a_preview = app
        .client
        .post(format!("{}/api/labs", app.origin))
        .header("Origin", &preview_origin)
        .header("Authorization", format!("Bearer {}", app.token))
        .json(&body)
        .send()
        .await
        .expect("preview origin")
        .status();

    assert_eq!(without_token, StatusCode::FORBIDDEN);
    assert_eq!(from_a_preview, StatusCode::FORBIDDEN);
    assert_eq!(app.labs_state().await["enabled"], false);
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn the_choice_is_kept_for_the_next_run() {
    let temp = tempfile::tempdir().expect("tempdir");
    let first = start(temp.path(), None).await;
    assert_eq!(first.switch(true).await, StatusCode::OK);

    let second = start(temp.path(), None).await;

    assert_eq!(second.labs_state().await["enabled"], true);
    assert_eq!(second.switch(false).await, StatusCode::OK);
    assert_eq!(second.labs_state().await["enabled"], false);
    let (status, error) = second.answer("GET", "/api/phone-pair").await;
    assert_eq!(
        (status, error.as_str()),
        (StatusCode::FORBIDDEN, "labs_off")
    );
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn a_damaged_choice_counts_as_off_and_is_not_written_over() {
    let temp = tempfile::tempdir().expect("tempdir");
    let file = temp.path().join("recode-home/data/labs.json");
    fs::create_dir_all(file.parent().expect("folder")).expect("data folder");
    fs::write(&file, "{\"enabled\": tr").expect("damaged choice");
    let app = start(temp.path(), None).await;
    assert_eq!(app.labs_state().await["enabled"], false);

    let answer = app
        .request("POST", "/api/labs")
        .json(&json!({ "enabled": true }));
    let answer: Value = answer.send().await.expect("answer").json().await.unwrap();

    assert_eq!(answer["error"], "not_saved");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("labs.json"), "{message}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "{\"enabled\": tr");
    assert_eq!(app.labs_state().await["enabled"], false);
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn a_choice_set_for_the_run_cannot_be_changed_from_the_page() {
    let temp = tempfile::tempdir().expect("tempdir");
    let app = start(temp.path(), Some(false)).await;

    let answer = app.switch(true).await;

    assert_eq!(answer, StatusCode::CONFLICT);
    let state = app.labs_state().await;
    assert_eq!(
        (&state["enabled"], &state["set_for_this_run"]),
        (&json!(false), &json!(true))
    );
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn labs_can_be_on_for_one_run_without_saving_the_choice() {
    let temp = tempfile::tempdir().expect("tempdir");
    let forced = start(temp.path(), Some(true)).await;
    let (_status, error) = forced.answer("GET", "/api/phone-pair").await;
    assert_ne!(error, "labs_off");

    let next = start(temp.path(), None).await;

    assert_eq!(next.labs_state().await["enabled"], false);
}

/// The saved runs of Walk Away.
#[cfg(feature = "labs")]
fn saved_runs(home: &Path) -> PathBuf {
    home.join("recode-home/data/walkaway.db")
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn walk_away_makes_no_file_before_it_is_used() {
    let temp = tempfile::tempdir().expect("tempdir");
    let app = start(temp.path(), None).await;
    let (status, _) = app.answer("GET", "/api/providers/detect").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!saved_runs(temp.path()).exists(), "nobody asked for it");

    let (status, _) = app.answer("GET", "/api/walkaway/runs").await;

    assert_eq!(
        status,
        StatusCode::OK,
        "the switch is off, and need not be on"
    );
    assert!(saved_runs(temp.path()).exists());
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn walk_away_says_when_its_saved_runs_cannot_be_opened() {
    let temp = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(saved_runs(temp.path())).expect("a folder in place of the file");
    let app = start(temp.path(), Some(true)).await;

    let listed = app.request("GET", "/api/walkaway/runs").send().await;
    let listed = listed.expect("list");
    assert_eq!(listed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let listed: Value = listed.json().await.expect("json");
    let launched = app
        .request("POST", "/api/walkaway/launch")
        .json(&json!({ "prompt": "say hello" }));
    let launched = launched.send().await.expect("launch");
    let launched: Value = launched.json().await.expect("json");

    for answer in [listed, launched] {
        let error = answer["error"].as_str().unwrap_or_default();
        assert!(error.contains("walkaway.db"), "{answer}");
    }
}

#[cfg(not(feature = "labs"))]
#[tokio::test]
async fn a_build_without_labs_says_so_and_stays_off() {
    let temp = tempfile::tempdir().expect("tempdir");
    let app = start(temp.path(), Some(true)).await;

    let state = app.labs_state().await;
    assert_eq!(state["enabled"], false);
    let why = state["not_built"].as_str().unwrap_or_default();
    assert!(why.contains("--features labs"), "{state}");
    for (method, path) in LABS_REQUESTS.into_iter().chain(WITHOUT_SWITCH) {
        let (status, error) = app.answer(method, path).await;
        assert_eq!(
            (status, error.as_str()),
            (StatusCode::NOT_IMPLEMENTED, "feature_not_built"),
            "{method} {path}"
        );
    }
    assert_eq!(app.switch(true).await, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(app.labs_state().await["enabled"], false);
}
