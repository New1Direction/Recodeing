//! Workspaces, Dogu, learned rules and the arena.

use super::{spawn_test_server, test_state};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn api_workspaces_dogu_learn_and_arena_enforce_auth() {
    let dir = tempfile::tempdir().unwrap();
    let proj_a = dir.path().join("proj-a");
    let proj_b = dir.path().join("proj-b");
    std::fs::create_dir(&proj_a).unwrap();
    std::fs::create_dir(&proj_b).unwrap();
    std::fs::write(proj_b.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();

    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(proj_a.clone());
    state.dirs_override = Some(recode_core::paths::Dirs {
        home: dir.path().to_path_buf(),
        config: dir.path().join("config"),
        data: dir.path().join("data"),
        cache: dir.path().join("cache"),
    });
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Auth gate
    assert_eq!(
        client
            .get(format!("{base}/api/workspaces"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    // Switch workspace to proj-b
    let sw = client
        .post(format!("{base}/api/workspaces/switch"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": proj_b.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(sw.status(), StatusCode::OK);
    let sw_json: Value = sw.json().await.unwrap();
    assert_eq!(sw_json["current_name"], "proj-b");
    assert!(sw_json["recent"].as_array().unwrap().len() >= 2);

    // Disabling dogu MCP returns cleanly even if binary not present
    let dg_off = client
        .post(format!("{base}/api/dogu/toggle"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(dg_off.status(), StatusCode::OK);

    // Learn suggestions reflect Cargo.toml in proj-b, and apply writes .recode/rules.md
    let sug = client
        .get(format!("{base}/api/learn/suggestions"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(sug.status(), StatusCode::OK);
    let sjson: Value = sug.json().await.unwrap();
    assert!(
        sjson["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "rust-clippy-check")
    );

    let app = client
        .post(format!("{base}/api/learn/apply"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "rules": ["- Always run cargo check --quiet before finishing."] }))
        .send()
        .await
        .unwrap();
    assert_eq!(app.status(), StatusCode::OK);
    let written = std::fs::read_to_string(proj_b.join(".recode/rules.md")).unwrap();
    assert!(written.contains("cargo check --quiet"));

    // Arena preview in demo mode returns side-by-side comparison preview
    let arena = client
        .post(format!("{base}/api/arena/run"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({
            "task": "Refactor auth module",
            "verify_command": "cargo test --quiet",
            "mix_a": { "provider": "openrouter", "model": "fable-5.2", "subagent_model": "gpt-6.2" },
            "mix_b": { "provider": "anthropic", "model": "claude-sonnet-5-5" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(arena.status(), StatusCode::OK);
    let ajson: Value = arena.json().await.unwrap();
    assert_eq!(ajson["mode"], "preview");
    assert!(
        ajson["arm_a"]["label"]
            .as_str()
            .unwrap()
            .contains("fable-5.2")
    );
    assert!(
        ajson["arm_b"]["label"]
            .as_str()
            .unwrap()
            .contains("claude-sonnet-5-5")
    );

    server.abort();
}
