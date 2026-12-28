//! End-to-end HTTP integration tests for all 5 First-Principles pillars:
//! 1. Visual Self-Critique & SSRF-guarded DOM/Screenshot Audit (`/api/visual/audit`)
//! 2. Zero-mutation Dirty-Tree Git-Bundle Teleportation & Branch Sync (`/api/orbs/{id}/sync`)
//! 3. Zero-Repo Consumer App Creator & Tap-to-Edit Live Preview (`/api/apps/create`, `/app-preview/`)
//! 4. Proof-Carrying Receipt assets (`/work-receipt.js`, `/app-creator.js`)
//! 5. Self-Improving Verified Project Lessons & Bounce API (`/api/memory/lessons`, `/api/memory/bounce`)

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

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
        .expect("git");
    assert!(status.success(), "git {args:?} failed");
}

#[tokio::test]
async fn first_principles_pillars_work_end_to_end() {
    let temp = tempfile::tempdir().expect("tempdir");
    let apps_dir = temp.path().join("RecodeingApps");
    fs::create_dir_all(&apps_dir).expect("apps_dir");
    // A person can keep the apps on another disk, behind a link.
    let apps_link = temp.path().join("Apps");
    std::os::unix::fs::symlink(&apps_dir, &apps_link).expect("apps_link");

    let initial_proj = temp.path().join("seed-proj");
    fs::create_dir_all(&initial_proj).expect("seed-proj");
    run_git(&initial_proj, &["init"]);
    fs::write(initial_proj.join("README.md"), "# Seed\n").expect("readme");
    run_git(&initial_proj, &["add", "."]);
    run_git(&initial_proj, &["commit", "-m", "Seed"]);

    let dashboard = Dashboard::bind_with_cloud(
        DashboardConfig {
            executable: PathBuf::from("/usr/bin/true"),
            project: initial_proj,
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
            recode_home: Some(temp.path().join("recode-home")),
            labs: Some(true),
            ..CloudBindOptions::default()
        },
    )
    .await
    .expect("bind dashboard");

    let url = dashboard.url();
    let (origin, token) = url.split_once("/#").expect("origin and token");
    let origin = origin.to_string();
    let auth_hdr = format!("Bearer {token}");
    let server_task = tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });
    let client = reqwest::Client::new();

    // 1. New UI scripts serve cleanly
    for asset in ["/app-creator.js", "/work-receipt.js"] {
        let r = client
            .get(format!("{origin}{asset}"))
            .send()
            .await
            .expect("asset");
        assert_eq!(r.status(), reqwest::StatusCode::OK);
    }

    // 2. Zero-Repo Consumer App Creator scaffolds a Git app, switches workspace, and serves Live Preview
    let created: Value = client
        .post(format!("{origin}/api/apps/create"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "idea": "Personal habit tracker with daily streaks",
            "name": "Habit Pulse",
            "template": "interactive_web",
            "parent_dir": apps_link
        }))
        .send()
        .await
        .expect("create app")
        .json()
        .await
        .expect("create json");
    assert_eq!(created["ok"], true, "{created}");
    let app_path = PathBuf::from(created["project_path"].as_str().expect("project_path"));
    assert!(app_path.join(".git").is_dir());
    assert!(app_path.join("index.html").is_file());

    // Previews are served on their own origin: the same port under the name `localhost`.
    let preview_origin = origin.replacen("127.0.0.1", "localhost", 1);
    let preview_host = preview_origin.trim_start_matches("http://").to_owned();
    let preview_html = client
        .get(format!("{origin}/app-preview/"))
        .header("Host", &preview_host)
        .send()
        .await
        .expect("preview get")
        .text()
        .await
        .expect("preview text");
    assert!(preview_html.contains("Habit Pulse"));
    assert!(preview_html.contains("recode-element-picked"));

    // Secret & dot-directory paths in /app-preview/ fail closed (403)
    fs::write(app_path.join(".env"), "API_SECRET=123").expect("write .env");
    for blocked in ["/app-preview/.env", "/app-preview/.git/config"] {
        let res = client
            .get(format!("{origin}{blocked}"))
            .header("Host", &preview_host)
            .send()
            .await
            .expect("blocked get");
        assert_eq!(res.status(), reqwest::StatusCode::FORBIDDEN, "{blocked}");
    }

    // 3. Visual Audit rejects remote SSRF URLs and audits workspace HTML cleanly
    let ssrf = client
        .post(format!("{origin}/api/visual/audit"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "target": "https://evil.example.com" }))
        .send()
        .await
        .expect("ssrf");
    assert_eq!(ssrf.status(), reqwest::StatusCode::BAD_REQUEST);

    let audit: Value = client
        .post(format!("{origin}/api/visual/audit"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "target": "index.html", "synthesize": false }))
        .send()
        .await
        .expect("audit")
        .json()
        .await
        .expect("audit json");
    assert_eq!(audit["ok"], true, "{audit}");
    assert_eq!(
        audit["findings"].as_array().map(Vec::len),
        Some(0),
        "{audit}"
    );

    // 4. Dirty-Tree Git-Bundle Teleportation -> remote agent worktree -> sync back to the local
    // `orb/<id>` branch
    fs::write(app_path.join("dirty_note.txt"), "uncommitted local state\n").expect("dirty write");
    let launched: Value = client
        .post(format!("{origin}/api/orbs/launch"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "prompt": "Add streak counter logic",
            "driver": "local_orb",
            "spend_cap_usd": 3.0
        }))
        .send()
        .await
        .expect("launch orb")
        .json()
        .await
        .expect("launch json");
    let orb_id = launched["orb"]["id"].as_str().expect("orb id");
    let orb_branch = launched["orb"]["branch"].as_str().expect("orb branch");

    // The worktree is published before the agent stages its last changes. Let it finish
    // before the test writes to the same index, and verify both the automatic and manual pulls.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let saved = loop {
        let logs_res: Value = client
            .get(format!("{origin}/api/orbs/{orb_id}/logs"))
            .header("Authorization", &auth_hdr)
            .send()
            .await
            .expect("logs")
            .json()
            .await
            .expect("logs json");
        match logs_res["orb"]["status"].as_str() {
            Some("COMPLETED") => break logs_res,
            Some("PROVISIONING" | "RUNNING") => {}
            _ => panic!("agent did not finish successfully: {logs_res}"),
        }
        assert!(tokio::time::Instant::now() < deadline, "{logs_res}");
        tokio::time::sleep(Duration::from_millis(40)).await;
    };
    let original = saved["orb"]["remote_ref"].as_str().expect("automatic pull");
    let wt = PathBuf::from(saved["orb"]["worktree_dir"].as_str().expect("worktree"));
    // Dirty uncommitted file teleported into the remote agent's isolated worktree!
    assert_eq!(
        fs::read_to_string(wt.join("dirty_note.txt")).expect("teleported dirty file"),
        "uncommitted local state\n"
    );

    // Simulate the remote agent committing work on its isolated branch and syncing back into the
    // local repo
    fs::write(wt.join("streak.js"), "export const streak = 7;\n").expect("orb commit file");
    run_git(&wt, &["add", "."]);
    run_git(&wt, &["commit", "-m", "Implement 7-day streak"]);

    let synced: Value = client
        .post(format!("{origin}/api/orbs/{orb_id}/sync"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .expect("sync orb")
        .json()
        .await
        .expect("sync json");
    assert_eq!(synced["ok"], true, "{synced}");
    assert_eq!(synced["branch"], orb_branch);
    let commit = synced["landed_commit"].as_str().expect("manual pull");
    assert_ne!(commit, original);
    run_git(
        &app_path,
        &["cat-file", "-e", &format!("{commit}:streak.js")],
    );
    assert!(!app_path.join("streak.js").exists());

    // 5. Verified Project Lessons & Bounce Settings API
    let l_res: Value = client
        .post(format!("{origin}/api/memory/lessons"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "topic": "preview-assets",
            "lesson": "Keep stylesheet and script paths relative for /app-preview/.",
            "evidence": "/app-preview/"
        }))
        .send()
        .await
        .expect("post lesson")
        .json()
        .await
        .expect("lesson json");
    assert_eq!(l_res["ok"], true);
    assert_eq!(l_res["lessons"][0]["topic"], "preview-assets");
    if let Some(lid) = l_res["lessons"][0]["id"].as_str() {
        let _ = client
            .delete(format!("{origin}/api/memory/lessons/{lid}"))
            .header("Authorization", &auth_hdr)
            .header("Origin", &origin)
            .send()
            .await;
    }

    let b_res: Value = client
        .get(format!("{origin}/api/memory/bounce"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("get bounce")
        .json()
        .await
        .expect("bounce json");
    assert!(b_res["bounce"]["threshold_percent"].as_u64().is_some());

    server_task.abort();
}
