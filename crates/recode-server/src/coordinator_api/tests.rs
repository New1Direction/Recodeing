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

/// What the Board shows of the background runs of `project`: for each run its column and its words, and what waits.
#[cfg(feature = "labs")]
async fn background_runs_on_the_board(project: &str) -> (Vec<[String; 4]>, Vec<[String; 3]>) {
    let tmp = tempfile::tempdir().unwrap();
    let data = temp_dirs(&tmp.path().join("recode-home")).data;
    std::fs::create_dir_all(&data).unwrap();
    let saved = recode_store::Store::open(data.join("walkaway.db")).unwrap();
    for (id, state, error, at) in [
        ("spent", "FUSE_BLOWN", None, 4),
        ("done", "COMPLETED", None, 3),
        ("broke", "FAILED", Some("The model did not answer."), 2),
        ("stopped", "CANCELLED", None, 1),
    ] {
        let run = json!({
            "id": id, "project_root": project, "title": format!("Task {id}"), "prompt": "Do it",
            "provider": "mock", "model": "mock-1", "branch": format!("recode/{id}"),
            "worktree_path": tmp.path().display().to_string(), "isolated_worktree": true, "state": state,
            "spend_cap_micro_usd": 2_000_000, "spent_micro_usd": 120_000, "in_flight_estimate_micro_usd": 0,
            "egress_profile": "offline", "egress_allowlist": [], "egress_allowed": 0, "egress_blocked": 0,
            "gate_blocked": 0, "error_message": error, "archived": false, "created_ms": at, "updated_ms": at,
        });
        saved
            .upsert_walkaway_run(&serde_json::from_value(run).unwrap())
            .unwrap();
    }
    drop(saved);
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.labs = crate::labs::Kept::new(Some(data), std::path::Path::new("recode"), Arc::default());
    crate::labs::open_saved_runs(&state);
    let (cards, inbox) = super::collect_board_and_inbox(&state).await;
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    (
        cards
            .iter()
            .map(|one| ["item_id", "lane", "title", "subtitle"].map(|key| text(&one[key])))
            .collect(),
        inbox
            .iter()
            .map(|one| ["target_id", "title", "detail"].map(|key| text(&one[key])))
            .collect(),
    )
}

/// One that waited for the person was listed under "Stopped", and so was one that was ready.
#[cfg(feature = "labs")]
#[tokio::test]
async fn a_background_run_is_in_the_column_of_its_state() {
    let (cards, inbox) = background_runs_on_the_board("/tmp/project").await;
    let seen: Vec<[&str; 4]> = cards
        .iter()
        .map(|one| one.each_ref().map(String::as_str))
        .collect();
    assert_eq!(
        seen,
        [
            [
                "spent",
                "needs_human",
                "Task spent",
                "It reached its spend limit of $2.00"
            ],
            ["done", "ready_review", "Task done", "mock-1, $0.12"],
            [
                "broke",
                "rejected",
                "Task broke",
                "The model did not answer."
            ],
            ["stopped", "rejected", "Task stopped", "You stopped it"],
        ]
    );
    assert_eq!(
        inbox,
        [["spent", "Task spent", "It reached its spend limit of $2.00"].map(str::to_owned)]
    );
}

#[cfg(feature = "labs")]
#[tokio::test]
async fn the_board_is_about_the_open_folder() {
    let (cards, inbox) = background_runs_on_the_board("/tmp/another-project").await;
    assert_eq!((cards.len(), inbox.len()), (0, 0), "{cards:?}");
}

/// Names of states and of parts of the program say nothing to the person who has to decide.
#[tokio::test]
async fn what_waits_is_said_in_plain_words() {
    assert_eq!(super::what_changed(25, 4, 2), "2 files, +25 -4");
    assert_eq!(super::what_changed(1, 0, 1), "1 file, +1 -0");
    assert_eq!(super::what_changed(0, 0, 0), "Nothing is changed");
    assert_eq!(super::how_tests_went("passed"), "the tests pass");
    assert_eq!(super::how_tests_went("failed"), "the tests fail");
    assert_eq!(super::how_tests_went("skipped"), "no tests ran");
    let wants = ["storage", "network:api.example.com"].map(str::to_owned);
    assert_eq!(
        super::what_it_wants(&wants),
        "It wants to keep its own notes and data, and to reach api.example.com on the internet"
    );
}
