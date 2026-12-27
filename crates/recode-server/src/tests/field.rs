//! Field, the dashboard's agent browser, against a stand-in for Chrome.

use super::{spawn_test_server, temp_dirs, test_state};
use crate::field_api;
use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::Arc;
use tokio::net::TcpListener;

#[tokio::test]
async fn api_field_enforces_auth_validates_urls_and_manages_memory_and_routines() {
    let tmp = tempfile::tempdir().unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
    state.dirs_override = Some(temp_dirs(&tmp.path().join("recode-home")));
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Unauthenticated status rejected
    let unauth = client
        .get(format!("{base}/api/field/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    // Unsafe schemes & metadata URLs blocked cleanly
    assert!(field_api::validate_safe_url("file:///etc/passwd").is_err());
    assert!(field_api::validate_safe_url("javascript:alert(1)").is_err());
    assert!(field_api::validate_safe_url("chrome://settings").is_err());
    assert!(field_api::validate_safe_url("http://169.254.169.254/latest/meta-data").is_err());
    assert!(field_api::validate_safe_url("http://[::ffff:169.254.169.254]/").is_err());
    assert!(field_api::validate_safe_url("http://[::ffff:a9fe:a9fe]/").is_err());
    assert!(field_api::validate_safe_url("http://2852039166/").is_err());
    assert!(field_api::validate_safe_url("http://[fd00:ec2::254]/").is_err());
    assert!(field_api::validate_safe_url("http://127.0.0.1:3000/").is_ok());

    let bad_nav = client
        .post(format!("{base}/api/field/navigate"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "url": "file:///etc/passwd" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_nav.status(), StatusCode::BAD_REQUEST);

    // Save and read memory.md
    let mem_save = client
        .post(format!("{base}/api/field/memory"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "content": "# Notes\n- Local app runs on 3000" }))
        .send()
        .await
        .unwrap();
    assert_eq!(mem_save.status(), StatusCode::OK);
    let mem_get = client
        .get(format!("{base}/api/field/memory"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let mjson: Value = mem_get.json().await.unwrap();
    assert!(mjson["content"].as_str().unwrap().contains("3000"));

    // Save, list, and delete routines
    let save_rt = client
        .post(format!("{base}/api/field/routines"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({
            "name": "Check Docs",
            "description": "Open local docs and snapshot",
            "steps": [{ "action": "navigate", "target": "http://127.0.0.1:8080/docs" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(save_rt.status(), StatusCode::OK);
    let rjson: Value = save_rt.json().await.unwrap();
    assert_eq!(rjson["routines"].as_array().unwrap().len(), 1);
    let rt_id = rjson["routines"][0]["id"].as_str().unwrap().to_string();

    let del_rt = client
        .post(format!("{base}/api/field/routines/delete"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "id": rt_id }))
        .send()
        .await
        .unwrap();
    assert_eq!(del_rt.status(), StatusCode::OK);
    let djson: Value = del_rt.json().await.unwrap();
    assert!(djson["routines"].as_array().unwrap().is_empty());

    server.abort();
}

// Field was called Aside and kept a project's notes, routines and Chrome profile in
// `.recode/aside`. Those files must still be there for Field after the rename.
#[tokio::test]
async fn api_field_moves_the_old_aside_folder_and_keeps_its_files() {
    let tmp = tempfile::tempdir().unwrap();
    let recode_dir = tmp.path().join(".recode");
    let old_dir = recode_dir.join("aside");
    std::fs::create_dir_all(old_dir.join("chrome-profile")).unwrap();
    std::fs::write(old_dir.join("memory.md"), "# Old notes").unwrap();
    std::fs::write(
        old_dir.join("routines.json"),
        r#"[{"id":"docs","name":"Docs","steps":[{"action":"navigate","target":"http://127.0.0.1:8080/"}]}]"#,
    )
    .unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let memory = client
        .get(format!("{base}/api/field/memory"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(memory.status(), StatusCode::OK);
    let memory: Value = memory.json().await.unwrap();
    assert_eq!(memory["content"], "# Old notes");
    let new_dir = recode_dir.join("field");
    assert_eq!(
        memory["path"].as_str().unwrap(),
        new_dir.join("memory.md").display().to_string()
    );
    assert!(!old_dir.exists(), "the old folder is moved, not copied");
    assert!(new_dir.join("chrome-profile").is_dir());

    let routines: Value = client
        .get(format!("{base}/api/field/routines"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(routines["routines"][0]["id"], "docs");

    // An `aside` folder that turns up later, from an older Recodeing, is left alone.
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::write(old_dir.join("memory.md"), "stale").unwrap();
    let again: Value = client
        .get(format!("{base}/api/field/memory"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(again["content"], "# Old notes");
    assert_eq!(
        std::fs::read_to_string(old_dir.join("memory.md")).unwrap(),
        "stale"
    );

    let script = client.get(format!("{base}/field.js")).send().await.unwrap();
    assert_eq!(script.status(), StatusCode::OK);
    assert!(script.text().await.unwrap().contains("RecodeField"));

    server.abort();
}

// A move that fails is reported; Field does not quietly read and write the old folder.
#[cfg(unix)]
#[tokio::test]
async fn api_field_reports_a_move_it_cannot_make() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let recode_dir = tmp.path().join(".recode");
    std::fs::create_dir_all(recode_dir.join("aside")).unwrap();
    std::fs::write(recode_dir.join("aside").join("memory.md"), "# Old notes").unwrap();
    std::fs::set_permissions(&recode_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(recode_dir.join("probe"), "").is_ok() {
        // Running as root, which ignores the mode: the move cannot be made to fail this way.
        std::fs::set_permissions(&recode_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(tmp.path().to_path_buf());
    let (base, token, server) = spawn_test_server(state).await;

    let memory = reqwest::Client::new()
        .get(format!("{base}/api/field/memory"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let status = memory.status();
    let body: Value = memory.json().await.unwrap();
    std::fs::set_permissions(&recode_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .starts_with("Could not move .recode/aside to .recode/field")
    );
    assert!(recode_dir.join("aside").join("memory.md").exists());

    server.abort();
}

#[tokio::test]
async fn api_field_cdp_discovers_and_calls_webmcp_tools_with_approval_gate() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let st: Value = client
        .get(format!("{base}/api/field/status"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    if !st["chrome_available"].as_bool().unwrap_or(false) {
        server.abort();
        return;
    }

    // Local fixture page exposing both imperative & declarative Google WebMCP tools
    let fixture_html = r#"<!doctype html>
<html>
  <head><title>WebMCP Fixture</title></head>
  <body>
    <h1>Local Test Fixture</h1>
    <form toolname="search_docs" tooldescription="Search local docs" method="get">
      <input name="query" type="text" required />
    </form>
    <script>
      if (navigator.modelContext && typeof navigator.modelContext.registerTool === "function") {
        navigator.modelContext.registerTool({
          name: "sum_numbers",
          description: "Add two numbers",
          inputSchema: {
            type: "object",
            properties: { a: { type: "number" }, b: { type: "number" } },
            required: ["a", "b"]
          },
          execute: async ({ a, b }) => ({ total: Number(a) + Number(b) })
        });
      }
    </script>
  </body>
</html>"#;
    let fixture_app = Router::new().route(
        "/",
        get(move || {
            let html = fixture_html.to_string();
            async move { axum::response::Html(html) }
        }),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let fixture_addr = listener.local_addr().unwrap();
    let fixture_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, fixture_app).await;
    });
    let fixture_url = format!("http://127.0.0.1:{}/", fixture_addr.port());

    let nav_resp = client
        .post(format!("{base}/api/field/navigate"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "url": fixture_url }))
        .send()
        .await
        .unwrap();
    assert_eq!(nav_resp.status(), StatusCode::OK);
    let nav_json: Value = nav_resp.json().await.unwrap();
    assert_eq!(nav_json["running"], true);
    assert_eq!(nav_json["title"], "WebMCP Fixture");
    assert!(
        nav_json["screenshot"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,")
    );

    let tools = nav_json["webmcp_tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "sum_numbers" && t["source"] == "imperative")
    );
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "search_docs" && t["source"] == "declarative")
    );

    // Default Ask policy blocks unapproved call and returns approval prompt
    let ask_call: Value = client
        .post(format!("{base}/api/field/webmcp/call"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "tool": "sum_numbers", "args": { "a": 19, "b": 23 } }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ask_call["ok"], false);
    assert_eq!(ask_call["requires_approval"], true);

    // Approved call executes imperative WebMCP handler inside the live Chrome tab
    let ok_call: Value = client
        .post(format!("{base}/api/field/webmcp/call"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "tool": "sum_numbers", "args": { "a": 19, "b": 23 }, "approved": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_call["ok"], true);
    assert_eq!(ok_call["result"]["output"]["total"], 42);

    // Stop browser cleanly so Chrome shuts down
    let stopped = client
        .post(format!("{base}/api/field/stop"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(stopped.status(), StatusCode::OK);

    fixture_srv.abort();
    server.abort();
}

#[tokio::test]
async fn api_field_cdp_supports_refs_fill_select_wait_extract_tabs_dialogs_and_blocker_detection() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let st: Value = client
        .get(format!("{base}/api/field/status"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    if !st["chrome_available"].as_bool().unwrap_or(false) {
        server.abort();
        return;
    }

    let main_html = r#"<!doctype html>
<html>
  <head><title>Field Pro Fixture</title></head>
  <body>
    <h1>Agent Workbench</h1>
    <input id="name-input" type="text" placeholder="Your name" />
    <select id="tier-select">
      <option value="free">Free</option>
      <option value="pro">Pro</option>
    </select>
    <button id="apply-btn" type="button">Apply Now</button>
    <button id="alert-btn" type="button">Trigger Alert</button>
    <button id="err-btn" type="button">Trigger Console Error</button>
    <div id="status-out">Idle</div>
    <div id="shadow-host"></div>
    <div id="shadow-out"></div>
    <table>
      <tr><th>ColA</th><th>ColB</th></tr>
      <tr><td>Alpha</td><td>Beta</td></tr>
    </table>
    <a href="/second">Go Second</a>
    <script>
      const host = document.getElementById("shadow-host");
      const sr = host.attachShadow({ mode: "open" });
      const sbtn = document.createElement("button");
      sbtn.id = "shadow-btn";
      sbtn.textContent = "Shadow Ping";
      sbtn.addEventListener("click", () => {
        document.getElementById("shadow-out").textContent = "ShadowClicked";
      });
      sr.appendChild(sbtn);

      document.getElementById("apply-btn").addEventListener("click", () => {
        const name = document.getElementById("name-input").value;
        const tier = document.getElementById("tier-select").value;
        setTimeout(() => {
          document.getElementById("status-out").textContent = "Applied:" + name + ":" + tier;
        }, 120);
      });
      document.getElementById("alert-btn").addEventListener("click", () => {
        alert("field-dialog-ok");
      });
      document.getElementById("err-btn").addEventListener("click", () => {
        console.error("field-test-error");
      });
    </script>
  </body>
</html>"#;
    let second_html = "<!doctype html><html><head><title>Tab Two</title></head><body><h1>Second Tab Body</h1></body></html>";
    let challenge_html = r#"<!doctype html><html><head><title>Security Check</title></head><body><h1>Verify you are human</h1><div class="g-recaptcha">Challenge</div></body></html>"#;

    let fixture_app = Router::new()
        .route(
            "/",
            get(move || async move { axum::response::Html(main_html.to_string()) }),
        )
        .route(
            "/second",
            get(move || async move { axum::response::Html(second_html.to_string()) }),
        )
        .route(
            "/challenge",
            get(move || async move { axum::response::Html(challenge_html.to_string()) }),
        );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let fixture_addr = listener.local_addr().unwrap();
    let fixture_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, fixture_app).await;
    });
    let origin = format!("http://127.0.0.1:{}", fixture_addr.port());

    // 1. Navigate to workbench fixture and verify deep @ref + Shadow DOM discovery
    let nav: Value = client
        .post(format!("{base}/api/field/navigate"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "url": format!("{origin}/") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(nav["running"], true);
    let interactive = nav["interactive"].as_array().unwrap();
    let shadow_item = interactive
        .iter()
        .find(|el| el["label"] == "Shadow Ping")
        .expect("expected Shadow DOM button in @ref index");
    let shadow_ref = shadow_item["ref"].as_str().unwrap().to_string();

    // 2. Click Shadow DOM button by @ref and wait_for result
    let click_shadow: Value = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "click_ref", "ref": shadow_ref }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        click_shadow["excerpt"]
            .as_str()
            .unwrap()
            .contains("ShadowClicked")
    );

    // 3. Fill input + select option + click Apply + wait_for delayed update
    let _ = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "fill", "selector": "#name-input", "value": "Ada" }))
        .send()
        .await
        .unwrap();
    let _ = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "select", "selector": "#tier-select", "value": "pro" }))
        .send()
        .await
        .unwrap();
    let _ = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "click_ref", "selector": "#apply-btn" }))
        .send()
        .await
        .unwrap();
    let waited: Value = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "wait_for", "text": "Applied:Ada:pro", "timeout_ms": 3000 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        waited["excerpt"]
            .as_str()
            .unwrap()
            .contains("Applied:Ada:pro")
    );

    // 4. Non-blocking JS alert dialog + console error capture
    let _ = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "click_ref", "selector": "#alert-btn" }))
        .send()
        .await
        .unwrap();
    let diag_res: Value = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "click_ref", "selector": "#err-btn" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        diag_res["dialogs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"] == "field-dialog-ok")
    );
    assert!(
        diag_res["console_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["text"]
                .as_str()
                .unwrap_or("")
                .contains("field-test-error"))
    );

    // 5. Structured extract + press key
    let extracted: Value = client
        .post(format!("{base}/api/field/action"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "extract" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        extracted["extract"]["headings"][0]["text"],
        "Agent Workbench"
    );
    assert_eq!(extracted["extract"]["tables"][0][1][0], "Alpha");

    // 6. Multi-tab open, switch, and close
    let tab2: Value = client
        .post(format!("{base}/api/field/tabs"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "new", "url": format!("{origin}/second") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tab2["title"], "Tab Two");
    let tabs_arr = tab2["tabs"].as_array().unwrap();
    assert!(tabs_arr.len() >= 2);
    let tab1_id = tabs_arr
        .iter()
        .find(|t| t["title"] == "Field Pro Fixture")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let tab2_id = tab2["active_target_id"].as_str().unwrap().to_string();

    let switched: Value = client
        .post(format!("{base}/api/field/tabs"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "switch", "target_id": tab1_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(switched["title"], "Field Pro Fixture");

    let closed: Value = client
        .post(format!("{base}/api/field/tabs"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "action": "close", "target_id": tab2_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(closed["tabs"].as_array().unwrap().len(), 1);

    // 7. Blocker detection (human_verification switches control_mode -> needs_human without bypassing)
    let challenged: Value = client
        .post(format!("{base}/api/field/navigate"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "url": format!("{origin}/challenge") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(challenged["blocker"]["kind"], "human_verification");
    assert_eq!(challenged["control_mode"], "needs_human");

    let _ = client
        .post(format!("{base}/api/field/stop"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();

    fixture_srv.abort();
    server.abort();
}
