//! End-to-end HTTP integration tests for Live Portals + Tap-to-Comment, Puck Mobile Home,
//! Always-On Boxes, and Satellites API.

use axum::Router;
use axum::routing::get;
use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::net::TcpListener;

async fn start_upstream_html_app(body: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = Router::new()
        .route(
            "/",
            get(move || async move {
                (
                    [("content-type", "text/html; charset=utf-8")],
                    body.to_owned(),
                )
            }),
        )
        .route("/health", get(|| async { "ok" }));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (port, handle)
}

#[tokio::test]
async fn portals_tap_to_comment_puck_home_and_boxes_work_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let db_path = tmp.path().join("recode.db");

    let (app_port, upstream_handle) = start_upstream_html_app(
        "<!doctype html><html><head><title>Checkout</title></head><body><button id=\"pay\">Pay $32</button></body></html>",
    )
    .await;

    let cfg = DashboardConfig {
        executable: PathBuf::from("/bin/echo"),
        project: repo_dir.clone(),
        child_args: Vec::new(),
        intro: SessionIntro {
            mode: "live".into(),
            provider: None,
            model: None,
            gate: "dev".into(),
            booth: "off".into(),
            editor: None,
        },
        db_path: Some(db_path),
        available_models: Vec::new(),
        port: 0,
        exit_after_session: false,
        initial_theme: None,
        initial_font: None,
        initial_subagent_provider: None,
        initial_subagent_model: None,
        ui_dir: None,
        pressings_origin: None,
    };
    let cloud = CloudBindOptions {
        force_bots: true,
        token_file: Some(tmp.path().join("cloud.token")),
        // Bots, settings and recent projects stay in the temporary folder.
        recode_home: Some(tmp.path().join("recode-home")),
        labs: Some(true),
        ..CloudBindOptions::default()
    };

    let dash = Dashboard::bind_with_cloud(cfg, cloud).await.unwrap();
    let url = dash.url();
    let (origin, token) = url.split_once("/#").expect("origin and token");
    let origin = origin.to_owned();
    let token = token.to_owned();
    let server = tokio::spawn(async move {
        let _ = dash.serve().await;
    });

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // 1. Create a Bot.
    let bot_res = client
        .post(format!("{origin}/api/bots"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({
            "name": "ShopBot",
            "responsibility": "Maintain checkout",
            "project_path": repo_dir.display().to_string(),
            "repos": ["acme/shop"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bot_res.status(), 200);
    let bot_json: Value = bot_res.json().await.unwrap();
    let bot_id = bot_json["id"].as_str().unwrap().to_owned();

    // 2. Register a Live Portal pointing to our local upstream HTML server.
    let p_res = client
        .post(format!("{origin}/api/bots/{bot_id}/portals"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({
            "name": "Checkout Preview",
            "target_port": app_port
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(p_res.status(), 200);
    let p_json: Value = p_res.json().await.unwrap();
    let portal_id = p_json["portal"]["id"].as_str().unwrap().to_owned();

    // Unauthenticated portal access must fail closed.
    let unauth_portal = client
        .get(format!("{origin}/portal/{portal_id}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_portal.status(), 403);

    // Opening with ?token=... mints HttpOnly SameSite=Lax cookie and redirects to strip token.
    let mint_res = client
        .get(format!("{origin}/portal/{portal_id}?token={token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(mint_res.status(), 302);
    assert_eq!(
        mint_res
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("/portal/{portal_id}/")
    );
    let set_cookie = mint_res
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Lax"), "{set_cookie}");
    let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

    // Following redirect with the session cookie loads proxied HTML with Tap-to-Comment injected.
    let html_res = client
        .get(format!("{origin}/portal/{portal_id}/"))
        .header("Cookie", &cookie_pair)
        .send()
        .await
        .unwrap();
    assert_eq!(html_res.status(), 200);
    let html = html_res.text().await.unwrap();
    assert!(html.contains("Pay $32"), "{html}");
    assert!(html.contains("/portal-overlay.js"), "{html}");
    assert!(
        html.contains(&format!("data-bot-id=\"{bot_id}\"")),
        "{html}"
    );

    // 3. Submit Tap-to-Comment feedback using ONLY the minted session cookie + same-origin header!
    let fb_res = client
        .post(format!("{origin}/api/bots/{bot_id}/portal-feedback"))
        .header("Cookie", &cookie_pair)
        .header("Origin", &origin)
        .json(&json!({
            "kind": "portal",
            "target_id": portal_id,
            "name": "Checkout Preview",
            "path": "/portal/checkout",
            "viewport": "390x844",
            "selector": "#pay",
            "tag": "button",
            "text": "Pay $32",
            "comment": "Make button full width on mobile"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(fb_res.status(), 200);

    // Verify the structured feedback landed in the Bot's durable event stream!
    let ev_res: Value = client
        .get(format!("{origin}/api/bots/{bot_id}/events"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ev_str = ev_res.to_string();
    assert!(
        ev_str.contains("Make button full width on mobile"),
        "{ev_str}"
    );
    assert!(ev_str.contains("#pay"), "{ev_str}");

    // 4. Create an Always-On Box pointing to our upstream port, verify health, Puck Home, & local query.
    let box_res = client
        .post(format!("{origin}/api/bots/{bot_id}/boxes"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({
            "slug": "oncall-wiki",
            "name": "On-Call Wiki",
            "command": "echo ok",
            "port": app_port,
            "health_path": "/health",
            "auto_start": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(box_res.status(), 200);

    let health_res: Value = client
        .post(format!("{origin}/api/bots/cloud/boxes/oncall-wiki/health"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health_res["box"]["last_health_ok"], true);

    let home: Value = client
        .get(format!("{origin}/api/bots/cloud/home"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(home["counts"]["portals"], 1);
    assert_eq!(home["boxes"].as_array().unwrap().len(), 1);
    assert!(
        home["summary"]
            .as_str()
            .unwrap()
            .contains("1 preview link open")
    );

    let puck_res: Value = client
        .post(format!("{origin}/api/bots/cloud/puck"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({ "text": "What needs me?" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(puck_res["handled_locally"], true);
    assert!(
        puck_res["reply"]
            .as_str()
            .unwrap()
            .contains("1 preview link open")
    );

    let rebot_res: Value = client
        .post(format!("{origin}/api/bots/cloud/rebot"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({ "text": "What needs me?" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rebot_res["handled_locally"], true);
    assert!(
        rebot_res["reply"]
            .as_str()
            .unwrap()
            .contains("1 preview link open")
    );

    let ensured: Value = client
        .post(format!("{origin}/api/bots/cloud/ensure-bot"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(ensured["bot"]["id"].as_str().is_some());

    let del_box = client
        .delete(format!("{origin}/api/bots/cloud/boxes/oncall-wiki"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(del_box.status(), 200);

    // 1-click "+ Add Project" onboarding + project switch
    let app2_dir = tmp.path().join("app2");
    std::fs::create_dir_all(&app2_dir).unwrap();
    let add_proj: Value = client
        .post(format!("{origin}/api/bots/cloud/projects"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({
            "repo": app2_dir.to_string_lossy(),
            "name": "AppTwo",
            "spend_cap_usd": 10.0,
            "delivery_mode": "staged_promote",
            "switch_active": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(add_proj["project"]["name"], "AppTwo");
    assert_eq!(add_proj["project"]["delivery_mode"], "staged_promote");
    let app2_bot_id = add_proj["project"]["bot_id"].as_str().unwrap().to_owned();

    let projects_list: Value = client
        .get(format!("{origin}/api/bots/cloud/projects"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        projects_list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "AppTwo" && p["active"] == true)
    );
    // The list shows the cap that holds, and none for a bot that has none.
    let cap_of = |bot_id: &str| {
        projects_list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["bot_id"] == bot_id)
            .unwrap()["spend_cap_usd"]
            .clone()
    };
    assert_eq!(cap_of(&app2_bot_id), json!(10.0));
    assert_eq!(cap_of(&bot_id), Value::Null);

    let act_res = client
        .post(format!(
            "{origin}/api/bots/cloud/projects/{app2_bot_id}/activate"
        ))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(act_res.status(), 200);

    // Phone Push Alerts endpoint status + strict HTTPS validation
    let alerts_get = client
        .get(format!("{origin}/api/bots/cloud/alerts"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(alerts_get.status(), 200);
    let bad_alert = client
        .post(format!("{origin}/api/bots/cloud/alerts"))
        .bearer_auth(&token)
        .header("Origin", &origin)
        .json(&json!({ "format": "ntfy", "url": "ftp://evil.example/topic" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_alert.status(), 400);

    server.abort();
    upstream_handle.abort();
}
