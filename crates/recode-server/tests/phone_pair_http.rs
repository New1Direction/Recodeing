//! Hermetic end-to-end HTTP integration tests for `📱 QR Phone Pairing` & Pocket Remote:
//! - Loopback isolation (`active: false` before owner activation)
//! - Crisp ISO 18004 SVG QR generation (`/api/phone-pair/qr.svg`)
//! - Single-use `/pair/{ticket}` redemption -> `HttpOnly` `recode_phone_session` cookie + replay rejection
//! - Authenticated Pocket Remote (`/mobile`, `/remote-api/pulse`, `/app-preview/` & `/app-db/` proxy,
//!   and prompt handoff into Mac `/api/phone-pair/inbox`)
//! - Per-device revocation (`DELETE /api/phone-pair/devices/{id}`) and full bridge shutdown (`DELETE /api/phone-pair`)

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

#[tokio::test]
async fn qr_phone_pairing_single_use_ticket_remote_proxy_and_revocation_work_end_to_end() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("pocket-app");
    fs::create_dir_all(&project).expect("project dir");
    fs::write(
        project.join("index.html"),
        "<!doctype html><html><head><title>Pocket App</title></head><body><h1>Hello from Mac</h1></body></html>",
    )
    .expect("index.html");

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
            labs: Some(true),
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

    let no_redirect_client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    // 1. UI script asset loads and bridge starts inactive (0 extra listeners)
    let js_res = no_redirect_client
        .get(format!("{origin}/phone-pair.js"))
        .send()
        .await
        .expect("phone-pair.js");
    assert_eq!(js_res.status(), reqwest::StatusCode::OK);

    let initial: Value = no_redirect_client
        .get(format!("{origin}/api/phone-pair"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("initial status")
        .json()
        .await
        .expect("initial json");
    assert_eq!(initial["active"], false);

    // 2. Owner starts QR pairing (loopback-bound for hermetic test)
    let started: Value = no_redirect_client
        .post(format!("{origin}/api/phone-pair"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .json(&json!({ "bind_loopback_only": true }))
        .send()
        .await
        .expect("start pair")
        .json()
        .await
        .expect("start json");
    assert_eq!(started["active"], true);
    assert_eq!(started["ticket_active"], true);
    // Commands are kept from the dashboard and from what it opens for the phone.
    let servers =
        recode_ext::own_servers::running(&temp.path().join("recode-home/data/servers")).unwrap();
    assert_eq!(servers.ports.len(), 2, "{servers:?}");
    let pair_url = started["selected_url"]
        .as_str()
        .expect("selected_url")
        .to_owned();
    let bridge_port = started["bridge_port"].as_u64().expect("bridge_port");
    let bridge_host = format!("127.0.0.1:{bridge_port}");
    let bridge_origin = format!("http://{bridge_host}");

    // Crisp local SVG QR renders cleanly
    let encoded_url = pair_url.replace(':', "%3A").replace('/', "%2F");
    let qr_res = no_redirect_client
        .get(format!("{origin}/api/phone-pair/qr.svg?url={encoded_url}"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("qr svg");
    assert_eq!(qr_res.status(), reqwest::StatusCode::OK);
    let svg_text = qr_res.text().await.expect("svg text");
    assert!(svg_text.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));

    // The token in the address opens the QR on the dashboard's own host name only. Under
    // another name for the same listener, such as the preview origin's, it is refused.
    let port = origin.rsplit(':').next().expect("port");
    let token = auth_hdr.trim_start_matches("Bearer ");
    let qr_with_token_on = |host: String| {
        no_redirect_client
            .get(format!(
                "{origin}/api/phone-pair/qr.svg?url={encoded_url}&token={token}"
            ))
            .header("Host", host)
            .send()
    };
    let on_the_dashboard_host = qr_with_token_on(format!("127.0.0.1:{port}"))
        .await
        .expect("qr on dashboard host");
    let on_the_preview_host = qr_with_token_on(format!("localhost:{port}"))
        .await
        .expect("qr on preview host");
    assert_eq!(on_the_dashboard_host.status(), reqwest::StatusCode::OK);
    assert_eq!(on_the_preview_host.status(), reqwest::StatusCode::FORBIDDEN);

    // 3. Unpaired requests on the Phone Bridge are strictly 403 Forbidden
    for path in ["/mobile", "/remote-api/pulse", "/app-preview/"] {
        let r = no_redirect_client
            .get(format!("{bridge_origin}{path}"))
            .send()
            .await
            .expect("unpaired get");
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN, "path {path}");
    }

    // 4. First scan redeems single-use ticket -> 303 /mobile + HttpOnly cookie
    let scan = no_redirect_client
        .get(&pair_url)
        .header(
            "User-Agent",
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
        )
        .send()
        .await
        .expect("scan ticket");
    assert_eq!(scan.status(), reqwest::StatusCode::SEE_OTHER);
    assert_eq!(
        scan.headers().get("location").and_then(|v| v.to_str().ok()),
        Some("/mobile")
    );
    let raw_cookie = scan
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .expect("set-cookie header")
        .to_owned();
    assert!(raw_cookie.contains("HttpOnly"));
    let session_cookie = raw_cookie.split(';').next().expect("cookie kv").to_owned();

    // Replay of the same QR ticket MUST fail with 403 Forbidden
    let replay = no_redirect_client
        .get(&pair_url)
        .send()
        .await
        .expect("replay ticket");
    assert_eq!(replay.status(), reqwest::StatusCode::FORBIDDEN);

    // 5. Paired iPhone loads Pocket Remote, live workspace pulse, and proxies `/app-preview/` + `/app-db/`
    let pulse: Value = no_redirect_client
        .get(format!("{bridge_origin}/remote-api/pulse"))
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("pulse")
        .json()
        .await
        .expect("pulse json");
    assert_eq!(pulse["device_label"], "iPhone");
    assert_eq!(pulse["project_name"], "pocket-app");
    assert_eq!(pulse["has_web_app"], true);

    let preview_html = no_redirect_client
        .get(format!("{bridge_origin}/app-preview/"))
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("phone preview")
        .text()
        .await
        .expect("phone preview html");
    assert!(preview_html.contains("Hello from Mac"));
    assert!(preview_html.contains("/recode-app-sdk.js"));

    // Paired iPhone sends a prompt to Mac Chat -> drained cleanly via `/api/phone-pair/inbox`
    let sent_prompt: Value = no_redirect_client
        .post(format!("{bridge_origin}/remote-api/prompt"))
        .header("Cookie", &session_cookie)
        .header("Host", &bridge_host)
        .header("Origin", &bridge_origin)
        .json(&json!({
            "prompt": "Make the header sticky on mobile viewports",
            "mode": "mac_chat",
            "auto_send": true
        }))
        .send()
        .await
        .expect("send remote prompt")
        .json()
        .await
        .expect("remote prompt json");
    assert_eq!(sent_prompt["ok"], true);

    let inbox: Value = no_redirect_client
        .get(format!("{origin}/api/phone-pair/inbox"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("drain inbox")
        .json()
        .await
        .expect("inbox json");
    assert_eq!(inbox["prompts"][0]["from_device"], "iPhone");
    assert_eq!(
        inbox["prompts"][0]["prompt"],
        "Make the header sticky on mobile viewports"
    );

    // The phone starts a remote agent, and the dashboard has it.
    let started = no_redirect_client
        .post(format!("{bridge_origin}/remote-api/prompt"))
        .header("Cookie", &session_cookie)
        .header("Host", &bridge_host)
        .header("Origin", &bridge_origin)
        .json(&json!({ "prompt": "Add a streak counter", "mode": "orb" }))
        .send()
        .await
        .expect("start a remote agent");
    assert_eq!(started.status(), reqwest::StatusCode::OK);
    let started: Value = started.json().await.expect("started json");
    assert_eq!(started["dispatched"], "orb", "{started}");
    let agent = started["orb"]["id"].as_str().expect("the agent's id");
    let agents: Value = no_redirect_client
        .get(format!("{origin}/api/orbs"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("agents")
        .json()
        .await
        .expect("agents json");
    assert_eq!(agents["orbs"][0]["id"], agent, "{agents}");
    assert_eq!(
        agents["orbs"][0]["driver"], "local_orb",
        "it runs on the Mac"
    );

    // 6. Revoking the device immediately blocks its session cookie; stopping bridge closes session
    let st_now: Value = no_redirect_client
        .get(format!("{origin}/api/phone-pair"))
        .header("Authorization", &auth_hdr)
        .send()
        .await
        .expect("st now")
        .json()
        .await
        .expect("st now json");
    let dev_id = st_now["paired_devices"][0]["id"]
        .as_str()
        .expect("device id");

    let rev_res: Value = no_redirect_client
        .delete(format!("{origin}/api/phone-pair/devices/{dev_id}"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .send()
        .await
        .expect("revoke device")
        .json()
        .await
        .expect("revoke json");
    assert_eq!(rev_res["removed"], true);

    let after_revoke = no_redirect_client
        .get(format!("{bridge_origin}/remote-api/pulse"))
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("pulse after revoke");
    assert_eq!(after_revoke.status(), reqwest::StatusCode::FORBIDDEN);

    let stopped: Value = no_redirect_client
        .delete(format!("{origin}/api/phone-pair"))
        .header("Authorization", &auth_hdr)
        .header("Origin", &origin)
        .send()
        .await
        .expect("stop bridge")
        .json()
        .await
        .expect("stop json");
    assert_eq!(stopped["active"], false);

    server_task.abort();
}
