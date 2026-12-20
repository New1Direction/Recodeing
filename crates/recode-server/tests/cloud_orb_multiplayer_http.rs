//! End-to-end HTTP integration tests for:
//! 1. External-Repo Librarian (`/api/librarian/external`)
//! 2. 5-Chapter Commit-Range File Tour Reviewer (`/api/changes/tour`)
//! 3. Unified Cloud Orb Fleet & Webhook Per-Thread Triggers (`/api/orbs/*`)
//! 4. Live Multiplayer Shared Thread & File-Tour Comments (`/shared/{token}`, `/api/multiplayer/*`)

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .expect("git status");
    assert!(status.success(), "git {args:?} failed");
}

#[tokio::test]
async fn librarian_file_tour_cloud_orbs_and_multiplayer_work_end_to_end() {
    let temp = tempfile::tempdir().expect("tempdir");
    let recode_home = temp.path().join("recode-home");
    fs::create_dir_all(&recode_home).expect("mkdir recode-home");

    // Create an external upstream repository for Librarian to shallow-clone via `file://`
    let upstream = temp.path().join("upstream-axum");
    fs::create_dir_all(upstream.join("src")).expect("mkdir upstream");
    run_git(&upstream, &["init"]);
    fs::write(
        upstream.join("src/router.rs"),
        "pub fn merge_router(a: usize, b: usize) -> usize {\n    a + b\n}\n",
    )
    .expect("write upstream router.rs");
    run_git(&upstream, &["add", "."]);
    run_git(&upstream, &["commit", "-m", "Add merge_router"]);

    // Create the active project with 2 commits spanning all 5 architectural File Tour chapters
    let project = temp.path().join("project");
    fs::create_dir_all(project.join("src")).expect("mkdir src");
    fs::create_dir_all(project.join("ui")).expect("mkdir ui");
    fs::create_dir_all(project.join("tests")).expect("mkdir tests");
    run_git(&project, &["init"]);
    fs::write(project.join("README.md"), "# Demo\n").expect("write readme");
    run_git(&project, &["add", "."]);
    run_git(&project, &["commit", "-m", "Initial commit"]);

    fs::write(
        project.join("ui/panel.js"),
        "export function renderPanel() { return 1; }\n",
    )
    .expect("write ui");
    fs::write(
        project.join("tests/auth_test.rs"),
        "#[test]\nfn verifies_gate() { assert_eq!(1, 1); }\n",
    )
    .expect("write test");
    fs::write(
        project.join("src/auth_api.rs"),
        "pub async fn handle_login() -> bool { api_authenticated() }\n",
    )
    .expect("write api");
    fs::write(
        project.join("src/engine.rs"),
        "pub fn compute_budget(cap: u64) -> u64 { cap }\n",
    )
    .expect("write core");
    fs::write(
        project.join("src/model.rs"),
        "pub struct OrbContract { pub cap_usd: u64 }\n",
    )
    .expect("write model");
    run_git(&project, &["add", "."]);
    run_git(&project, &["commit", "-m", "Ship multi-layer feature"]);

    let dashboard = Dashboard::bind_with_cloud(
        DashboardConfig {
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
        },
        CloudBindOptions {
            recode_home: Some(recode_home),
            labs: Some(true),
            ..CloudBindOptions::default()
        },
    )
    .await
    .expect("bind dashboard");

    let url = dashboard.url();
    let (origin, token) = url.split_once("/#").expect("origin and token");
    let origin = origin.to_string();
    let token = token.to_string();
    let server_task = tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });

    let client = reqwest::Client::new();
    let auth_hdr = format!("Bearer {token}");

    // 1. Static new UI scripts & CSS are served
    for asset in [
        "/file-tour.js",
        "/orb-fleet.js",
        "/multiplayer.js",
        "/shared-room.js",
        "/cloud-multiplayer.css",
    ] {
        let r = client
            .get(format!("{origin}{asset}"))
            .send()
            .await
            .expect("asset");
        assert_eq!(r.status(), reqwest::StatusCode::OK, "asset {asset}");
    }

    // 2. External Librarian rejects git flag injection and shallow-clones upstream repo cleanly
    let bad_lib = client
        .post(format!("{origin}/api/librarian/external"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "repo": "--upload-pack=evil", "query": "merge_router" }))
        .send()
        .await
        .expect("bad librarian");
    assert_eq!(bad_lib.status(), reqwest::StatusCode::BAD_REQUEST);

    let upstream_url = format!("file://{}", upstream.display());
    let ok_lib: Value = client
        .post(format!("{origin}/api/librarian/external"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "repo": upstream_url, "query": "merge_router" }))
        .send()
        .await
        .expect("ok librarian")
        .json()
        .await
        .expect("librarian json");
    assert_eq!(ok_lib["ok"], true, "librarian response: {ok_lib}");
    assert_eq!(ok_lib["matches"][0]["path"], "src/router.rs");

    // 3. Commit-Range File Tour orders steps architecturally (1 -> 2 -> 3 -> 4 -> 5), not alphabetically
    let tour: Value = client
        .post(format!("{origin}/api/changes/tour"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "range": "HEAD~1..HEAD", "synthesize": false }))
        .send()
        .await
        .expect("tour post")
        .json()
        .await
        .expect("tour json");
    let paths: Vec<&str> = tour["steps"]
        .as_array()
        .expect("steps array")
        .iter()
        .filter_map(|s| s["path"].as_str())
        .collect();
    assert_eq!(
        paths,
        vec![
            "src/model.rs",
            "src/engine.rs",
            "src/auth_api.rs",
            "ui/panel.js",
            "tests/auth_test.rs",
        ]
    );
    assert!(
        tour["steps"][2]["risks"]
            .as_array()
            .expect("risks")
            .iter()
            .any(|r| r == "Auth / Gate")
    );

    // 4. Unified Cloud Orb Fleet + Capability-Token Webhook Trigger
    let trig: Value = client
        .post(format!("{origin}/api/orbs/triggers"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "kind": "webhook",
            "label_or_filter": "linear-bug",
            "driver": "local_orb",
            "spend_cap_usd": 4.0
        }))
        .send()
        .await
        .expect("create trigger")
        .json()
        .await
        .expect("trigger json");
    let wh_tok = trig["trigger"]["webhook_token"].as_str().expect("wh token");

    let bad_wh = client
        .post(format!("{origin}/api/orbs/webhook/wh_invalid"))
        .json(&json!({ "issue": { "title": "Fix race" } }))
        .send()
        .await
        .expect("bad webhook");
    assert_eq!(bad_wh.status(), reqwest::StatusCode::UNAUTHORIZED);

    let fired: Value = client
        .post(format!("{origin}/api/orbs/webhook/{wh_tok}"))
        .json(&json!({
            "issue": {
                "title": "Fix checkout race condition",
                "body": "Repro steps in staging"
            }
        }))
        .send()
        .await
        .expect("fire webhook")
        .json()
        .await
        .expect("fired json");
    assert_eq!(fired["ok"], true);
    assert!(
        fired["orb_id"]
            .as_str()
            .expect("orb_id")
            .starts_with("orb_")
    );

    // 5. Live Multiplayer Room: capability-scoped guest comments & permission enforcement
    let room_res: Value = client
        .post(format!("{origin}/api/multiplayer/rooms"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "permission": "comment",
            "range": "HEAD~1..HEAD",
            "messages": [{ "role": "user", "text": "Review auth changes" }]
        }))
        .send()
        .await
        .expect("create room")
        .json()
        .await
        .expect("room json");
    let mp_tok = room_res["room"]["token"].as_str().expect("mp token");

    // Guest view works without host Bearer token and never echoes the capability token back in JSON
    let pub_room: Value = client
        .get(format!("{origin}/api/multiplayer/public/{mp_tok}"))
        .send()
        .await
        .expect("public room")
        .json()
        .await
        .expect("public room json");
    assert_eq!(pub_room["token"], "");
    assert_eq!(pub_room["tour"]["steps"].as_array().map(Vec::len), Some(5));

    // Guest can post anchored File-Tour comment
    let c_res = client
        .post(format!("{origin}/api/multiplayer/public/{mp_tok}/comments"))
        .json(&json!({
            "author": "Alex",
            "path": "src/auth_api.rs",
            "line": 1,
            "chapter": "API & Transport Boundary",
            "body": "Double-check session header expiry"
        }))
        .send()
        .await
        .expect("post comment");
    assert_eq!(c_res.status(), reqwest::StatusCode::OK);

    // Comment-only room blocks guest co-steer messages (403)
    let denied_steer = client
        .post(format!("{origin}/api/multiplayer/public/{mp_tok}/messages"))
        .json(&json!({ "author": "Alex", "text": "Try rewriting engine.rs" }))
        .send()
        .await
        .expect("denied steer");
    assert_eq!(denied_steer.status(), reqwest::StatusCode::FORBIDDEN);

    server_task.abort();
}
