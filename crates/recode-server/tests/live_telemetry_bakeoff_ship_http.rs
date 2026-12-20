//! End-to-end HTTP integration tests for the 5 next-wave First-Principles capabilities:
//! 1. Live Redacted Tool Output Streaming (`/api/tools/stream` + `recode_tools::live_stream`)
//! 2. Closed-Loop Runtime Error Telemetry (`/api/runtime/telemetry` + `/app-preview/` bridge + `/api/visual/audit`)
//! 3. `⚡ 2x Parallel Bake-Off` (`/api/bakeoff`, live worktree previews, diff metrics, and `/apply`)
//! 4. UI assets `/live-steer.js`, `/bakeoff.js`, `/ship.js`
//! 5. Zero-Ops Last Mile `🚀 1-Click Ship & Publish` (`/api/ship/preflight` secret scan,
//!    `/api/ship/publish-app` capability-gated `/published/{slug}/` + `.tar.gz`, and `/api/ship/git-pr`)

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
async fn live_stream_runtime_telemetry_bakeoff_and_ship_work_end_to_end() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("web-studio");
    fs::create_dir_all(&project).expect("project dir");
    run_git(&project, &["init"]);
    fs::write(
        project.join("index.html"),
        "<!doctype html><html><head><title>Pulse</title><link rel=\"stylesheet\" href=\"styles.css\"></head><body><h1>Pulse v1</h1></body></html>",
    )
    .expect("index");
    fs::write(
        project.join("styles.css"),
        "body { background: #111; color: #eee; }\n",
    )
    .expect("css");
    run_git(&project, &["add", "."]);
    run_git(&project, &["commit", "-m", "Initial web app"]);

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
    let client = reqwest::Client::new();

    // 1. Verify all 3 new UI assets load with HTTP 200
    for asset in ["/live-steer.js", "/bakeoff.js", "/ship.js"] {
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
    // 2. Verify `/app-preview/` injects BOTH the runtime telemetry head bridge and tap-to-edit bridge
    let preview_html = client
        .get(format!("{origin}/app-preview/"))
        .header("Host", &preview_host)
        .send()
        .await
        .expect("preview")
        .text()
        .await
        .expect("preview text");
    assert!(preview_html.contains("/api/runtime/telemetry"));
    assert!(preview_html.contains("recode-element-picked"));

    // 3. Verify Runtime Telemetry accepts same-origin `/app-preview/` Referer reports WITHOUT needing
    //    the admin Bearer token, deduplicates spam, and surfaces inside `/api/visual/audit` findings!
    let rt_post: Value = client
        .post(format!("{origin}/api/runtime/telemetry"))
        .header("Host", &preview_host)
        .header("Origin", &preview_origin)
        .header(
            "Referer",
            format!("{preview_origin}/app-preview/index.html"),
        )
        .json(&json!({
            "kind": "uncaught_error",
            "message": "TypeError: Cannot read properties of null (reading 'addEventListener')",
            "source": "/app-preview/app.js",
            "line": 42,
            "stack": "at initApp (/app-preview/app.js:42:9)"
        }))
        .send()
        .await
        .expect("telemetry post")
        .json()
        .await
        .expect("telemetry json");
    assert_eq!(rt_post["ok"], true);
    assert_eq!(rt_post["count"], 1);

    let rt_list: Value = client
        .get(format!("{origin}/api/runtime/telemetry"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("telemetry list")
        .json()
        .await
        .expect("telemetry list json");
    assert_eq!(rt_list["count"], 1);
    assert!(
        rt_list["errors"][0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("TypeError")
    );

    let audit: Value = client
        .post(format!("{origin}/api/visual/audit"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "synthesize": false }))
        .send()
        .await
        .expect("audit")
        .json()
        .await
        .expect("audit json");
    assert_eq!(audit["runtime_error_count"], 1);
    let findings = audit["findings"].as_array().expect("findings array");
    assert!(
        findings.iter().any(|f| f
            .as_str()
            .unwrap_or("")
            .contains("Runtime [uncaught_error]")),
        "expected runtime error in visual audit findings: {findings:?}"
    );

    // 4. Verify Live Tool Stream endpoint reads redacted command stream snapshots
    let recode_home = temp.path().join("recode-home");
    if let Ok(dirs) = recode_core::paths::Dirs::resolve(|k| {
        (k == "RECODE_HOME").then(|| recode_home.to_string_lossy().into_owned())
    }) {
        let stream_dir = dirs.data.join("live-tool-stream");
        let _ = fs::create_dir_all(&stream_dir);
        let canonical = project.canonicalize().unwrap_or_else(|_| project.clone());
        let mut hash: u64 = 0xcbf29ce484222325;
        for b in canonical.to_string_lossy().as_bytes() {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        let stream_file = stream_dir.join(format!("{hash:016x}.json"));
        fs::write(
            &stream_file,
            serde_json::to_vec(&json!({
                "run_seq": 77,
                "command": "cargo test -p web-studio",
                "running": true,
                "started_ms": 1000,
                "updated_ms": 1200,
                "elapsed_ms": 200,
                "exit_code": null,
                "total_lines": 2,
                "lines": [
                    { "seq": 1, "stream": "stdout", "text": "running 4 tests" },
                    { "seq": 2, "stream": "stdout", "text": "test ui_renders ... ok" }
                ]
            }))
            .expect("json"),
        )
        .expect("write stream");

        let stream_res: Value = client
            .get(format!("{origin}/api/tools/stream?after_seq=1"))
            .header("Authorization", &auth_hdr)
            .send()
            .await
            .expect("stream get")
            .json()
            .await
            .expect("stream json");
        assert_eq!(stream_res["active"], true);
        assert_eq!(stream_res["running"], true);
        assert_eq!(stream_res["lines"].as_array().map(Vec::len), Some(1));
        assert_eq!(stream_res["lines"][0]["text"], "test ui_renders ... ok");
        let _ = fs::remove_file(&stream_file);
    }

    // 5. Verify `⚡ 2x Parallel Bake-Off`: spawns two isolated git worktrees, serves live side-by-side
    //    HTML previews with `<base href>`, tracks diff stats, and applies the chosen winner cleanly!
    let bake_res: Value = client
        .post(format!("{origin}/api/bakeoff"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "prompt": "Redesign hero header",
            "auto_run": false
        }))
        .send()
        .await
        .expect("start bakeoff")
        .json()
        .await
        .expect("bakeoff json");
    assert_eq!(bake_res["ok"], true);
    let bake_id = bake_res["bakeoff"]["id"].as_str().expect("bake id");
    let wt_a = PathBuf::from(
        bake_res["bakeoff"]["variant_a"]["worktree_dir"]
            .as_str()
            .expect("wt_a"),
    );
    let wt_b = PathBuf::from(
        bake_res["bakeoff"]["variant_b"]["worktree_dir"]
            .as_str()
            .expect("wt_b"),
    );
    fs::write(
        wt_a.join("index.html"),
        "<!doctype html><html><head></head><body><h1>Variant A Minimal</h1></body></html>",
    )
    .expect("write a");
    fs::write(
        wt_b.join("index.html"),
        "<!doctype html><html><head><script src=\"/recode-app-sdk.js\"></script></head><body><h1>Variant B Bold Winner</h1></body></html>",
    )
    .expect("write b");

    let prev_b = client
        .get(format!("{origin}/api/bakeoff/{bake_id}/preview/b"))
        .header("Host", &preview_host)
        .send()
        .await
        .expect("preview b")
        .text()
        .await
        .expect("preview b text");
    assert!(prev_b.contains("Variant B Bold Winner"));
    assert!(prev_b.contains(&format!(
        "<base href=\"/api/bakeoff/{bake_id}/preview/b/\" />"
    )));

    let apply_res: Value = client
        .post(format!("{origin}/api/bakeoff/{bake_id}/apply"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "winner": "b" }))
        .send()
        .await
        .expect("apply winner")
        .json()
        .await
        .expect("apply json");
    assert_eq!(apply_res["applied"], true);
    let workspace_html = fs::read_to_string(project.join("index.html")).expect("workspace html");
    assert!(workspace_html.contains("Variant B Bold Winner"));

    // 6. Verify `🚀 1-Click Ship & Publish`:
    //    a) Pre-flight secret scan catches leaked credential before shipping
    let fake_key = format!("sk-ant-api03-{}", "A".repeat(48));
    fs::write(project.join("leak.txt"), format!("TOKEN={fake_key}\n")).expect("write leak");
    let preflight_dirty: Value = client
        .get(format!("{origin}/api/ship/preflight"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("preflight dirty")
        .json()
        .await
        .expect("preflight dirty json");
    assert_eq!(preflight_dirty["secret_scan_clean"], false);

    let blocked_pub = client
        .post(format!("{origin}/api/ship/publish-app"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "slug": "pulse-live", "title": "Pulse Live" }))
        .send()
        .await
        .expect("blocked publish");
    assert_eq!(blocked_pub.status(), reqwest::StatusCode::CONFLICT);

    let providers_res: Value = client
        .get(format!("{origin}/api/ship/providers"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("ship providers")
        .json()
        .await
        .expect("ship providers json");
    let providers = providers_res["providers"]
        .as_array()
        .expect("providers array");
    assert_eq!(providers.len(), 3);

    let blocked_deploy = client
        .post(format!("{origin}/api/ship/deploy-public"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "provider": "github_pages", "slug": "pulse-live" }))
        .send()
        .await
        .expect("blocked public deploy");
    assert_eq!(blocked_deploy.status(), reqwest::StatusCode::CONFLICT);
    fs::remove_file(project.join("leak.txt")).expect("clean leak");

    //    b) Clean workspace publishes to live capability-gated `/published/pulse-live/?key=...` + `.tar.gz`
    let pub_res: Value = client
        .post(format!("{origin}/api/ship/publish-app"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "slug": "pulse-live", "title": "Pulse Live" }))
        .send()
        .await
        .expect("publish ok")
        .json()
        .await
        .expect("publish json");
    assert_eq!(pub_res["ok"], true);
    let live_path = pub_res["live_path"].as_str().expect("live_path");

    // Unauthenticated client without capability key gets 403
    let anon = reqwest::Client::new();
    let denied = anon
        .get(format!("{origin}/published/pulse-live/"))
        .send()
        .await
        .expect("denied");
    assert_eq!(denied.status(), reqwest::StatusCode::FORBIDDEN);

    // Capability link works AND sets cookie so sub-assets (`styles.css`) load cleanly!
    let pub_resp = client
        .get(format!("{origin}{live_path}"))
        .send()
        .await
        .expect("live app");
    let set_cookie = pub_resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .expect("set-cookie header")
        .split(';')
        .next()
        .expect("cookie kv")
        .to_owned();
    let pub_html = pub_resp.text().await.expect("live app html");
    assert!(pub_html.contains("Variant B Bold Winner"));
    assert!(
        pub_html.contains("src=\"./recode-app-sdk.js\""),
        "published app HTML should rewrite /recode-app-sdk.js to portable relative ./recode-app-sdk.js"
    );
    let portable_sdk = client
        .get(format!("{origin}/published/pulse-live/recode-app-sdk.js"))
        .header("Cookie", &set_cookie)
        .send()
        .await
        .expect("portable sdk")
        .text()
        .await
        .expect("portable sdk js");
    assert!(portable_sdk.contains("BroadcastChannel"));
    assert!(portable_sdk.contains("localStorage"));

    // Verify 1-Click Cloud RecodeDB Worker KV blueprint & multi-user cloud_db bundle injection
    let prov_blueprint: Value = client
        .post(format!("{origin}/api/ship/provision-cloud-db"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "slug": "pulse-live", "dry_run": true }))
        .send()
        .await
        .expect("provision dry run")
        .json()
        .await
        .expect("provision dry run json");
    assert_eq!(prov_blueprint["ok"], true);
    assert!(
        prov_blueprint["worker_js"]
            .as_str()
            .unwrap_or("")
            .contains("recode-worker-kv")
    );
    assert!(
        prov_blueprint["supabase_sql"]
            .as_str()
            .unwrap_or("")
            .contains("create table if not exists public.recode_app_db")
    );

    let bad_cloud_pub = client
        .post(format!("{origin}/api/ship/publish-app"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "slug": "pulse-live",
            "cloud_db": { "kind": "recode_rest", "url": "ftp://insecure.example.com" }
        }))
        .send()
        .await
        .expect("bad cloud_db");
    assert_eq!(bad_cloud_pub.status(), reqwest::StatusCode::BAD_REQUEST);

    let cloud_pub: Value = client
        .post(format!("{origin}/api/ship/publish-app"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "slug": "pulse-cloud",
            "title": "Pulse Cloud",
            "cloud_db": { "kind": "recode_rest", "url": "https://recode-db-pulse.workers.dev" }
        }))
        .send()
        .await
        .expect("cloud publish")
        .json()
        .await
        .expect("cloud publish json");
    let cloud_live = cloud_pub["live_path"].as_str().expect("cloud live_path");
    let cloud_cookie = client
        .get(format!("{origin}{cloud_live}"))
        .send()
        .await
        .expect("cloud live html")
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .expect("cloud cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let cloud_sdk = client
        .get(format!("{origin}/published/pulse-cloud/recode-app-sdk.js"))
        .header("Cookie", &cloud_cookie)
        .send()
        .await
        .expect("cloud sdk")
        .text()
        .await
        .expect("cloud sdk text");
    assert!(cloud_sdk.contains("https://recode-db-pulse.workers.dev"));
    assert!(cloud_sdk.contains("\"kind\":\"recode_rest\""));
    let sub_css = client
        .get(format!("{origin}/published/pulse-live/styles.css"))
        .header("Cookie", &set_cookie)
        .send()
        .await
        .expect("sub css");
    assert_eq!(sub_css.status(), reqwest::StatusCode::OK);

    let tar_res = client
        .get(format!(
            "{origin}/api/ship/published/pulse-live/bundle.tar.gz"
        ))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("tar bundle");
    assert_eq!(tar_res.status(), reqwest::StatusCode::OK);
    assert!(!tar_res.bytes().await.expect("tar bytes").is_empty());

    //    c) Developer Git Commit & 5-Chapter File-Tour PR Markdown ship flow
    let git_ship: Value = client
        .post(format!("{origin}/api/ship/git-pr"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "branch": "feat/bold-hero",
            "commit_message": "Apply Variant B bold hero redesign",
            "create_pr": false,
            "push_remote": false
        }))
        .send()
        .await
        .expect("git ship")
        .json()
        .await
        .expect("git ship json");
    assert_eq!(git_ship["ok"], true);
    assert_eq!(git_ship["committed"], true);
    assert_eq!(git_ship["branch"], "feat/bold-hero");
    assert!(
        git_ship["pr_markdown"]
            .as_str()
            .unwrap_or("")
            .contains("5-Chapter Architectural File Tour")
    );

    // 7. 1-Click Self-Update status, dismiss, and tag validation endpoints
    let cache_dir = temp.path().join("recode-home/cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    std::fs::write(
        cache_dir.join("update-check.json"),
        serde_json::to_vec(&json!({
            "checked_at_ms": u64::MAX / 2,
            "latest_version": "v99.0.0"
        }))
        .unwrap(),
    )
    .unwrap();

    let upd_status: Value = client
        .get(format!("{origin}/api/update/status"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("update status")
        .json()
        .await
        .expect("update status json");
    assert_eq!(upd_status["can_one_click_update"], true);
    if upd_status["latest_version"] == "v99.0.0" {
        assert_eq!(upd_status["update_available"], true);
        assert_eq!(upd_status["dismissed"], false);

        let dismiss_res: Value = client
            .post(format!("{origin}/api/update/dismiss"))
            .header("Authorization", &auth_hdr)
            .header("Origin", &origin)
            .send()
            .await
            .expect("update dismiss")
            .json()
            .await
            .expect("update dismiss json");
        assert_eq!(dismiss_res["ok"], true);

        let after_dismiss: Value = client
            .get(format!("{origin}/api/update/status"))
            .header("Authorization", &auth_hdr)
            .send()
            .await
            .expect("update status after dismiss")
            .json()
            .await
            .expect("update status after dismiss json");
        assert_eq!(after_dismiss["dismissed"], true);
    }

    let bad_tag_res = client
        .post(format!("{origin}/api/update/apply"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "version": "../invalid" }))
        .send()
        .await
        .expect("bad tag apply");
    assert_eq!(bad_tag_res.status(), reqwest::StatusCode::BAD_REQUEST);

    // 8. Per-turn content-addressed Undo & Redo HTTP endpoints
    let undo_base = temp.path().join("recode-home/data/undo");
    let orig_css = fs::read_to_string(project.join("styles.css")).expect("orig css");
    {
        let _guard =
            recode_ext::turn_undo::TurnUndoGuard::capture(&project, &undo_base, "Theme tweak");
        fs::write(project.join("styles.css"), "body { background: #000; }\n").unwrap();
        fs::create_dir_all(project.join(".recode")).unwrap();
        fs::write(project.join(".recode/app-db.json"), "{\"items\":[42]}").unwrap();
    }
    let undo_st: Value = client
        .get(format!("{origin}/api/undo"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("get undo")
        .json()
        .await
        .expect("undo json");
    assert_eq!(undo_st["can_undo"], true);

    let applied_undo: Value = client
        .post(format!("{origin}/api/undo/apply"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .expect("apply undo")
        .json()
        .await
        .expect("apply undo json");
    assert_eq!(applied_undo["ok"], true);
    assert_eq!(
        fs::read_to_string(project.join("styles.css")).unwrap(),
        orig_css
    );
    assert!(!project.join(".recode/app-db.json").exists());

    let applied_redo: Value = client
        .post(format!("{origin}/api/undo/redo"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .send()
        .await
        .expect("apply redo")
        .json()
        .await
        .expect("apply redo json");
    assert_eq!(applied_redo["ok"], true);
    assert_eq!(
        fs::read_to_string(project.join("styles.css")).unwrap(),
        "body { background: #000; }\n"
    );
    assert!(project.join(".recode/app-db.json").exists());

    // 9. 1-Click MCP Integrations Catalog & 0600 Lockbox isolation over HTTP
    let mcp_cat: Value = client
        .get(format!("{origin}/api/mcp/catalog"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("get mcp catalog")
        .json()
        .await
        .expect("mcp catalog json");
    assert!(mcp_cat["presets"].as_array().unwrap().len() >= 8);

    let mcp_install: Value = client
        .post(format!("{origin}/api/mcp/install"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({
            "preset": "github",
            "secret": "ghp_http_super_secret_999"
        }))
        .send()
        .await
        .expect("install mcp")
        .json()
        .await
        .expect("install mcp json");
    assert_eq!(mcp_install["ok"], true);
    assert_eq!(mcp_install["catalog"]["active_count"], 1);
    assert!(
        !mcp_install
            .to_string()
            .contains("ghp_http_super_secret_999")
    );
    let settings_raw =
        fs::read_to_string(temp.path().join("recode-home/config/settings.json")).unwrap();
    assert!(!settings_raw.contains("ghp_http_super_secret_999"));

    let mcp_toggle: Value = client
        .post(format!("{origin}/api/mcp/toggle"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "name": "github", "disabled": true }))
        .send()
        .await
        .expect("toggle mcp")
        .json()
        .await
        .expect("toggle mcp json");
    assert_eq!(mcp_toggle["catalog"]["active_count"], 0);

    let mcp_rm: Value = client
        .post(format!("{origin}/api/mcp/remove"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "name": "github" }))
        .send()
        .await
        .expect("remove mcp")
        .json()
        .await
        .expect("remove mcp json");
    assert_eq!(mcp_rm["ok"], true);

    server_task.abort();
}
