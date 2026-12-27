//! The features that were added to match other agents, each through its whole route.

use super::{spawn_test_server, temp_dirs, test_state};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn amp_parity_endpoints_enforce_auth_and_work_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join("lib.rs"),
        "pub fn helper_magic() -> i32 { 42 }\n",
    )
    .unwrap();
    std::fs::write(project.join("README.md"), "# Demo Project\n").unwrap();

    let _ = std::process::Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(&project)
        .status();
    let _ = std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(&project)
        .status();
    let _ = std::process::Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(&project)
        .status();
    let _ = std::process::Command::new("git")
        .args(["add", "-A"])
        .current_dir(&project)
        .status();
    let _ = std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(&project)
        .status();

    std::fs::write(
        project.join("lib.rs"),
        "pub fn helper_magic() -> i32 { Some(42).unwrap() }\n",
    )
    .unwrap();

    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(project.clone());
    // The starter script below is trusted when it is created: keep that out of the real home.
    state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
    let (base, token, server) = spawn_test_server(state).await;

    let client = reqwest::Client::new();

    // Auth gate check
    assert_eq!(
        client
            .post(format!("{base}/api/agents/oracle"))
            .header("Origin", &base)
            .json(&json!({ "question": "audit" }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    // Oracle read-only scan
    let ora = client
        .post(format!("{base}/api/agents/oracle"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "question": "Where is helper_magic defined?" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ora.status(), StatusCode::OK);
    let ojson: Value = ora.json().await.unwrap();
    assert_eq!(ojson["ok"], true);
    assert_eq!(ojson["mode"], "read-only");

    // Librarian snippet & manifest retrieval
    let lib = client
        .post(format!("{base}/api/agents/librarian"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "query": "helper_magic" }))
        .send()
        .await
        .unwrap();
    assert_eq!(lib.status(), StatusCode::OK);
    let ljson: Value = lib.json().await.unwrap();
    assert_eq!(ljson["ok"], true);
    assert!(!ljson["matches"].as_array().unwrap().is_empty());

    // Toolbox starters & execution
    for kind in ["agents_md", "glob_rule", "toolbox_script"] {
        let st = client
            .post(format!("{base}/api/toolbox/create-starter"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&json!({ "kind": kind }))
            .send()
            .await
            .unwrap();
        assert_eq!(st.status(), StatusCode::OK);
    }
    let tb = client
        .get(format!("{base}/api/toolbox"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(tb.status(), StatusCode::OK);
    let tjson: Value = tb.json().await.unwrap();
    assert!(tjson["instructions"].as_array().unwrap().len() >= 2);
    assert!(!tjson["tools"].as_array().unwrap().is_empty());
    assert_eq!(
        tjson["tools"][0]["trusted"], true,
        "the starter the person created is theirs: {tjson}"
    );

    let trun = client
        .post(format!("{base}/api/toolbox/run"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "name": "project-info.sh", "args": {} }))
        .send()
        .await
        .unwrap();
    assert_eq!(trun.status(), StatusCode::OK);
    let trun_json: Value = trun.json().await.unwrap();
    assert_eq!(trun_json["ok"], true);

    // Changes AI diff review flags .unwrap() in non-test file
    let rev = client
        .post(format!("{base}/api/changes/review"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), StatusCode::OK);
    let rjson: Value = rev.json().await.unwrap();
    assert_eq!(rjson["ok"], true);
    assert!(!rjson["findings"].as_array().unwrap().is_empty());

    // Rush / Smart / Deep mode + effort dial in demo mode
    let sw = client
        .post(format!("{base}/api/orchestrator"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "orchestrator": "deep", "effort": "high" }))
        .send()
        .await
        .unwrap();
    assert_eq!(sw.status(), StatusCode::OK);
    let sjson: Value = sw.json().await.unwrap();
    assert_eq!(sjson["orchestrator"], "deep");
    assert_eq!(sjson["effort"], "high");

    // Fork thread endpoint
    let fk = client
        .post(format!("{base}/api/takes/fork"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "title": "Spike branch", "messages": [{ "role": "user", "text": "Analyze lib.rs" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(fk.status(), StatusCode::OK);
    let fjson: Value = fk.json().await.unwrap();
    assert_eq!(fjson["ok"], true);
    assert_eq!(fjson["forked_messages"], 1);

    server.abort();
}

#[tokio::test]
async fn claude_codex_leapfrog_endpoints_enforce_auth_and_work() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().to_path_buf();
    std::fs::write(project.join("README.md"), "# Demo Project\n").unwrap();

    let mut state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    state.config.project = project.clone();
    state.project_dir = std::sync::RwLock::new(project.clone());
    state.dirs_override = Some(temp_dirs(&temp.path().join("recode-home")));
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Auth gate on new endpoints
    for path in [
        "/api/shell/exec",
        "/api/attachments",
        "/api/threads",
        "/api/gate/config",
        "/api/automations",
    ] {
        let status = client
            .post(format!("{base}{path}"))
            .header("Origin", &base)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    // Inline shell execution
    let sh = client
        .post(format!("{base}/api/shell/exec"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "command": "echo magic_shell_ok", "confirmed": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(sh.status(), StatusCode::OK);
    let sh_json: Value = sh.json().await.unwrap();
    assert_eq!(sh_json["ok"], true);
    assert!(
        sh_json["stdout"]
            .as_str()
            .unwrap()
            .contains("magic_shell_ok")
    );

    // Destructive shell blocked in Guarded (ask) mode
    let blocked = client
        .post(format!("{base}/api/shell/exec"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "command": "rm -rf /tmp-fake && rm -rf /", "confirmed": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);

    // Multimodal PNG image attachment (1x1 transparent PNG)
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
    let att = client
        .post(format!("{base}/api/attachments"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({
            "name": "shot.png",
            "mime": "image/png",
            "data_base64": png_b64,
            "width": 1,
            "height": 1
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(att.status(), StatusCode::OK);
    let att_json: Value = att.json().await.unwrap();
    assert_eq!(att_json["ok"], true);
    let rel_att = att_json["relative_path"].as_str().unwrap();
    assert!(project.join(rel_att).is_file());

    // The page reads the image back to show it in the message; only with the token.
    let att_name = rel_att.rsplit('/').next().unwrap();
    let shown = client
        .get(format!("{base}/api/attachments/{att_name}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(shown.status(), StatusCode::OK);
    assert_eq!(shown.headers()["content-type"], "image/png");
    assert_eq!(
        shown.bytes().await.unwrap().as_ref(),
        std::fs::read(project.join(rel_att)).unwrap()
    );
    let anonymous = client
        .get(format!("{base}/api/attachments/{att_name}"))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::FORBIDDEN);
    let escape = client
        .get(format!("{base}/api/attachments/..%2FREADME.md"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert!(escape.status().is_client_error());

    // Gate hooks & rules round-trip
    let gate_post = client
        .post(format!("{base}/api/gate/config"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({
            "hooks": [{ "event": "Stop", "command": "echo done", "timeout_ms": 5000 }],
            "rules": [{ "tool": "execute_command", "action": "allow", "matches": { "command": "cargo test*" } }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(gate_post.status(), StatusCode::OK);
    let gate_get = client
        .get(format!("{base}/api/gate/config"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(gate_get.status(), StatusCode::OK);
    let gjson: Value = gate_get.json().await.unwrap();
    assert_eq!(gjson["hooks"].as_array().unwrap().len(), 1);
    assert_eq!(gjson["rules"].as_array().unwrap().len(), 1);

    // Worktree thread spawn + list + cancel/delete
    let thr = client
        .post(format!("{base}/api/threads"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "prompt": "Audit README", "isolated_worktree": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(thr.status(), StatusCode::OK);
    let thr_json: Value = thr.json().await.unwrap();
    let tid = thr_json["thread"]["id"].as_str().unwrap().to_string();
    let list_thr = client
        .get(format!("{base}/api/threads"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(list_thr.status(), StatusCode::OK);
    assert!(
        !list_thr.json::<Value>().await.unwrap()["threads"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let diff_thr = client
        .get(format!("{base}/api/threads/{tid}/diff"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(diff_thr.status(), StatusCode::OK);
    assert_eq!(diff_thr.json::<Value>().await.unwrap()["ok"], true);
    let del_thr = client
        .delete(format!("{base}/api/threads/{tid}"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_thr.status(), StatusCode::OK);

    // Scheduled automations create + run + mark read + delete
    let auto = client
        .post(format!("{base}/api/automations"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({
            "name": "Quick health echo",
            "prompt": "Check files",
            "command": "echo auto_run_ok",
            "interval_minutes": 60
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(auto.status(), StatusCode::OK);
    let aid = auto.json::<Value>().await.unwrap()["automation"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let run = client
        .post(format!("{base}/api/automations/{aid}/run"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(run.status(), StatusCode::OK);
    let rjson: Value = run.json().await.unwrap();
    assert_eq!(rjson["run"]["status"], "ok");
    assert_eq!(rjson["run"]["unread"], true);
    let run_id = rjson["run"]["id"].as_str().unwrap().to_string();
    let rd = client
        .post(format!("{base}/api/automations/runs/{run_id}/read"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(rd.status(), StatusCode::OK);

    // PR status returns graceful JSON even outside git repo
    let pr = client
        .get(format!("{base}/api/changes/pr-status"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(pr.status(), StatusCode::OK);
    assert_eq!(pr.json::<Value>().await.unwrap()["ok"], true);

    server.abort();
}
