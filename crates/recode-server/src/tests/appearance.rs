//! How the page looks: materials, wallpapers, themes, and Pick and Set.

use super::{spawn_test_server, temp_dirs, test_state};
use crate::{live_ui, page_script};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn materials_are_saved_globally_and_per_project_outside_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project.clone());
    state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    let url = format!("{base}/api/appearance/materials");

    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let empty: Value = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(empty["global"].is_null() && empty["project"].is_null());

    for (scope, marker) in [("global", "everywhere"), ("project", "here")] {
        let saved = client
            .post(&url)
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "scope": scope, "state": { "version": 1, "marker": marker } }))
            .send()
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
    }
    let both: Value = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(both["global"]["marker"], "everywhere");
    assert_eq!(both["project"]["marker"], "here");
    // Stored in the user's config folder; nothing is written into the project.
    assert!(
        temp.path()
            .join("recode-home/config/materials.json")
            .is_file()
    );
    assert!(!project.join(".recode").exists());

    for bad in [
        json!({ "scope": "elsewhere", "state": {} }),
        json!({ "scope": "global", "state": "not an object" }),
    ] {
        let refused = client
            .post(&url)
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }

    let removed = client
        .delete(format!("{url}?scope=project"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::OK);
    let after: Value = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(after["project"].is_null());
    assert_eq!(after["global"]["marker"], "everywhere");

    server.abort();
}

#[tokio::test]
async fn wallpapers_upload_serve_by_ticket_and_stay_sandboxed() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Every wallpaper API route needs the session token.
    let unauth = client
        .get(format!("{base}/api/wallpapers"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    // A script is refused; a video and an HTML page are accepted.
    let refused = client
        .post(format!("{base}/api/wallpapers/upload?name=run.sh"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .body("#!/bin/sh")
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let clip: Vec<u8> = (0..=255_u8).cycle().take(1000).collect();
    for (name, body) in [
        ("..%2F..%2Floop.webm", clip.clone()),
        (
            "scene.html",
            b"<script>document.title='x'</script>".to_vec(),
        ),
    ] {
        let saved = client
            .post(format!("{base}/api/wallpapers/upload?name={name}"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
    }
    // The traversal in the name was dropped: the file landed in the wallpapers folder.
    let folder = temp.path().join("recode-home/config/wallpapers");
    assert!(folder.join("loop.webm").is_file());
    assert!(!temp.path().join("loop.webm").exists());

    let listed: Value = client
        .get(format!("{base}/api/wallpapers"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["items"].as_array().unwrap().len(), 2);
    assert_eq!(listed["selection"]["source"], "none");

    // A ticket serves that one file, with ranges, and carries no session token.
    let ticket: Value = client
        .post(format!("{base}/api/wallpapers/loop.webm/ticket"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let media_url = format!("{base}{}", ticket["url"].as_str().unwrap());
    assert!(!media_url.contains(&token));
    let part = client
        .get(&media_url)
        .header("Range", "bytes=10-19")
        .send()
        .await
        .unwrap();
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.headers()["content-range"], "bytes 10-19/1000");
    assert_eq!(part.headers()["content-type"], "video/webm");
    assert_eq!(part.bytes().await.unwrap().as_ref(), &clip[10..20]);
    let guessed = client
        .get(format!("{base}/wallpaper/t/{}", "0".repeat(48)))
        .send()
        .await
        .unwrap();
    assert_eq!(guessed.status(), StatusCode::NOT_FOUND);

    // An HTML wallpaper is served sandboxed, offline, and frameable only by this page.
    let html_ticket: Value = client
        .post(format!("{base}/api/wallpapers/scene.html/ticket"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page = client
        .get(format!("{base}{}", html_ticket["url"].as_str().unwrap()))
        .send()
        .await
        .unwrap();
    let policy = page.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(policy.starts_with("sandbox allow-scripts;"));
    assert!(policy.contains("connect-src 'none'"));
    assert!(!policy.contains("allow-same-origin"));

    // Selecting, then deleting the selected file, clears the selection.
    let chosen = client
        .post(format!("{base}/api/wallpapers/selection"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "source": "file:loop.webm", "dim": 200, "blur": 3, "reactive": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(chosen.status(), StatusCode::OK);
    assert_eq!(
        chosen.json::<Value>().await.unwrap()["selection"]["dim"],
        90
    );
    let missing = client
        .post(format!("{base}/api/wallpapers/selection"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "source": "file:gone.mp4", "dim": 1, "blur": 0, "reactive": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let deleted: Value = client
        .delete(format!("{base}/api/wallpapers/loop.webm"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(deleted["selection"]["source"], "none");
    assert_eq!(
        client.get(&media_url).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    server.abort();
}

#[tokio::test]
async fn pick_and_set_saves_a_rule_only_with_live_ui_and_only_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let ui = temp.path().join("ui");
    std::fs::create_dir_all(ui.join("dashboard")).unwrap();
    std::fs::write(ui.join("index.html"), "<!doctype html>").unwrap();
    std::fs::write(ui.join(page_script::PARTS[0]), "\"use strict\";").unwrap();
    std::fs::write(ui.join("dashboard.css"), ".pill {\n  color: red;\n}\n").unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.config.ui_dir = live_ui::ui_dir_from(Some(ui.as_os_str())).unwrap();
    let (base, token, _server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    let save = |body: Value| {
        client
            .post(format!("{base}/api/live-ui/css"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&body)
            .send()
    };
    let edit = json!({ "file": "dashboard.css", "line": 1, "selector": ".pill",
        "changes": [{ "property": "color", "expected": "red", "value": "#3ddc97" }] });

    let saved = save(edit.clone()).await.unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let css = client
        .get(format!("{base}/dashboard.css"))
        .send()
        .await
        .unwrap();
    assert_eq!(css.text().await.unwrap(), ".pill {\n  color: #3ddc97;\n}\n");

    // The same save again finds a different value than it expects: refused, file untouched.
    let stale = save(edit).await.unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let body: Value = stale.json().await.unwrap();
    assert_eq!(body["error"], "live_ui_css_changed");

    // Without the page's token, nothing is changed.
    let anonymous = client
        .post(format!("{base}/api/live-ui/css"))
        .header("Origin", &base)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        std::fs::read_to_string(ui.join("dashboard.css")).unwrap(),
        ".pill {\n  color: #3ddc97;\n}\n"
    );
}

#[tokio::test]
async fn pick_and_set_cannot_save_to_the_built_in_page() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, _server) = spawn_test_server(state).await;
    let refused = reqwest::Client::new()
        .post(format!("{base}/api/live-ui/css"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(
            &json!({ "file": "dashboard.css", "line": 1, "selector": "body",
            "changes": [{ "property": "color", "expected": null, "value": "red" }] }),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let body: Value = refused.json().await.unwrap();
    assert_eq!(body["error"], "live_ui_off");
}

#[tokio::test]
async fn api_themes_get_and_post_validate_auth_and_selection() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let unauth = client
        .get(format!("{base}/api/themes"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    let listed = client
        .get(format!("{base}/api/themes"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let body: Value = listed.json().await.unwrap();
    assert_eq!(body["active_theme"], "prism");
    assert!(body["themes"].as_array().unwrap().len() >= 6);

    let bad = client
        .post(format!("{base}/api/theme"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .body(r#"{"theme":"nonexistent-theme"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let switched = client
        .post(format!("{base}/api/theme"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .body(r#"{"theme":"amber-crt","font":"studio-mono","save":false}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(switched.status(), StatusCode::OK);
    let switched_json: Value = switched.json().await.unwrap();
    assert_eq!(switched_json["active_theme"], "amber-crt");
    assert_eq!(switched_json["active_font"], "studio-mono");
    assert_eq!(switched_json["theme"]["id"], "amber-crt");

    server.abort();
}
