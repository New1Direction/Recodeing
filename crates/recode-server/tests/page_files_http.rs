//! What the dashboard gives to a page of the project: files of the project, and no others.
//!
//! A command of the agent runs in a sandbox that keeps some files from it. It can still make a link
//! to such a file in the project, so a route that followed the link would read the file for it.
//!
//! The last two tests need a browser that starts as this user: name one in RECODE_CHROME_BIN.

#![cfg(unix)]

use axum::Router;
use axum::response::Html;
use axum::routing::get;
use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::Command;

const OUTSIDE: &str = "<main id=\"from-outside\">not of this project</main>";

struct Place {
    project: PathBuf,
    /// A folder beside the project, with the files that no page may have.
    outside: PathBuf,
    origin: String,
    token: String,
    client: Client,
    _temp: tempfile::TempDir,
}

impl Place {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let (project, outside) = (top.join("board"), top.join("outside"));
        fs::create_dir_all(project.join("assets")).unwrap();
        fs::create_dir_all(project.join(".recode")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(project.join("index.html"), "<!doctype html><h1>One</h1>").unwrap();
        fs::write(project.join("assets/site.css"), "h1 { color: red }").unwrap();
        fs::write(project.join(".recode/notes.txt"), "kept by the program").unwrap();
        fs::write(outside.join("page.html"), OUTSIDE).unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &["commit", "-qm", "First"],
        ] {
            let mut git = Command::new("git");
            git.args(["-c", "user.name=T", "-c", "user.email=t@example.com"]);
            assert!(
                git.args(args)
                    .current_dir(&project)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let config = DashboardConfig {
            executable: PathBuf::from("/usr/bin/true"),
            project: project.clone(),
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
            recode_home: Some(top.join("recode-home")),
            ..CloudBindOptions::default()
        };
        let dashboard = Dashboard::bind_with_cloud(config, cloud).await.unwrap();
        let url = dashboard.url();
        let (origin, token) = url.split_once("/#").unwrap();
        let (origin, token) = (origin.to_owned(), token.to_owned());
        tokio::spawn(async move {
            let _ = dashboard.serve().await;
        });
        Place {
            project,
            outside,
            origin,
            token,
            client: Client::new(),
            _temp: temp,
        }
    }

    /// A file of a preview, asked for as the browser does it.
    async fn previewed(&self, path: &str) -> (StatusCode, String) {
        let host = self.origin.replace("http://127.0.0.1", "localhost");
        let request = self.client.get(format!("{}{path}", self.origin));
        let answer = request.header("Host", host).send().await.unwrap();
        (answer.status(), answer.text().await.unwrap())
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let request = self.client.post(format!("{}{path}", self.origin));
        let request = request.bearer_auth(&self.token);
        let request = request.header("Origin", &self.origin).json(&body);
        let answer = request.send().await.unwrap();
        (answer.status(), answer.json().await.unwrap_or_default())
    }

    /// The check of the project's page, without a model.
    async fn checked(&self) -> (StatusCode, Value) {
        self.post("/api/visual/audit", json!({"synthesize": false}))
            .await
    }
}

/// Every way to a file outside, and to one that the program keeps for itself.
const REFUSED: [&str; 3] = ["linked/page.html", "direct.html", "state/notes.txt"];

fn add_links(folder: &std::path::Path, outside: &std::path::Path) {
    fs::create_dir_all(folder.join(".recode")).unwrap();
    fs::write(folder.join(".recode/notes.txt"), "kept by the program").unwrap();
    symlink(outside, folder.join("linked")).unwrap();
    symlink(outside.join("page.html"), folder.join("direct.html")).unwrap();
    symlink(folder.join(".recode"), folder.join("state")).unwrap();
    symlink(folder.join("assets"), folder.join("styles")).unwrap();
}

#[tokio::test]
async fn a_preview_holds_only_files_of_the_project() {
    let place = Place::open().await;
    add_links(&place.project, &place.outside);
    for path in REFUSED {
        let (status, body) = place.previewed(&format!("/app-preview/{path}")).await;
        assert!(status.is_client_error(), "{path}: {status} {body}");
        assert!(!body.contains("not of this project"), "{path}");
    }
    // A link to another folder of the project is what `npm link` and pnpm make.
    let (status, body) = place.previewed("/app-preview/styles/site.css").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, "h1 { color: red }")
    );
}

#[tokio::test]
async fn a_preview_of_a_bake_off_holds_only_files_of_its_worktree() {
    let place = Place::open().await;
    let started = json!({"prompt": "Redesign the header", "auto_run": false});
    let (_, started) = place.post("/api/bakeoff", started).await;
    let id = started["bakeoff"]["id"].as_str().unwrap();
    let folder = started["bakeoff"]["variant_a"]["worktree_dir"].as_str();
    add_links(std::path::Path::new(folder.unwrap()), &place.outside);
    let preview = format!("/api/bakeoff/{id}/preview/a");
    for path in REFUSED {
        let (status, body) = place.previewed(&format!("{preview}/{path}")).await;
        assert!(status.is_client_error(), "{path}: {status} {body}");
        assert!(!body.contains("not of this project"), "{path}");
    }
    let (status, _) = place.previewed(&format!("{preview}/styles/site.css")).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_pin_is_taken_from_a_page_of_the_project_only() {
    let place = Place::open().await;
    add_links(&place.project, &place.outside);
    for target in ["linked/page.html", "direct.html"] {
        let (status, answer) = place.post("/api/pins", json!({"target": target})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{target}: {answer}");
        assert!(!answer.to_string().contains("from-outside"), "{target}");
    }
}

#[tokio::test]
async fn the_usual_page_is_checked_only_when_it_is_in_the_project() {
    let place = Place::open().await;
    let page = place.project.join("index.html");
    fs::remove_file(&page).unwrap();
    symlink(place.outside.join("page.html"), &page).unwrap();
    let (status, answer) = place.checked().await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
}

fn has_browser() -> bool {
    let named = std::env::var_os("RECODE_CHROME_BIN").is_some();
    if !named {
        eprintln!("skipped: RECODE_CHROME_BIN is not set");
    }
    named
}

#[tokio::test]
async fn a_picture_of_a_web_page_is_kept_in_the_project() {
    if !has_browser() {
        return;
    }
    let place = Place::open().await;
    let site = Router::new().route("/", get(|| async { Html("<h1>Reference</h1>") }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, site).await });
    let asked = json!({"url": url, "capture_screenshot": true});
    let (status, answer) = place.post("/api/visual/url-blueprint", asked).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let picture = answer["screenshot_path"].as_str().expect("a picture");
    assert!(picture.starts_with(".recode/attachments/"), "{picture}");
    let picture = fs::read(place.project.join(picture)).unwrap();
    assert!(picture.starts_with(b"\x89PNG"));
    let side = |at: usize| u32::from_be_bytes(picture[at..at + 4].try_into().unwrap());
    assert_eq!((side(16), side(20)), (1280, 840));
}

/// The page is shown three times: with a picture of its own, with one that is not there, and with
/// one from outside. The third must look like the second.
#[tokio::test]
async fn the_check_of_a_page_shows_nothing_from_outside() {
    if !has_browser() {
        return;
    }
    let place = Place::open().await;
    let drawing = "<svg xmlns='http://www.w3.org/2000/svg' width='1400' height='900'><rect width='1400' height='900' fill='#f0f'/></svg>";
    for folder in [&place.project, &place.outside] {
        fs::write(folder.join("a.svg"), drawing).unwrap();
    }
    let elsewhere = format!("file://{}/", place.outside.display());
    let mut seen = Vec::new();
    for from in ["", "none/", &elsewhere] {
        let page = format!(
            "<!doctype html><title>Board</title><meta name=viewport content='width=device-width'><h1>One</h1><img alt='' style='position:absolute;top:0;left:0' src='{from}a.svg'>"
        );
        fs::write(place.project.join("index.html"), page).unwrap();
        let (status, answer) = place.checked().await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let picture = answer["screenshot_path"].as_str().expect("a picture");
        let picture = fs::read(place.project.join(picture)).unwrap();
        seen.push((answer["findings"].to_string(), picture));
    }
    let [(_, shown), (_, empty), (said, picture)] = seen.try_into().unwrap();
    assert!(shown != empty, "its own picture is shown");
    assert!(picture == empty, "the outside picture is shown");
    assert!(
        said.contains("not opened") && said.contains("a.svg"),
        "{said}"
    );
}
