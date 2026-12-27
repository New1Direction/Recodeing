//! End-to-end HTTP integration tests for the v1.12.0 First-Principles Studio upgrades:
//! 1. Loopback Dev-Server Auto-Detector & Reverse Proxy (`/api/dev-servers`, `/dev-proxy/{port}/*`)
//! 2. 1-Click Provider Readiness & Live Connection Ping (`/api/providers/readiness`, `/api/providers/ping`)
//! 3. Surgical Per-Hunk Stage & Single-Line Revert (`/api/changes/stage-hunk`, `/api/changes/revert-line`)
//! 4. Fuzzy `@file` & `@symbol` Context Suggest (`/api/context/suggest`) + UI assets

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?} failed");
}

#[tokio::test]
async fn dev_proxy_provider_ping_hunk_stage_and_context_suggest_work_end_to_end() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("studio-v112");
    fs::create_dir_all(project.join("src")).expect("src dir");
    run_git(&project, &["init"]);

    fs::write(
        project.join("package.json"),
        r#"{"name":"studio-v112","scripts":{"dev":"vite"}}"#,
    )
    .expect("package.json");
    fs::write(
        project.join("src/billing.rs"),
        "pub fn compute_invoice_total(cents: u64) -> u64 {\n    cents\n}\n\n\
         fn helper_one() -> u32 {\n    1\n}\n\n\
         fn helper_two() -> u32 {\n    2\n}\n\n\
         fn helper_three() -> u32 {\n    3\n}\n\n\
         pub fn format_receipt_footer() -> &'static str {\n    \"v1\"\n}\n",
    )
    .expect("billing.rs");
    fs::write(
        project.join(".env"),
        "STRIPE_SECRET=sk_live_never_suggest\n",
    )
    .expect(".env");
    run_git(&project, &["add", "package.json", "src/billing.rs"]);
    run_git(&project, &["commit", "-m", "Initial commit"]);

    // Spawn a real loopback mock Vite dev server on an ephemeral port.
    let mock_vite = Router::new()
        .route(
            "/",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    "<!doctype html><html><head><title>Vite Demo</title><script type=\"module\" src=\"/src/main.ts\"></script></head><body><h1>Vite Live</h1></body></html>",
                )
                    .into_response()
            }),
        )
        .route(
            "/src/main.ts",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    "console.log('vite module ok');",
                )
                    .into_response()
            }),
        );
    let vite_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock vite");
    let vite_port = vite_listener.local_addr().expect("vite addr").port();
    let vite_task = tokio::spawn(async move {
        let _ = axum::serve(vite_listener, mock_vite).await;
    });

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
    let auth_hdr = format!("Bearer {token}");
    let server_task = tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });

    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("http client");

    // 1. UI JS assets serve cleanly.
    for path in [
        "/provider-connect.js",
        "/composer-context.js",
        "/plan-card.js",
        "/home-quickstart.js",
        "/business-starters.js",
        "/experience-mode.js",
        "/builder-launch.css",
    ] {
        let r = client
            .get(format!("{origin}{path}"))
            .send()
            .await
            .expect("asset get");
        assert!(r.status().is_success(), "{path} failed");
    }

    // 2. Dev-server detection + `/dev-proxy/{port}/` HTML bridge injection & JS asset proxy.
    let dev_info: Value = client
        .get(format!("{origin}/api/dev-servers"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("dev-servers")
        .json()
        .await
        .expect("dev-servers json");
    assert_eq!(dev_info["can_start_dev"], true);
    assert_eq!(dev_info["dev_command"], "npm run dev");

    let dev_logs: Value = client
        .get(format!("{origin}/api/dev-servers/logs"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("dev logs")
        .json()
        .await
        .expect("dev logs json");
    assert!(dev_logs["lines"].is_array());

    let clear_logs = client
        .delete(format!("{origin}/api/dev-servers/logs"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .send()
        .await
        .expect("clear dev logs");
    assert!(clear_logs.status().is_success());

    // Previews are served on their own origin: the same port under the name `localhost`.
    let preview_origin = origin.replacen("127.0.0.1", "localhost", 1);
    let preview_host = preview_origin.trim_start_matches("http://").to_owned();
    let proxied_html = client
        .get(format!("{origin}/dev-proxy/{vite_port}/"))
        .header("Host", &preview_host)
        .send()
        .await
        .expect("proxied html")
        .text()
        .await
        .expect("html text");
    assert!(proxied_html.contains(&format!("<base href=\"/dev-proxy/{vite_port}/\">")));
    assert!(proxied_html.contains(&format!("src=\"/dev-proxy/{vite_port}/src/main.ts\"")));
    assert!(proxied_html.contains("/api/runtime/telemetry"));
    assert!(proxied_html.contains("recode-element-picked"));

    let proxied_js = client
        .get(format!("{origin}/dev-proxy/{vite_port}/src/main.ts"))
        .header("Host", &preview_host)
        .send()
        .await
        .expect("proxied js")
        .text()
        .await
        .expect("js text");
    assert!(proxied_js.contains("vite module ok"));

    // 3. Provider readiness & connection ping.
    let readiness: Value = client
        .get(format!("{origin}/api/providers/readiness"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("readiness")
        .json()
        .await
        .expect("readiness json");
    assert!(readiness["recommended_ollama_models"].is_array());

    let ping: Value = client
        .post(format!("{origin}/api/providers/ping"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .expect("ping")
        .json()
        .await
        .expect("ping json");
    assert_eq!(ping["ok"], false);

    // 4. Fuzzy `@file` & `@symbol` suggestions skip `.env` secrets.
    let suggest: Value = client
        .get(format!(
            "{origin}/api/context/suggest?q=compute_invoice&limit=8"
        ))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("suggest")
        .json()
        .await
        .expect("suggest json");
    let items = suggest["items"].as_array().expect("items array");
    assert!(
        items
            .iter()
            .any(|i| i["kind"] == "symbol" && i["insert_text"] == "@src/billing.rs:1")
    );

    let git_suggest: Value = client
        .get(format!("{origin}/api/context/suggest?q=diff&limit=6"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("git suggest")
        .json()
        .await
        .expect("git suggest json");
    assert!(
        git_suggest["items"]
            .as_array()
            .expect("git suggest items")
            .iter()
            .any(|i| i["insert_text"] == "@diff")
    );

    let env_suggest: Value = client
        .get(format!("{origin}/api/context/suggest?q=env&limit=8"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("env suggest")
        .json()
        .await
        .expect("env suggest json");
    for item in env_suggest["items"].as_array().expect("env items") {
        assert!(!item["path"].as_str().unwrap_or("").contains(".env"));
    }

    // 5. Two-hunk file edit -> stage hunk #0 + single-line revert on remaining hunk.
    fs::write(
        project.join("src/billing.rs"),
        "pub fn compute_invoice_total(cents: u64) -> u64 {\n    cents + 100\n}\n\n\
         fn helper_one() -> u32 {\n    1\n}\n\n\
         fn helper_two() -> u32 {\n    2\n}\n\n\
         fn helper_three() -> u32 {\n    3\n}\n\n\
         pub fn format_receipt_footer() -> &'static str {\n    let extra = true;\n    \"v1\"\n}\n",
    )
    .expect("edit billing.rs");

    // The page says which state of the file it shows.
    let billing = |view: Value| {
        let files = view["files"].as_array().expect("files").iter();
        let mut billing = files.filter(|file| file["path"] == "src/billing.rs");
        billing.next().expect("billing.rs has changed").clone()
    };
    let change = |route: &str, body: Value| {
        client
            .post(format!("{origin}/api/changes/{route}"))
            .header("Authorization", &auth_hdr)
            .header("Origin", &origin)
            .json(&body)
            .send()
    };
    let view = client
        .get(format!("{origin}/api/changes"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("changes");
    let before = billing(view.json().await.expect("changes as JSON"));
    let hunk = json!({ "path": "src/billing.rs", "hunk_index": 0, "shown": before["shown"] });
    let stage_resp = change("stage-hunk", hunk).await.expect("stage hunk");
    assert!(stage_resp.status().is_success());
    let after = billing(stage_resp.json().await.expect("changes as JSON"));

    let lines = after["hunks"][1]["lines"].as_array().expect("lines");
    let line = lines
        .iter()
        .position(|line| line == "+    let extra = true;")
        .expect("the added line is shown");
    let undo = |shown: &Value| {
        let part =
            json!({ "path": "src/billing.rs", "hunk_index": 1, "line": line, "shown": shown });
        change("revert-line", part)
    };
    let conflict_resp = undo(&before["shown"]).await.expect("conflict revert-line");
    assert_eq!(conflict_resp.status(), reqwest::StatusCode::CONFLICT);
    let ok_revert_line = undo(&after["shown"]).await.expect("ok revert-line");
    assert!(ok_revert_line.status().is_success());

    let disk_after = fs::read_to_string(project.join("src/billing.rs")).expect("read billing");
    assert!(!disk_after.contains("let extra = true;"));
    assert!(disk_after.contains("cents + 100"));

    // 6. v1.15.0 Business Starter scaffold + Zero-CLI JSON web bundle export + full App DB export.
    let apps_parent = temp.path().join("recode-apps");
    let created_biz: Value = client
        .post(format!("{origin}/api/apps/create"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "name": "Apex Quotes",
            "idea": "Itemized quotes and client invoices",
            "template": "quotes",
            "parent_dir": apps_parent.to_string_lossy(),
        }))
        .send()
        .await
        .expect("create business starter")
        .json()
        .await
        .expect("create business starter json");
    assert_eq!(created_biz["ok"], true);

    let exported_bundle: Value = client
        .get(format!("{origin}/api/ship/export-bundle?slug=apex-quotes"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("export bundle")
        .json()
        .await
        .expect("export bundle json");
    assert_eq!(exported_bundle["ok"], true);
    assert!(
        exported_bundle["files"]["index.html"]
            .as_str()
            .unwrap_or("")
            .contains("New Quote / Invoice")
    );
    assert!(exported_bundle["files"]["recode-app-sdk.js"].is_string());

    let db_export: Value = client
        .get(format!("{origin}/api/app-db/export"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("app db export")
        .json()
        .await
        .expect("app db export json");
    assert!(db_export["collections"].is_object());

    vite_task.abort();
    server_task.abort();
}
