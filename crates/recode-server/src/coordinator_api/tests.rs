//! Integration tests for Coordinator Board, Unified Human Inbox, Inline Diff Comments, and Send-Back.

use crate::tests::{spawn_test_server, temp_dirs, test_state};
use crate::worktree_api::WorktreeThread;
use crate::worktree_api::store::WorktreeStore;
use recode_press::plugin::PLUGIN_SCHEMA;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

async fn start() -> (
    tempfile::TempDir,
    String,
    String,
    String,
    tokio::task::JoinHandle<()>,
) {
    let tmp = tempfile::tempdir().unwrap();
    let mut st = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    st.dirs_override = Some(temp_dirs(&tmp.path().join("recode-home")));
    let project = st.current_project().to_string_lossy().into_owned();
    let (base, token, server) = spawn_test_server(st).await;
    (tmp, project, base, token, server)
}

async fn api(
    base: &str,
    token: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut req = client
        .request(method.clone(), format!("{base}{path}"))
        .bearer_auth(token);
    if method != reqwest::Method::GET {
        req = req.header("Origin", base);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send().await.unwrap();
    let status = resp.status();
    let val = resp.json::<Value>().await.unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn coordinator_board_hydrates_worktrees_aggregates_inbox_and_sends_back_comments() {
    let (tmp, project, base, token, server) = start().await;
    let data_dir = tmp.path().join("recode-home").join("data");

    // Seed a persisted worktree thread directly into SQLite (simulating restart hydration).
    let store = WorktreeStore::open(&data_dir).unwrap();
    let seeded: WorktreeThread = serde_json::from_value(json!({
        "id": "thr-seed1",
        "title": "Refactor auth middleware",
        "prompt": "Refactor auth",
        "branch": "recode/auth-1",
        "worktree_path": tmp.path().display().to_string(),
        "isolated_worktree": true,
        "status": "verified_ready",
        "model": "mock",
        "mode": "smart",
        "strategy": "single",
        "verify_command": null,
        "verify_status": "passed",
        "verify_output": "",
        "review_status": "clean",
        "review_findings": [],
        "attempts": [],
        "human_verdict": null,
        "preference_pairs_recorded": 0,
        "base_commit": null,
        "created_at_ms": 1000,
        "updated_at_ms": 2000,
        "diff_added": 25,
        "diff_removed": 4,
        "diff_files": 2,
        "output_tail": "",
        "error": null,
        "access_note": null
    }))
    .unwrap();
    store.save_thread_for_project(&project, &seeded).unwrap();
    // Seed a thread belonging to a different project to verify cross-project isolation.
    let mut foreign = seeded.clone();
    foreign.id = "thr-other-proj".to_owned();
    store
        .save_thread_for_project("/other/unrelated/project", &foreign)
        .unwrap();

    // Install a plugin with unapproved capability so it shows in the unified Inbox too.
    let plugin_src = tmp.path().join("plug");
    std::fs::create_dir_all(&plugin_src).unwrap();
    std::fs::write(
        plugin_src.join("plugin.json"),
        serde_json::to_vec(&json!({
            "schema": PLUGIN_SCHEMA,
            "id": "inbox.demo",
            "version": "1.0.0",
            "title": "Inbox Demo",
            "capabilities": ["storage"]
        }))
        .unwrap(),
    )
    .unwrap();
    let (st, _) = api(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/install",
        Some(json!({ "dir": plugin_src.display().to_string(), "enable": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Add an inline @file:line comment on thr-seed1.
    let (st, cmt) = api(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/changes/comments",
        Some(json!({
            "target_id": "thr-seed1",
            "file_path": "src/auth.rs",
            "line_num": 88,
            "body": "Use constant-time comparison here."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cmt}");
    let cmt_id = cmt["comment"]["id"].as_str().unwrap().to_owned();

    // Board should show BOTH the hydrated worktree in ready_review AND the plugin in needs_human.
    let (st, board) = api(
        &base,
        &token,
        reqwest::Method::GET,
        "/api/coordinator/board",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{board}");
    let cards = board["cards"].as_array().unwrap();
    assert!(
        cards
            .iter()
            .any(|c| c["id"] == "worktree:thr-seed1" && c["lane"] == "ready_review")
    );
    assert!(!cards.iter().any(|c| c["id"] == "worktree:thr-other-proj"));
    assert!(board["inbox"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(
        cards
            .iter()
            .any(|c| c["id"] == "plugin:inbox.demo" && c["lane"] == "needs_human")
    );

    // Unified Inbox should include the worktree review, the diff comment, AND the plugin grant.
    let (st, inbox) = api(&base, &token, reqwest::Method::GET, "/api/inbox", None).await;
    assert_eq!(st, StatusCode::OK);
    let items = inbox["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["id"] == "worktree_review:thr-seed1"));
    assert!(items.iter().any(|i| i["id"] == "plugin_grants:inbox.demo"));
    assert!(
        items
            .iter()
            .any(|i| i["id"] == format!("diff_comment:{cmt_id}"))
    );

    // Dry-run send-back formats exact @file:line feedback prompt.
    let (st, sb) = api(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/threads/thr-seed1/send-back",
        Some(json!({ "dry_run": true, "note": "Keep tests green" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sb}");
    let prompt = sb["prompt"].as_str().unwrap();
    assert!(prompt.contains("@src/auth.rs:88"), "{prompt}");
    assert!(
        prompt.contains("Use constant-time comparison here."),
        "{prompt}"
    );

    // Resolving the plugin_grants inbox item approves the plugin and clears it from Inbox.
    let (st, res) = api(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/inbox/plugin_grants:inbox.demo/resolve",
        Some(json!({ "action": "approve" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    let (_, inbox2) = api(&base, &token, reqwest::Method::GET, "/api/inbox", None).await;
    assert!(
        !inbox2["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "plugin_grants:inbox.demo")
    );

    server.abort();
}
