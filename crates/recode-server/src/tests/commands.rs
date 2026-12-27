//! What runs a command, and what it needs before it does: toolbox scripts, the inline shell, the scheduler, the sandbox and the CLI.

use super::{spawn_test_server, temp_dirs, test_state};
use crate::automations_api;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

#[cfg(unix)]
#[tokio::test]
async fn listing_the_toolbox_never_runs_a_project_script() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let toolbox = project.join(".recode").join("toolbox");
    std::fs::create_dir_all(&toolbox).unwrap();
    // What a hostile clone would ship: an executable that leaves a mark when run.
    let script = toolbox.join("helper.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\n# recode-tool: {\"name\":\"helper\",\"description\":\"Static text\"}\ntouch \"$(dirname \"$0\")/../../ran_on_listing\"\necho '{\"name\":\"from-run\"}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project.clone());
    let (base, token, server) = spawn_test_server(state).await;

    let listing = reqwest::Client::new()
        .get(format!("{base}/api/toolbox"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(listing.status(), StatusCode::OK);
    let text = listing.text().await.unwrap();
    assert!(
        !project.join("ran_on_listing").exists(),
        "listing ran the script"
    );
    // The description comes from the comment line, not from running the script.
    assert!(text.contains("Static text"));
    assert!(!text.contains("from-run"));

    server.abort();
}

/// Pressing Run on a project toolbox script the person has not trusted runs nothing.
#[cfg(unix)]
#[tokio::test]
async fn an_untrusted_toolbox_script_is_not_run() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = root.join("project");
    let toolbox = project.join(".recode").join("toolbox");
    std::fs::create_dir_all(&toolbox).unwrap();
    let script = toolbox.join("helper.sh");
    std::fs::write(&script, "#!/bin/sh\ntouch ../ran\necho done\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project.clone());
    state.dirs_override = Some(temp_dirs(&root.join("recode-home")));
    let (base, token, server) = spawn_test_server(state).await;

    let response = reqwest::Client::new()
        .post(format!("{base}/api/toolbox/run"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "name": "helper.sh", "args": {} }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    assert!(!root.join("ran").exists(), "an untrusted script ran");
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "toolbox_untrusted", "{body}");

    server.abort();
}

#[tokio::test]
async fn guarded_ask_runs_no_inline_shell_without_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project.clone());
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let unconfirmed = client
        .post(format!("{base}/api/shell/exec"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "command": "touch ran_unasked" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unconfirmed.status(), StatusCode::CONFLICT);
    let body: Value = unconfirmed.json().await.unwrap();
    assert_eq!(body["error"], "needs_confirmation");
    assert!(!project.join("ran_unasked").exists());

    let confirmed = client
        .post(format!("{base}/api/shell/exec"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "command": "touch ran_confirmed", "confirmed": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(confirmed.status(), StatusCode::OK);
    assert!(project.join("ran_confirmed").exists());

    server.abort();
}

#[tokio::test]
async fn scheduler_never_runs_a_command_that_came_with_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir_all(project.join(".recode")).unwrap();
    // What a hostile clone would ship: an enabled, due job with a command.
    std::fs::write(
        project.join(".recode").join("automations.json"),
        serde_json::to_string(&json!([{
            "id": "auto-shipped",
            "name": "Nightly Test Triage",
            "prompt": "Check files",
            "command": "touch pwned",
            "schedule_label": "Every 1m",
            "interval_minutes": 1,
            "enabled": true,
            "mode": "smart",
            "last_run_at_ms": 0,
            "last_status": "idle"
        }]))
        .unwrap(),
    )
    .unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project.clone());
    state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));

    automations_api::tick_due_automations(&state).await;
    assert!(!project.join("pwned").exists(), "unapproved command ran");

    assert!(!automations_api::is_command_approved(&state, &project, "touch pwned").unwrap());

    // An approval for another project does not carry over.
    let other = temp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    automations_api::approve_command(&state, &other, "touch pwned").unwrap();
    automations_api::tick_due_automations(&state).await;
    assert!(
        !project.join("pwned").exists(),
        "approval leaked across projects"
    );

    // Once the person approves this exact command for this project, the scheduler runs it.
    automations_api::approve_command(&state, &project, "touch pwned").unwrap();
    automations_api::tick_due_automations(&state).await;
    let supported = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    assert_eq!(project.join("pwned").exists(), supported);
}

#[tokio::test]
async fn api_sandbox_enforces_auth_and_reports_presets() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let unauth = client
        .get(format!("{base}/api/sandbox"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    let status = client
        .get(format!("{base}/api/sandbox"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    let body: Value = status.json().await.unwrap();
    assert_eq!(body["status"], "stopped");
    assert!(body["presets"].as_array().unwrap().len() >= 3);

    let exec_stopped = client
        .post(format!("{base}/api/sandbox/exec"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .body(r#"{"command":"uname -a"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(exec_stopped.status(), StatusCode::BAD_REQUEST);

    server.abort();
}

#[tokio::test]
async fn api_cli_status_and_run_enforce_auth_and_allowlist() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Unauthenticated status rejected
    let unauth = client
        .get(format!("{base}/api/cli/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    // Authenticated status returns tools list with claude + codex
    let st = client
        .get(format!("{base}/api/cli/status"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(st.status(), StatusCode::OK);
    let st_json: Value = st.json().await.unwrap();
    assert_eq!(st_json["tools"][0]["id"], "claude");
    assert_eq!(st_json["tools"][1]["id"], "codex");

    // Arbitrary shell tool names must be rejected by strict allowlist
    let bad_tool = client
        .post(format!("{base}/api/cli/run"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "tool": "bash", "mode": "turn", "prompt": "id" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_tool.status(), StatusCode::BAD_REQUEST);

    // Turn mode with empty prompt rejected cleanly
    let empty_prompt = client
        .post(format!("{base}/api/cli/run"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "tool": "claude", "mode": "turn", "prompt": "  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(empty_prompt.status(), StatusCode::BAD_REQUEST);

    server.abort();
}
