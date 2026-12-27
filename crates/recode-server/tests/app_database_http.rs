//! An app's database file through the real routes: a file that cannot be understood is reported and
//! left alone, and writes made at once are all kept.

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

struct App {
    client: Client,
    origin: String,
    token: String,
    database: PathBuf,
    _home: Option<tempfile::TempDir>,
}

impl App {
    async fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let app = Self::open(home.path(), "team-board").await;
        // The first write says where the database is kept.
        let (status, _) = app
            .call(Method::POST, "/app-db/workspace/cards", json!({"n": 0}))
            .await;
        assert_eq!(status, StatusCode::OK);
        let recode_home = home.path().join("recode-home");
        let database = find(&recode_home, "team-board.json").expect("the database file");
        Self {
            database,
            _home: Some(home),
            ..app
        }
    }

    /// The dashboard of the project in `folder`, whose data is kept under `home`.
    async fn open(home: &Path, folder: &str) -> Self {
        let project = home.join(folder);
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("index.html"), "<!doctype html><h1>Board</h1>").unwrap();
        let config = DashboardConfig {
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
        };
        let cloud = CloudBindOptions {
            recode_home: Some(home.join("recode-home")),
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
            database: PathBuf::new(),
            _home: None,
        }
    }

    async fn cards(&self) -> Vec<Value> {
        let path = "/app-db/workspace/cards";
        let (status, answer) = self.call(Method::GET, path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer["items"].as_array().cloned().unwrap_or_default()
    }

    async fn add_card(&self, title: &str) {
        let card = json!({"title": title});
        let (status, answer) = self
            .call(Method::POST, "/app-db/workspace/cards", card)
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }

    async fn publish(&self, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, "/api/ship/publish-app", body).await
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
}

fn find(folder: &std::path::Path, name: &str) -> Option<PathBuf> {
    fs::read_dir(folder).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            find(&path, name)
        } else {
            (entry.file_name() == name).then_some(path)
        }
    })
}

#[tokio::test]
async fn a_damaged_database_is_reported_and_never_written_over() {
    let app = App::start().await;
    let whole = fs::read(&app.database).unwrap();
    let damaged = &whole[..whole.len() - 4];
    fs::write(&app.database, damaged).unwrap();

    let doc = json!({"title": "new"});
    for (method, path) in [
        (Method::GET, "/app-db/workspace/cards"),
        (Method::POST, "/app-db/workspace/cards"),
        (Method::PATCH, "/app-db/workspace/cards/x"),
        (Method::DELETE, "/app-db/workspace/cards/x"),
        (Method::GET, "/app-db/workspace/_kv/k"),
        (Method::PUT, "/app-db/workspace/_kv/k"),
        (Method::GET, "/api/app-db"),
        (Method::GET, "/api/app-db/export"),
        (Method::GET, "/api/ship/export-bundle"),
        (Method::POST, "/api/ship/publish-app"),
    ] {
        let (status, answer) = app.call(method.clone(), path, doc.clone()).await;
        let what = format!("{method} {path}: {answer}");
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{what}");
        assert_eq!(answer["error"], "state_file_damaged", "{what}");
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains("team-board.json"), "{what}");
        assert_eq!(fs::read(&app.database).unwrap(), damaged, "{what}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn writes_made_at_once_are_all_kept() {
    const WRITES: usize = 60;
    let app = App::start().await;
    let writes = (1..=WRITES).map(|n| {
        let request = app
            .client
            .post(format!("{}/app-db/workspace/cards", app.origin))
            .bearer_auth(&app.token)
            .header("origin", &app.origin)
            .json(&json!({ "n": n }));
        tokio::spawn(async move { request.send().await.unwrap().status() })
    });
    for write in writes.collect::<Vec<_>>() {
        assert_eq!(write.await.unwrap(), StatusCode::OK);
    }
    let (_, cards) = app
        .call(Method::GET, "/app-db/workspace/cards", Value::Null)
        .await;
    assert_eq!(cards["count"], WRITES + 1);
}

#[tokio::test]
async fn two_projects_with_the_same_folder_name_do_not_share_their_data() {
    let home = tempfile::tempdir().unwrap();
    let first = App::open(home.path(), "a/team-board").await;
    let second = App::open(home.path(), "b/team-board").await;
    first.add_card("from a").await;
    assert!(second.cards().await.is_empty());
    second.add_card("from b").await;

    // Opened again, each still has its own.
    for (folder, title) in [("a/team-board", "from a"), ("b/team-board", "from b")] {
        let cards = App::open(home.path(), folder).await.cards().await;
        assert_eq!(cards.len(), 1, "{folder}: {cards:?}");
        assert_eq!(cards[0]["title"], title, "{folder}");
    }
}

#[tokio::test]
async fn a_project_keeps_its_data_when_it_is_moved_or_was_saved_by_an_older_version() {
    let home = tempfile::tempdir().unwrap();
    let app = App::open(home.path(), "a/team-board").await;
    app.add_card("kept").await;
    fs::create_dir_all(home.path().join("b")).unwrap();
    fs::rename(
        home.path().join("a/team-board"),
        home.path().join("b/team-board"),
    )
    .unwrap();
    let moved = App::open(home.path(), "b/team-board").await;
    assert_eq!(moved.cards().await.len(), 1);

    let file = find(&home.path().join("recode-home"), "team-board.json").unwrap();
    let mut saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    saved.as_object_mut().unwrap().remove("project");
    fs::write(&file, saved.to_string()).unwrap();
    let older = App::open(home.path(), "b/team-board").await;
    assert_eq!(older.cards().await.len(), 1);
}

#[tokio::test]
async fn publishing_does_not_replace_the_app_of_another_project() {
    let home = tempfile::tempdir().unwrap();
    let first = App::open(home.path(), "a/team-board").await;
    let second = App::open(home.path(), "b/team-board").await;
    let (_, one) = first.publish(json!({})).await;
    let (_, two) = second.publish(json!({})).await;
    assert_eq!(one["slug"], "team-board", "{one}");
    assert_ne!(two["slug"], one["slug"], "{two}");
    let (_, again) = second.publish(json!({})).await;
    assert_eq!(again["slug"], two["slug"], "its address stays");
    let (_, offered) = second
        .call(Method::GET, "/api/ship/preflight", Value::Null)
        .await;
    assert_eq!(offered["suggested_slug"], two["slug"], "{offered}");

    let (status, refused) = second.publish(json!({"slug": "team-board"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"], "address_taken", "{refused}");
}
