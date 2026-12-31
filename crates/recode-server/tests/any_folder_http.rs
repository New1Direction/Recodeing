//! The dashboard in folders of every kind, through the real routes: the person's home folder, a folder without a
//! repository, an empty one, a read-only one. The home folder is a made-up one.
#![cfg(unix)]

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

#[path = "any_folder/changes.rs"]
mod changes;
#[path = "any_folder/copies.rs"]
mod copies;
#[path = "any_folder/home.rs"]
mod home;

/// A computer with a home folder in it, and a dashboard that has one of its folders open.
pub struct Place {
    client: Client,
    origin: String,
    token: String,
    /// Holds the home folder.
    pub top: PathBuf,
    pub home: PathBuf,
    /// Recodeing's own data.
    pub data: PathBuf,
    _dir: tempfile::TempDir,
}

impl Place {
    /// With `folder` of the home folder open. It is made when it is not there.
    pub async fn open(folder: &str) -> Self {
        Self::open_with(folder, false).await
    }

    pub async fn open_with(folder: &str, labs: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = fs::canonicalize(dir.path()).unwrap();
        let (home, own) = (top.join("home/ada"), top.join("recode-home"));
        fs::create_dir_all(home.join(folder)).unwrap();
        let config = DashboardConfig {
            executable: "/usr/bin/true".into(),
            project: fs::canonicalize(home.join(folder)).unwrap(),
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
            recode_home: Some(own.clone()),
            home: Some(home.clone()),
            labs: Some(labs),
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
            top,
            home,
            data: own.join("data"),
            _dir: dir,
        }
    }

    async fn answer(&self, request: reqwest::RequestBuilder) -> (StatusCode, Value) {
        let request = request.bearer_auth(&self.token);
        let response = request.header("Origin", &self.origin).send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        // No answer of the server says that the folder needs git.
        let low = text.to_lowercase();
        for advice in [
            "not a git repo",
            "git init",
            "requires a git",
            "needs a git",
            "no git repo",
            "git commit yet",
            // The commits of the repository that Recodeing keeps are not the person's.
            "the folder as it was",
        ] {
            assert!(!low.contains(advice), "{text}");
        }
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    /// The answer, whatever its status is.
    pub async fn ask(&self, path: &str) -> Value {
        let request = self.client.get(format!("{}{path}", self.origin));
        self.answer(request).await.1
    }

    pub async fn get(&self, path: &str) -> Value {
        let (status, answer) = self
            .answer(self.client.get(format!("{}{path}", self.origin)))
            .await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        answer
    }

    pub async fn try_post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let request = self.client.post(format!("{}{path}", self.origin));
        self.answer(request.json(&body)).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Value {
        let (status, answer) = self.try_post(path, body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        answer
    }

    /// What a page of the previewed app gets, which has no token.
    pub async fn previewed(&self, path: &str) -> (StatusCode, String) {
        let host = self.origin.replace("http://127.0.0.1", "localhost");
        let address = format!("{}/app-preview/{path}", self.origin);
        let request = self.client.get(address).header("Host", host);
        let answer = request.send().await.unwrap();
        (answer.status(), answer.text().await.unwrap())
    }

    pub async fn switch_to(&self, folder: &Path) -> Value {
        let folder = fs::canonicalize(folder).unwrap();
        let answer = self
            .post("/api/workspaces/switch", json!({ "path": folder }))
            .await;
        assert_eq!(answer["current"], json!(folder));
        answer
    }
}

/// What a person is told of the folder, as one text.
pub fn told(workspaces: &Value) -> String {
    let notices = workspaces["notices"].as_array().unwrap();
    let notices: Vec<&str> = notices.iter().filter_map(Value::as_str).collect();
    notices.join(" ")
}
