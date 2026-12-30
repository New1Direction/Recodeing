//! Real loopback HTTP end-to-end verification of `Dashboard` Walk Away routes, auth enforcement,
//! UI asset serving, fuse halt + resume, and retina PNG Proof Card export.

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use std::process::Command;
use std::time::{Duration, Instant};

fn init_test_git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "Test Dev"]);
    run_git(&["config", "user.email", "dev@recodeing.test"]);
    std::fs::write(dir.path().join("README.md"), "# HTTP Gate Repo\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "Initial commit"]);
    dir
}

async fn start_dashboard(
    repo: &tempfile::TempDir,
    executable: std::path::PathBuf,
) -> (String, String, tokio::task::JoinHandle<()>) {
    let config = DashboardConfig {
        executable,
        project: repo.path().to_path_buf(),
        child_args: Vec::new(),
        intro: SessionIntro {
            mode: "demo".to_string(),
            provider: Some("fixture".to_string()),
            model: Some("fixture-http".to_string()),
            gate: "ask".to_string(),
            booth: "off".to_string(),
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
    // Walk Away is a labs feature, so this run turns labs on. What the dashboard notes stays beside the
    // project, not in the folders of whoever runs the test.
    let labs_on = CloudBindOptions {
        labs: Some(true),
        recode_home: Some(repo.path().join(".git/recode-home")),
        ..CloudBindOptions::from_env()
    };
    let dashboard = Dashboard::bind_with_cloud(config, labs_on)
        .await
        .expect("bind dashboard");

    let url = dashboard.url();
    let (origin, token) = url.split_once("/#").expect("origin and token");
    let origin = origin.to_string();
    let token = token.to_string();

    let server_task = tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });

    (origin, token, server_task)
}

#[tokio::test]
async fn gate_http_dashboard_end_to_end_api_and_png_export() {
    let repo = init_test_git_repo();
    let (origin, token, server_task) = start_dashboard(&repo, "/usr/bin/true".into()).await;
    let client = reqwest::Client::new();

    // 1. Unauthenticated request must fail closed (401).
    let unauth = client
        .get(format!("{origin}/api/walkaway/runs"))
        .send()
        .await
        .expect("unauth get");
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 2. Static UI assets load cleanly.
    let js = client
        .get(format!("{origin}/walkaway.js"))
        .send()
        .await
        .expect("walkaway.js");
    assert_eq!(js.status(), reqwest::StatusCode::OK);
    assert!(js.text().await.expect("js text").contains("RecodeWalkAway"));

    // 3. Provider auto-detection endpoint responds with 3 local CLI entries.
    let detect = client
        .get(format!("{origin}/api/providers/detect"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("detect");
    assert_eq!(detect.status(), reqwest::StatusCode::OK);
    let detect_json: serde_json::Value = detect.json().await.expect("detect json");
    assert_eq!(detect_json["providers"].as_array().map(Vec::len), Some(3));

    // 4. Launch a runaway fixture over HTTP -> trips at $0.10 -> resume to $0.25 -> download PNG!
    let launch_resp = client
        .post(format!("{origin}/api/walkaway/launch"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Origin", &origin)
        .json(&serde_json::json!({
            "prompt": "HTTP end-to-end fuse test",
            "spend_cap_micro_usd": 100000,
            "egress_profile": "offline",
            "provider": "fixture",
            "model": "fixture-http",
            "fixture": {
                "scenario": "runaway_loop",
                "total_steps": 4,
                "step_cost_micro_usd": 30000,
                "step_delay_ms": 5
            }
        }))
        .send()
        .await
        .expect("launch post");
    assert_eq!(launch_resp.status(), reqwest::StatusCode::CREATED);
    let launch_json: serde_json::Value = launch_resp.json().await.expect("launch json");
    let run_id = launch_json["runs"][0]["id"]
        .as_str()
        .expect("run id")
        .to_string();

    // Poll until FUSE_BLOWN over HTTP.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let detail: serde_json::Value = client
            .get(format!("{origin}/api/walkaway/runs/{run_id}"))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .expect("get run")
            .json()
            .await
            .expect("run json");
        if detail["run"]["state"] == "FUSE_BLOWN" {
            assert_eq!(detail["run"]["fuse"]["spent_micro_usd"], 90000);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for HTTP FUSE_BLOWN"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Resume via HTTP with new cap $0.25.
    let resume_resp = client
        .post(format!("{origin}/api/walkaway/runs/{run_id}/resume"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Origin", &origin)
        .json(&serde_json::json!({ "new_cap_usd": 0.25 }))
        .send()
        .await
        .expect("resume post");
    assert_eq!(resume_resp.status(), reqwest::StatusCode::OK);

    // Poll until COMPLETED.
    let deadline2 = Instant::now() + Duration::from_secs(10);
    loop {
        let detail: serde_json::Value = client
            .get(format!("{origin}/api/walkaway/runs/{run_id}"))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .expect("get run")
            .json()
            .await
            .expect("run json");
        if detail["run"]["state"] == "COMPLETED" {
            assert_eq!(detail["run"]["fuse"]["spent_micro_usd"], 120000);
            break;
        }
        assert!(
            Instant::now() < deadline2,
            "timed out waiting for HTTP COMPLETED"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Download retina Proof Card PNG over HTTP and verify signature + content-type.
    let png_resp = client
        .get(format!(
            "{origin}/api/walkaway/runs/{run_id}/proof-card.png"
        ))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("get png");
    assert_eq!(png_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        png_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    let png_bytes = png_resp.bytes().await.expect("png bytes");
    assert!(png_bytes.len() > 2_000);
    assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");

    // Clean up worktree via DELETE endpoint.
    let del = client
        .delete(format!("{origin}/api/walkaway/runs/{run_id}"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Origin", &origin)
        .send()
        .await
        .expect("delete run");
    assert_eq!(del.status(), reqwest::StatusCode::OK);

    server_task.abort();
}

// The built-in driver uses the exact dashboard executable. Inject the stand-in there,
// leaving PATH resolution disabled even when an external driver is authorized.
#[cfg(unix)]
#[tokio::test]
async fn a_total_that_grows_is_not_added_up() {
    use std::os::unix::fs::PermissionsExt;
    let repo = init_test_git_repo();
    let bin = tempfile::tempdir().unwrap();
    let exe = bin.path().join("recode");
    let script = r#"#!/bin/sh
echo "$@" > "$0.args"
for total in 0.1 0.25 0.25; do echo "{\"type\":\"system\",\"subtype\":\"meter\",\"total_cost_usd\":$total}"; done
echo '{"type":"result","subtype":"success","total_cost_usd":0.25}'"#;

    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (origin, token, server) = start_dashboard(&repo, exe).await;
    let client = reqwest::Client::new();
    let launched: serde_json::Value = client
        .post(format!("{origin}/api/walkaway/launch"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&serde_json::json!({"prompt":"Set the answer","model":"a","spend_cap_usd":2.5}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = launched["runs"][0]["id"].as_str().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let detail: serde_json::Value = client
            .get(format!("{origin}/api/walkaway/runs/{id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let run = &detail["run"];
        assert_ne!(run["state"], "FAILED", "{run}");
        if run["state"] == "COMPLETED" {
            assert_eq!(run["fuse"]["spent_micro_usd"], 250_000);
            break;
        }
        assert!(Instant::now() < deadline, "{run}");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let given = std::fs::read_to_string(bin.path().join("recode.args")).unwrap();
    assert!(given.contains("--max-cost 2.500000"), "{given}");
    assert!(
        given.contains("--booth required --booth-network deny --no-push --no-secret-reads")
            && !given.contains("--gate free")
            && !given.contains("--full-auto"),
        "{given}"
    );
    server.abort();
}
