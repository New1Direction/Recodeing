//! Project files and their changes: reading, writing, renaming, searching, checkpoints and reverts.

use super::{spawn_test_server, temp_dirs, test_state};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn api_changes_checkpoint_revert_and_rewind_enforce_auth() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();

    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(status.status.success(), "git {:?} failed", args);
    };
    git(&["init", "-b", "main"]);
    std::fs::write(repo.join("src.txt"), "v1\n").unwrap();
    git(&["add", "src.txt"]);
    git(&["commit", "-m", "init"]);

    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(repo.clone());
    state.dirs_override = Some(temp_dirs(dir.path()));
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    // Auth gate
    assert_eq!(
        client
            .get(format!("{base}/api/changes"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    // Make an edit -> appears in GET /api/changes
    std::fs::write(repo.join("src.txt"), "v2-checkpoint\n").unwrap();
    let ch = client
        .get(format!("{base}/api/changes"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(ch.status(), StatusCode::OK);
    let cjson: Value = ch.json().await.unwrap();
    assert_eq!(cjson["is_git_repo"], true);
    assert_eq!(cjson["files"].as_array().unwrap().len(), 1);
    assert_eq!(cjson["files"][0]["path"], "src.txt");

    // Save checkpoint at v2
    let cp = client
        .post(format!("{base}/api/changes/checkpoint"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "label": "good-v2" }))
        .send()
        .await
        .unwrap();
    assert_eq!(cp.status(), StatusCode::OK);
    let cp_json: Value = cp.json().await.unwrap();
    let cp_id = cp_json["checkpoints"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Corrupt src.txt to v3 -> rewind to checkpoint -> back to v2
    std::fs::write(repo.join("src.txt"), "v3-bad\n").unwrap();
    let rw = client
        .post(format!("{base}/api/changes/rewind"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "checkpoint_id": cp_id }))
        .send()
        .await
        .unwrap();
    assert_eq!(rw.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(repo.join("src.txt")).unwrap(),
        "v2-checkpoint\n"
    );

    // Reject path traversal on revert-file
    let bad_rev = client
        .post(format!("{base}/api/changes/revert-file"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "../escape.txt", "untracked": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_rev.status(), StatusCode::BAD_REQUEST);

    // Revert src.txt cleanly back to v1, as the page showed it
    let view: Value = rw.json().await.unwrap();
    let rev = client
        .post(format!("{base}/api/changes/revert-file"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "src.txt", "shown": view["files"][0]["shown"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(repo.join("src.txt")).unwrap(),
        "v1\n"
    );

    server.abort();
}

#[tokio::test]
async fn files_api_crud_and_hunk_level_revert_work_safely() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("repo");
    std::fs::create_dir(&project).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&project)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(status.status.success(), "git {:?} failed", args);
    };
    git(&["init", "-b", "main"]);

    let initial_lines: Vec<String> = (1..=24).map(|i| format!("row_{i} = {i}")).collect();
    let sample_path = project.join("sample.py");
    std::fs::write(&sample_path, initial_lines.join("\n") + "\n").unwrap();
    git(&["add", "sample.py"]);
    git(&["commit", "-q", "-m", "init"]);

    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(project.clone());
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // List files
    let listed = client
        .get(format!("{base}/api/files"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let ljson: Value = listed.json().await.unwrap();
    assert!(
        ljson["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "sample.py")
    );

    // Reject traversal
    let bad = client
        .post(format!("{base}/api/files/read"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "../Cargo.toml" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Write two separated hunks via /api/files/write
    let mut modified = initial_lines;
    modified[1] = "row_2 = 200".to_string();
    modified[21] = "row_22 = 2200".to_string();
    let written = client
        .post(format!("{base}/api/files/write"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "sample.py", "content": modified.join("\n") + "\n" }))
        .send()
        .await
        .unwrap();
    assert_eq!(written.status(), StatusCode::OK);

    // Inspect hunks via GET /api/changes
    let ch_res = client
        .get(format!("{base}/api/changes"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(ch_res.status(), StatusCode::OK);
    let ch_json: Value = ch_res.json().await.unwrap();
    let sample = ch_json["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "sample.py")
        .unwrap();
    assert_eq!(sample["hunks"].as_array().unwrap().len(), 2);

    // Revert only hunk 0
    let rev_res = client
        .post(format!("{base}/api/changes/revert-hunk"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "sample.py", "hunk_index": 0, "shown": sample["shown"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(rev_res.status(), StatusCode::OK);
    let rev_json: Value = rev_res.json().await.unwrap();
    let sample_after = rev_json["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "sample.py")
        .unwrap();
    assert_eq!(sample_after["hunks"].as_array().unwrap().len(), 1);

    let read_back = client
        .post(format!("{base}/api/files/read"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "sample.py" }))
        .send()
        .await
        .unwrap();
    let rjson: Value = read_back.json().await.unwrap();
    let body = rjson["content"].as_str().unwrap();
    assert!(body.contains("row_2 = 2\n"));
    assert!(body.contains("row_22 = 2200\n"));

    // Create & delete nested file
    let created = client
        .post(format!("{base}/api/files/write"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "nested/tmp.txt", "content": "hi\n" }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let deleted = client
        .post(format!("{base}/api/files/delete"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "path": "nested/tmp.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);

    // Configure git identity locally in temp repo and commit changes cleanly
    let _ = std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(&project)
        .status();
    let _ = std::process::Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(&project)
        .status();
    std::fs::write(project.join("committed.txt"), "v1\n").unwrap();
    let c_ok = client
        .post(format!("{base}/api/changes/commit"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "message": "Commit sample changes" }))
        .send()
        .await
        .unwrap();
    assert_eq!(c_ok.status(), StatusCode::OK);
    let cjson: Value = c_ok.json().await.unwrap();
    assert_eq!(cjson["committed"], true);
    assert_eq!(cjson["branch"], "main");
    assert!(!cjson["commit_sha"].as_str().unwrap_or("").is_empty());
    assert!(cjson["files"].as_array().unwrap().is_empty());

    server.abort();
}

#[tokio::test]
async fn files_api_rename_and_search_work_safely() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("repo");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project.join("alpha.py"),
        "def greet():\n    return 'HelloWorld'\n",
    )
    .unwrap();
    std::fs::write(project.join("beta.md"), "# Heading\nhelloworld in docs\n").unwrap();
    std::fs::write(project.join("existing.txt"), "keep\n").unwrap();

    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(project.clone());
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Case-insensitive search finds both files
    let s1: Value = client
        .post(format!("{base}/api/files/search"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "query": "helloworld", "case_sensitive": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s1["matches"].as_array().unwrap().len(), 2);

    // Case-sensitive search narrows to exact match in alpha.py line 2
    let s2: Value = client
        .post(format!("{base}/api/files/search"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "query": "HelloWorld", "case_sensitive": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s2["matches"].as_array().unwrap().len(), 1);
    assert_eq!(s2["matches"][0]["path"], "alpha.py");
    assert_eq!(s2["matches"][0]["line"], 2);

    // Rename moves alpha.py into nested dir cleanly
    let ren = client
        .post(format!("{base}/api/files/rename"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "from": "alpha.py", "to": "src/greet.py" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ren.status(), StatusCode::OK);
    assert!(!project.join("alpha.py").exists());
    assert!(project.join("src/greet.py").exists());

    // Reject overwriting existing file or escaping root
    let conflict = client
        .post(format!("{base}/api/files/rename"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "from": "src/greet.py", "to": "existing.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::BAD_REQUEST);

    let escape = client
        .post(format!("{base}/api/files/rename"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "from": "src/greet.py", "to": "../outside.py" }))
        .send()
        .await
        .unwrap();
    assert_eq!(escape.status(), StatusCode::BAD_REQUEST);

    server.abort();
}
