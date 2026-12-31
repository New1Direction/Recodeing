//! What a dashboard hands to others while the person's home folder is open: nothing. An agent there reads whatever is in it.

use super::{serve_test_state, temp_dirs, test_state};
use crate::Shared;
use reqwest::Method;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Open {
    state: Arc<Shared>,
    origin: String,
    home: PathBuf,
    _dir: tempfile::TempDir,
}

impl Open {
    /// A dashboard with a made-up home folder open. There is a page in it, and one in its folder `app`.
    async fn home() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let home = top.join("ada");
        for folder in [home.clone(), home.join("app")] {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("index.html"), "<head></head>a page").unwrap();
        }
        let state = Arc::try_unwrap(test_state("demo", None));
        let mut state = state.unwrap_or_else(|_| panic!("unique"));
        state.project_dir = std::sync::RwLock::new(home.clone());
        state.home_override = Some(home.clone());
        state.dirs_override = Some(temp_dirs(&top.join("recode")));
        let (state, origin, _) = serve_test_state(state).await;
        Self {
            state,
            origin,
            home,
            _dir: dir,
        }
    }

    fn go_to(&self, folder: &Path) {
        *self.state.project_dir.write().unwrap() = folder.to_owned();
    }

    /// As the page asks. A body goes with `POST` only.
    async fn ask(&self, method: Method, route: &str, body: &Value) -> (u16, String) {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let has_body = method == Method::POST;
        let request = client.request(method, format!("{}{route}", self.origin));
        let mut request = request.bearer_auth("secret").header("Origin", &self.origin);
        if has_body {
            request = request.json(body);
        }
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    }

    async fn is_refused(&self, method: Method, route: &str, body: &Value) {
        let (code, told) = self.ask(method, route, body).await;
        assert_eq!(code, 409, "{route}: {told}");
        let told: Value = serde_json::from_str(&told).unwrap();
        assert_eq!(told["error"], "home_folder", "{route}: {told}");
        let why = told["message"].as_str().unwrap();
        assert!(why.contains("home folder"), "{route}: {why}");
    }
}

#[tokio::test]
async fn nothing_of_a_home_folder_is_published() {
    let open = Open::home().await;
    // Its database is not a valid one: whatever happens here, this request puts nothing online.
    let online = json!({"provider": "vercel", "cloud_db": {"kind": "none", "url": "none"}});
    for (method, route, body) in [
        (Method::GET, "/api/ship/preflight", Value::Null),
        (Method::POST, "/api/ship/publish-app", json!({})),
        (Method::GET, "/api/ship/export-bundle", Value::Null),
        (Method::POST, "/api/ship/deploy-public", online),
        (
            Method::POST,
            "/api/ship/git-pr",
            json!({"commit_message": "All of it"}),
        ),
    ] {
        open.is_refused(method, route, &body).await;
    }
    assert!(!open.home.join(".git").exists());

    // A folder in it is published as before.
    open.go_to(&open.home.join("app"));
    let route = "/api/ship/publish-app";
    let (code, told) = open.ask(Method::POST, route, &json!({})).await;
    assert_eq!(code, 200, "{told}");
}

/// Its preview asks for no token, and its copies have every file that the home folder has in Git.
#[tokio::test]
async fn a_bake_off_of_a_home_folder_has_no_preview() {
    let open = Open::home().await;
    let copy = open.home.parent().unwrap().join("copy");
    std::fs::create_dir(&copy).unwrap();
    std::fs::write(copy.join("index.html"), "<head></head>a page").unwrap();
    let variant = json!({
        "side": "a", "spec": {"label": "A"}, "branch": "a", "worktree_dir": copy, "status": "READY",
        "duration_ms": 0, "verified": null, "has_web_preview": true, "files_changed": [], "insertions": 0,
        "deletions": 0, "log_tail": ""
    });
    let record = |id: &str, project: &Path| {
        json!({
            "id": id, "prompt": "Change a page", "project_path": project, "base_sha": "HEAD", "verify_command": null,
            "created_unix": 1, "applied_winner": null, "variant_a": variant, "variant_b": variant
        })
    };
    let app = open.home.join("app");
    let records = json!([record("bake_home", &open.home), record("bake_app", &app)]);
    let data = open.state.resolve_dirs().unwrap().data;
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("bakeoffs.json"), records.to_string()).unwrap();

    // Whichever folder is open.
    for folder in [&open.home, &app] {
        open.go_to(folder);
        for (id, expected) in [("bake_home", 403), ("bake_app", 200)] {
            let address = open.origin.replace("127.0.0.1", "localhost");
            let address = format!("{address}/api/bakeoff/{id}/preview/a/");
            let answer = reqwest::get(address).await.unwrap();
            assert_eq!(answer.status().as_u16(), expected, "{id}");
            let told = answer.text().await.unwrap();
            assert_eq!(told.contains("a page"), expected == 200, "{told}");
            assert_eq!(told.contains("home folder"), expected == 403, "{told}");
        }
    }
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn a_shared_room_gets_nothing_of_a_home_folder() {
    let open = Open::home().await;
    let rooms = "/api/multiplayer/rooms";
    let with =
        |text: &str| json!({"messages": [{"role": "user", "text": text}], "refresh_tour": true});
    open.is_refused(Method::POST, rooms, &with("for the owner alone"))
        .await;
    let (_, all) = open.ask(Method::GET, rooms, &Value::Null).await;
    assert!(!all.contains("for the owner alone"), "{all}");

    // One that was made for a project gets nothing of it either, and keeps what it has.
    open.go_to(&open.home.join("app"));
    let (code, made) = open.ask(Method::POST, rooms, &with("about the app")).await;
    assert!(code < 300, "{made}");
    let made: Value = serde_json::from_str(&made).unwrap();
    let of_room = |field: &str| made["room"][field].as_str().unwrap().to_owned();
    open.go_to(&open.home);
    let sync = format!("{rooms}/{}/sync", of_room("id"));
    open.is_refused(Method::POST, &sync, &with("for the owner alone"))
        .await;
    let shown = format!("/api/multiplayer/public/{}", of_room("token"));
    let (_, shown) = open.ask(Method::GET, &shown, &Value::Null).await;
    assert!(shown.contains("about the app"), "{shown}");
    assert!(!shown.contains("for the owner alone"), "{shown}");
}
