//! End-to-end HTTP integration tests for the 5 Full-Stack & Zero-Regression First-Principles pillars:
//! 1. Built-In Full-Stack App DB (`/recode-app-sdk.js`, `/app-db/{slug}/{collection}`, `/app-db/{slug}/_kv/{key}`, `/api/app-db`, and capability-key access from `/published/{slug}/`)
//! 2. 1-Click Behavioral Pins (`/api/pins`, auto-capture DOM landmarks, regression detection & recovery via `/api/pins/verify`)
//! 3. URL Blueprint Cloner (`/api/visual/url-blueprint` extracting title, headings, hex palette & typography from a live local HTTP server + SSRF metadata block)
//! 4. Calm Progressive-Disclosure Studio Hub assets (`/studio-hub.js`, `/pins.js`, `/visual-intake.js`, `/studio-fullstack.css`)
//! 5. Live Workspace File-Watcher SSE & `file:line` Deep-Link Editor Bridge (`/api/workspace/fingerprint`, `/api/workspace/watch`, `/api/editor/open`)

use axum::{Router, response::Html, routing::get};
use futures_util::StreamExt;
use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

#[tokio::test]
async fn fullstack_app_db_behavioral_pins_url_blueprint_and_workspace_watch_work_end_to_end() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("team-board");
    fs::create_dir_all(&project).expect("project dir");
    fs::write(
        project.join("index.html"),
        "<!doctype html><html><head><title>Team Board</title></head><body><h1 id=\"board-heading\">Team Sprint Board</h1><button id=\"add-card-btn\">+ Add Card</button></body></html>",
    )
    .expect("index.html");
    fs::write(
        project.join("app.js"),
        "console.log('ready line 1');\nfunction addCard() { return true; }\n",
    )
    .expect("app.js");

    let dashboard = Dashboard::bind_with_cloud(
        DashboardConfig {
            executable: PathBuf::from("/usr/bin/true"),
            project: project.clone(),
            child_args: Vec::new(),
            intro: SessionIntro {
                mode: "demo".into(),
                provider: Some("fixture".into()),
                model: Some("fixture-http".into()),
                gate: "ask".into(),
                booth: "off".into(),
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
        },
        CloudBindOptions {
            recode_home: Some(temp.path().join("recode-home")),
            ..CloudBindOptions::default()
        },
    )
    .await
    .expect("bind dashboard");

    let url = dashboard.url();
    let (origin, token) = url.split_once("/#").expect("origin and token");
    let origin = origin.to_string();
    let token = token.to_string();
    let auth_hdr = format!("Bearer {token}");
    let server_task = tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });
    let client = reqwest::Client::new();

    // 1. All new UI & SDK assets load cleanly
    for asset in [
        "/recode-app-sdk.js",
        "/pins.js",
        "/visual-intake.js",
        "/studio-hub.js",
        "/state-files.js",
        "/studio-fullstack.css",
    ] {
        let r = client
            .get(format!("{origin}{asset}"))
            .send()
            .await
            .expect("asset");
        assert_eq!(r.status(), reqwest::StatusCode::OK, "failed {asset}");
    }

    // Previews are served on their own origin: the same port under the name `localhost`.
    let preview_origin = origin.replacen("127.0.0.1", "localhost", 1);
    let preview_host = preview_origin.trim_start_matches("http://").to_owned();
    // `/app-preview/` injects `/recode-app-sdk.js`
    let preview_html = client
        .get(format!("{origin}/app-preview/"))
        .header("Host", &preview_host)
        .send()
        .await
        .expect("preview")
        .text()
        .await
        .expect("preview text");
    assert!(preview_html.contains("/recode-app-sdk.js"));

    // 2. Full-Stack App DB CRUD + KV from `/app-preview/` Referer AND Data Inspector (`/api/app-db`)
    let inserted: Value = client
        .post(format!("{origin}/app-db/workspace/cards"))
        .header("Host", &preview_host)
        .header("Origin", &preview_origin)
        .header(
            "Referer",
            format!("{preview_origin}/app-preview/index.html"),
        )
        .json(&json!({ "title": "Launch App DB", "status": "doing" }))
        .send()
        .await
        .expect("insert doc")
        .json()
        .await
        .expect("insert json");
    assert_eq!(inserted["ok"], true);
    let doc_id = inserted["item"]["id"].as_str().expect("doc id").to_owned();

    let updated: Value = client
        .patch(format!("{origin}/app-db/workspace/cards/{doc_id}"))
        .header("Host", &preview_host)
        .header("Origin", &preview_origin)
        .header(
            "Referer",
            format!("{preview_origin}/app-preview/index.html"),
        )
        .json(&json!({ "status": "done" }))
        .send()
        .await
        .expect("patch doc")
        .json()
        .await
        .expect("patch json");
    assert_eq!(updated["item"]["status"], "done");

    let kv_put: Value = client
        .put(format!("{origin}/app-db/workspace/_kv/sprint_number"))
        .header("Host", &preview_host)
        .header("Origin", &preview_origin)
        .header(
            "Referer",
            format!("{preview_origin}/app-preview/index.html"),
        )
        .json(&json!({ "value": 14 }))
        .send()
        .await
        .expect("kv put")
        .json()
        .await
        .expect("kv json");
    assert_eq!(kv_put["value"], 14);

    let inspector: Value = client
        .get(format!("{origin}/api/app-db"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("inspector")
        .json()
        .await
        .expect("inspector json");
    assert_eq!(inspector["slug"], "team-board");
    assert_eq!(inspector["kv"]["sprint_number"], 14);
    assert_eq!(inspector["collections"][0]["count"], 1);

    // Publish app to `/published/team-board/` and confirm external visitors with `?key=` can read/write its App DB!
    let pub_app: Value = client
        .post(format!("{origin}/api/ship/publish-app"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "slug": "team-board", "title": "Team Board" }))
        .send()
        .await
        .expect("publish")
        .json()
        .await
        .expect("publish json");
    let live_path = pub_app["live_path"].as_str().expect("live_path");
    let share_key = live_path.split("key=").nth(1).expect("share_key");

    let pub_list: Value = client
        .get(format!("{origin}/app-db/team-board/cards?key={share_key}"))
        .send()
        .await
        .expect("pub list")
        .json()
        .await
        .expect("pub list json");
    assert_eq!(pub_list["count"], 1);
    assert_eq!(pub_list["items"][0]["status"], "done");

    // 3. 1-Click Behavioral Pins: auto-captures landmarks from `index.html`, catches a simulated
    //    regression when `#add-card-btn` is accidentally deleted, and passes again once restored!
    let pin_created: Value = client
        .post(format!("{origin}/api/pins"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "auto_capture": true, "target": "index.html" }))
        .send()
        .await
        .expect("create pin")
        .json()
        .await
        .expect("pin json");
    assert_eq!(pin_created["ok"], true);
    assert_eq!(pin_created["passed"], true);
    let landmarks = pin_created["pin"]["must_contain"]
        .as_array()
        .expect("must_contain");
    assert!(
        landmarks
            .iter()
            .any(|v| v.as_str() == Some("id=\"add-card-btn\""))
    );

    // Simulate a Turn-8 regression that accidentally removes `#add-card-btn`
    let original_html = fs::read_to_string(project.join("index.html")).expect("read html");
    fs::write(
        project.join("index.html"),
        "<!doctype html><html><head><title>Team Board</title></head><body><h1 id=\"board-heading\">Team Sprint Board</h1></body></html>",
    )
    .expect("write broken html");

    let verify_fail: Value = client
        .post(format!("{origin}/api/pins/verify"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .expect("verify fail")
        .json()
        .await
        .expect("verify fail json");
    assert_eq!(verify_fail["ok"], false);
    assert_eq!(verify_fail["failed"], 1);

    // Restore working HTML -> pin verification returns green (`ok: true`)!
    fs::write(project.join("index.html"), &original_html).expect("restore html");
    let verify_pass: Value = client
        .post(format!("{origin}/api/pins/verify"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .expect("verify pass")
        .json()
        .await
        .expect("verify pass json");
    assert_eq!(verify_pass["ok"], true);
    assert_eq!(verify_pass["passed"], 1);

    // 4. URL Blueprint Cloner: extracts title, headings, hex palette, and font family from an HTTP page,
    //    and blocks SSRF cloud metadata URLs (`169.254.169.254`).
    let mock_site = Router::new().route(
        "/",
        get(|| async {
            Html(
                "<!doctype html><html><head><title>Linear Craft Reference</title><style>body { font-family: 'Inter', sans-serif; background: #0b0f19; color: #4ade80; }</style></head><body><h1>Issue Tracking Built for Speed</h1><h2>Keyboard First</h2></body></html>",
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock site");
    let mock_addr = listener.local_addr().expect("mock addr");
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_site).await;
    });

    let bp_res: Value = client
        .post(format!("{origin}/api/visual/url-blueprint"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "url": format!("http://{mock_addr}/"),
            "capture_screenshot": false
        }))
        .send()
        .await
        .expect("blueprint")
        .json()
        .await
        .expect("blueprint json");
    assert_eq!(bp_res["ok"], true);
    assert_eq!(bp_res["title"], "Linear Craft Reference");
    assert!(
        bp_res["colors"]
            .as_array()
            .expect("colors")
            .iter()
            .any(|c| c.as_str() == Some("#4ade80"))
    );
    assert!(
        bp_res["fonts"]
            .as_array()
            .expect("fonts")
            .iter()
            .any(|f| f.as_str() == Some("Inter"))
    );

    let ssrf_res = client
        .post(format!("{origin}/api/visual/url-blueprint"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "url": "http://169.254.169.254/latest/meta-data/" }))
        .send()
        .await
        .expect("ssrf check");
    assert_eq!(ssrf_res.status(), reqwest::StatusCode::BAD_REQUEST);

    // 5. Live Workspace File-Watcher SSE & `file:line` Deep-Link Editor Bridge
    let editor_res: Value = client
        .post(format!("{origin}/api/editor/open"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "path": "app.js", "line": 2, "column": 10 }))
        .send()
        .await
        .expect("editor open")
        .json()
        .await
        .expect("editor json");
    assert_eq!(editor_res["ok"], true);
    assert_eq!(editor_res["line"], 2);
    assert!(
        editor_res["editor_uri"]
            .as_str()
            .unwrap_or("")
            .contains("app.js:2:10")
    );

    // Connect to SSE `/api/workspace/watch?token=...`, modify `app.js` on disk, and verify live SSE notification!
    let watch_resp = client
        .get(format!("{origin}/api/workspace/watch?token={token}"))
        .send()
        .await
        .expect("watch sse");
    assert_eq!(watch_resp.status(), reqwest::StatusCode::OK);
    let mut byte_stream = watch_resp.bytes_stream();

    let writer_proj = project.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(180)).await;
        let _ = fs::write(
            writer_proj.join("app.js"),
            "console.log('external editor save!');\n",
        );
    });

    let chunk = tokio::time::timeout(Duration::from_secs(4), byte_stream.next())
        .await
        .expect("sse timeout")
        .expect("sse item")
        .expect("sse bytes");
    let sse_text = String::from_utf8_lossy(&chunk);
    assert!(
        sse_text.contains("workspace_changed"),
        "expected workspace_changed SSE payload, got: {sse_text}"
    );

    mock_task.abort();
    server_task.abort();
}
