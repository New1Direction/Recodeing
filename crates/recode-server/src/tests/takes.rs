//! Listing and reading stored takes.

use super::{spawn_test_server, test_state};
use axum::http::StatusCode;
use recode_core::{Gain, Message, ModelRef};
use recode_store::{NewTake, Store};
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn api_takes_empty_does_not_create_db_and_returns_404_on_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("data/recode.db");
    let state = Arc::try_unwrap(test_state("live", Some(db_path.clone())))
        .ok()
        .unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Missing auth -> 403
    let unauth = client
        .get(format!("{base}/api/takes"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    // Authorized GET /api/takes returns empty without creating DB file
    let resp = client
        .get(format!("{base}/api/takes"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["takes"], json!([]));
    assert!(!db_path.exists());

    // Nonexistent take returns 404
    let missing = client
        .post(format!(
            "{base}/api/takes/00000000-0000-0000-0000-000000000000/resume"
        ))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    server.abort();
}

#[tokio::test]
async fn api_takes_lists_and_reads_stored_project_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let project = project.canonicalize().unwrap();
    let db_path = tmp.path().join("data/recode.db");
    {
        let store = Store::open(&db_path).unwrap();
        let model = ModelRef::new("anthropic", "claude-sonnet-5-5");
        let take = store
            .create_take(&NewTake::new(
                project.to_string_lossy().as_ref(),
                project.to_string_lossy().as_ref(),
                Gain::Warm,
                model,
            ))
            .unwrap();
        store
            .append_message(&take.id, &Message::user("Persistent prompt hello"))
            .unwrap();
        store
            .append_message(
                &take.id,
                &Message::assistant(vec![recode_core::Block::text("Stored reply ok")]),
            )
            .unwrap();
    }
    let mut state = Arc::try_unwrap(test_state("live", Some(db_path)))
        .ok()
        .unwrap();
    state.project_dir = std::sync::RwLock::new(project);
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("{base}/api/takes"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let parsed: Value = resp.json().await.unwrap();
    let takes = parsed["takes"].as_array().unwrap();
    assert_eq!(takes.len(), 1);
    assert!(
        takes[0]["title"]
            .as_str()
            .unwrap()
            .contains("Persistent prompt hello")
    );
    let take_id = takes[0]["id"].as_str().unwrap();

    let detail = client
        .get(format!("{base}/api/takes/{take_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(detail.status(), StatusCode::OK);
    let dparsed: Value = detail.json().await.unwrap();
    assert!(dparsed.to_string().contains("Stored reply ok"));

    server.abort();
}
