//! The Climb panel.

use super::{spawn_test_server, test_state};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn climb_shows_the_last_report_and_saves_a_target_only_from_the_page() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path();
    let write = |relative: &str, text: &str, hours_ago: u64| {
        let path = project.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(hours_ago * 3600);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    write(
        ".agents/uphill/uphill.yaml",
        "footprint:\n  run: true\n  first-load: {}\n",
        3,
    );
    let baseline = ".agents/uphill/uphill.baseline.yaml";
    write(
        baseline,
        "footprint:\n  first-load: { baseline: 968741B, target: 150kB }\n",
        2,
    );
    write(
        ".uphill/report.json",
        "{\"version\":1,\"score\":50,\"categories\":[]}",
        1,
    );
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(project.to_path_buf());
    let (base, token, _server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    let status = || {
        client
            .get(format!("{base}/api/uphill"))
            .bearer_auth(&token)
            .send()
    };
    let post = |path: &str, body: Value| {
        client
            .post(format!("{base}{path}"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&body)
            .send()
    };

    let shown: Value = status().await.unwrap().json().await.unwrap();
    assert_eq!(shown["setup"]["config"], ".agents/uphill/uphill.yaml");
    assert_eq!(shown["setup"]["editable"], true);
    assert_eq!(shown["report"]["score"], 50);
    assert_eq!(shown["stale"], false);
    assert_eq!(shown["run"]["phase"], "idle");

    let target = json!({ "category": "footprint", "metric": "first-load", "kind": "size",
        "value": "120 kB", "expected": 150_000 });
    let saved = post("/api/uphill/target", target.clone()).await.unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(project.join(baseline)).unwrap(),
        "footprint:\n  first-load: { baseline: 968741B, target: 120kB }\n"
    );
    // The report predates the new target, so the page says to run Uphill again.
    let shown: Value = status().await.unwrap().json().await.unwrap();
    assert_eq!(shown["stale"], true);

    // The same save again expects a target the file no longer has: refused.
    let stale = post("/api/uphill/target", target.clone()).await.unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let body: Value = stale.json().await.unwrap();
    assert_eq!(body["error"], "uphill_target_changed");

    // A wrong unit, a bad category name and a stop with nothing running are coded errors.
    let unit = post(
        "/api/uphill/target",
        json!({ "category": "footprint",
        "metric": "first-load", "kind": "size", "value": "5ms", "expected": 120_000 }),
    );
    let body: Value = unit.await.unwrap().json().await.unwrap();
    assert_eq!(body["error"], "uphill_target_unit");
    let run = post("/api/uphill/run", json!({ "category": "rm -rf" }))
        .await
        .unwrap();
    assert_eq!(run.status(), StatusCode::BAD_REQUEST);
    let stop = post("/api/uphill/stop", json!({})).await.unwrap();
    assert_eq!(stop.status(), StatusCode::CONFLICT);

    // Without the page's origin or token, nothing runs and nothing is saved.
    let no_origin = client
        .post(format!("{base}/api/uphill/target"))
        .bearer_auth(&token)
        .json(&target)
        .send()
        .await
        .unwrap();
    assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);
    let anonymous = client
        .get(format!("{base}/api/uphill"))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::FORBIDDEN);
    assert!(
        std::fs::read_to_string(project.join(baseline))
            .unwrap()
            .contains("target: 120kB")
    );
}
