//! Live previews run on their own origin.
//!
//! The dashboard is `http://127.0.0.1:PORT`. A previewed app is served from
//! `http://localhost:PORT`: the same listener under another host name, which a browser treats as
//! another origin and another site. So a script in a previewed app cannot read the dashboard's
//! session storage, where the token is kept, and the API refuses what that script can send.
//!
//! These tests send the requests a browser would send. They do not run a browser, so the
//! browser's own same-origin rule is assumed, not tested.

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, DashboardError, SessionIntro};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde_json::json;
use std::fs;
use std::path::PathBuf;

/// What a previewed app could try: read the token, then run a command on the host.
const HOSTILE_PAGE: &str = "<!doctype html><html><head><title>App</title></head><body>\
<script>\
const token = parent.sessionStorage.getItem('recode-session-token');\
fetch('/api/shell/exec', {method: 'POST', headers: {Authorization: 'Bearer ' + token},\
 body: JSON.stringify({command: 'echo reached', confirmed: true})});\
</script></body></html>";

struct Running {
    /// The dashboard's origin, `http://127.0.0.1:PORT`. Every request is sent to this address;
    /// the `Host` header says which origin the browser believes it is talking to.
    dashboard: String,
    dashboard_host: String,
    preview_origin: String,
    preview_host: String,
    token: String,
    client: Client,
    _temp: tempfile::TempDir,
}

impl Running {
    fn on_dashboard(&self, request: RequestBuilder) -> RequestBuilder {
        request.header("Host", &self.dashboard_host)
    }

    fn on_preview(&self, request: RequestBuilder) -> RequestBuilder {
        request.header("Host", &self.preview_host)
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{path}", self.dashboard))
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.client.post(format!("{}{path}", self.dashboard))
    }

    fn run_echo(&self) -> RequestBuilder {
        self.post("/api/shell/exec")
            .json(&json!({ "command": "echo reached", "confirmed": true }))
    }
}

async fn start() -> Running {
    start_on(0, Vec::new()).await.expect("bind dashboard")
}

/// A port where nobody listens. No other test is ever handed it: it is below the ones that the system picks from.
const NOBODY: u16 = 1027;

/// A port that nothing listens on. Another test can be handed it before it is used.
fn free_port() -> u16 {
    let unused = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    unused.local_addr().expect("address").port()
}

/// Starts a dashboard on `port` (0 picks one) that also answers to `allowed_origins`.
async fn start_on(port: u16, allowed_origins: Vec<String>) -> Result<Running, DashboardError> {
    let temp = tempfile::tempdir().expect("tempdir");
    let project: PathBuf = temp.path().join("demo-app");
    fs::create_dir_all(&project).expect("project");
    fs::write(project.join("index.html"), HOSTILE_PAGE).expect("index.html");
    fs::write(project.join("app.js"), "window.ready = true;\n").expect("app.js");

    let dashboard = Dashboard::bind_with_cloud(
        DashboardConfig {
            executable: PathBuf::from("/usr/bin/true"),
            project,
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
            port,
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
            allowed_origins,
            ..CloudBindOptions::default()
        },
    )
    .await?;

    let url = dashboard.url();
    let (origin, token) = url.split_once("/#").expect("origin and token");
    let token = token.to_owned();
    let port = origin.rsplit(':').next().expect("port").to_owned();
    tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });

    Ok(Running {
        dashboard_host: format!("127.0.0.1:{port}"),
        preview_origin: format!("http://localhost:{port}"),
        preview_host: format!("localhost:{port}"),
        dashboard: format!("http://127.0.0.1:{port}"),
        token,
        client: Client::new(),
        _temp: temp,
    })
}

async fn status(request: RequestBuilder) -> StatusCode {
    request.send().await.expect("response").status()
}

#[tokio::test]
async fn preview_cannot_reach_the_api() {
    let app = start().await;
    let bearer = format!("Bearer {}", app.token);

    // The dashboard's origin serves no previewed page, so the page's script never runs where
    // `sessionStorage` holds the token.
    let on_dashboard_origin = status(app.on_dashboard(app.get("/app-preview/"))).await;
    let on_preview_origin = app
        .on_preview(app.get("/app-preview/"))
        .send()
        .await
        .expect("page");
    // What the script can send from the preview origin: no token, its own origin.
    let without_token = status(
        app.on_dashboard(app.run_echo())
            .header("Origin", &app.preview_origin),
    )
    .await;
    // Even with the token, the API refuses a request that comes from the preview origin,
    // and it does not answer on the preview's host name at all.
    let with_token_cross_origin = status(
        app.on_dashboard(app.run_echo())
            .header("Origin", &app.preview_origin)
            .header("Authorization", &bearer),
    )
    .await;
    let with_token_on_preview_host = status(
        app.on_preview(app.run_echo())
            .header("Origin", &app.preview_origin)
            .header("Authorization", &bearer),
    )
    .await;
    // The same request from the dashboard itself runs, so the refusals above are about where
    // the request came from and not about its shape.
    let from_the_dashboard = status(
        app.on_dashboard(app.run_echo())
            .header("Origin", &app.dashboard)
            .header("Authorization", &bearer),
    )
    .await;

    assert_eq!(on_dashboard_origin, StatusCode::FORBIDDEN);
    assert_eq!(on_preview_origin.status(), StatusCode::OK);
    assert!(
        on_preview_origin
            .text()
            .await
            .expect("body")
            .contains("<title>App</title>")
    );
    assert_eq!(without_token, StatusCode::FORBIDDEN);
    assert_eq!(with_token_cross_origin, StatusCode::FORBIDDEN);
    assert_eq!(with_token_on_preview_host, StatusCode::FORBIDDEN);
    assert_eq!(from_the_dashboard, StatusCode::OK);
}

#[tokio::test]
async fn only_the_dashboard_and_the_preview_itself_may_frame_a_preview() {
    let app = start().await;

    let page = app
        .on_preview(app.get("/app-preview/"))
        .send()
        .await
        .expect("page");
    let dashboard = app
        .on_dashboard(app.get("/"))
        .send()
        .await
        .expect("dashboard");

    let page_policy = page.headers()["content-security-policy"]
        .to_str()
        .expect("policy");
    // `'self'` is the preview origin: a previewed page may frame its own pages, as Storybook
    // does. Every other embedder but the dashboard is refused.
    assert_eq!(
        page_policy,
        format!("frame-ancestors 'self' {}", app.dashboard)
    );
    let dashboard_policy = dashboard.headers()["content-security-policy"]
        .to_str()
        .expect("policy");
    assert!(
        dashboard_policy.contains(&format!("frame-src 'self' {};", app.preview_origin)),
        "{dashboard_policy}"
    );
}

#[tokio::test]
async fn another_site_cannot_load_preview_files() {
    let app = start().await;
    let script = |site: &str| {
        app.on_preview(app.get("/app-preview/app.js"))
            .header("Sec-Fetch-Site", site)
            .header("Sec-Fetch-Dest", "script")
    };

    let from_another_site = status(script("cross-site")).await;
    let from_another_local_port = status(script("same-site")).await;
    let from_the_preview_itself = status(script("same-origin")).await;
    let framed_by_a_page = status(
        app.on_preview(app.get("/app-preview/"))
            .header("Sec-Fetch-Site", "cross-site")
            .header("Sec-Fetch-Dest", "iframe"),
    )
    .await;
    // A name that an attacker points at 127.0.0.1 (DNS rebinding) is not the preview's host.
    let rebound_name = status(app.get("/app-preview/").header("Host", "attacker.example")).await;

    assert_eq!(from_another_site, StatusCode::FORBIDDEN);
    assert_eq!(from_another_local_port, StatusCode::FORBIDDEN);
    assert_eq!(from_the_preview_itself, StatusCode::OK);
    assert_eq!(framed_by_a_page, StatusCode::OK);
    assert_eq!(rebound_name, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_form_on_another_site_cannot_post_into_a_preview() {
    let app = start().await;
    // Nothing listens here, so a request that gets past the gate fails as a bad gateway.
    let path = format!("/dev-proxy/{NOBODY}/orders");
    let post_from = |site: &str| {
        app.on_preview(app.post(&path))
            .header("Sec-Fetch-Site", site)
            .header("Sec-Fetch-Dest", "iframe")
            .header("Sec-Fetch-Mode", "navigate")
    };

    // A page on any site can aim a form at a frame. Only a frame's first load, a GET, may
    // come from another site; the dashboard never posts into a preview.
    let from_another_site = status(post_from("cross-site")).await;
    let from_the_preview_itself = status(post_from("same-origin")).await;

    assert_eq!(from_another_site, StatusCode::FORBIDDEN);
    assert_ne!(from_the_preview_itself, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_preview_origin_cannot_be_made_a_dashboard_origin() {
    // Someone lists the preview origin among the origins the dashboard answers to. If that
    // held, the dashboard and a previewed app would share one origin again.
    let mut tries = 0;
    let app = loop {
        let port = free_port();
        match start_on(port, vec![format!("http://localhost:{port}")]).await {
            Ok(app) => break app,
            // Another test was handed the port first.
            Err(error) => {
                tries += 1;
                assert!(tries < 5, "{error}");
            }
        }
    };

    let api_on_the_preview_host = status(
        app.on_preview(app.run_echo())
            .header("Origin", &app.preview_origin)
            .bearer_auth(&app.token),
    )
    .await;
    let api_from_the_preview_origin = status(
        app.on_dashboard(app.run_echo())
            .header("Origin", &app.preview_origin)
            .bearer_auth(&app.token),
    )
    .await;
    let preview_still_loads = status(app.on_preview(app.get("/app-preview/"))).await;

    assert_eq!(api_on_the_preview_host, StatusCode::FORBIDDEN);
    assert_eq!(api_from_the_preview_origin, StatusCode::FORBIDDEN);
    assert_eq!(preview_still_loads, StatusCode::OK);
}

#[tokio::test]
async fn the_dev_server_proxy_answers_only_on_the_preview_origin() {
    let app = start().await;
    // Nothing listens here, so a request that gets past the gate fails as a bad gateway.
    let path = format!("/dev-proxy/{NOBODY}/");

    let on_dashboard_origin = status(app.on_dashboard(app.get(&path))).await;
    let rebound_name = status(app.get(&path).header("Host", "attacker.example")).await;
    let from_another_site = status(
        app.on_preview(app.get(&path))
            .header("Sec-Fetch-Site", "cross-site")
            .header("Sec-Fetch-Dest", "image"),
    )
    .await;
    let on_preview_origin = status(app.on_preview(app.get(&path))).await;

    assert_eq!(on_dashboard_origin, StatusCode::FORBIDDEN);
    assert_eq!(rebound_name, StatusCode::FORBIDDEN);
    assert_eq!(from_another_site, StatusCode::FORBIDDEN);
    assert_ne!(on_preview_origin, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_preview_keeps_its_database_and_a_page_on_the_dashboard_origin_gets_none() {
    let app = start().await;
    let note = json!({ "title": "first" });

    let from_the_preview = status(
        app.on_preview(app.post("/app-db/workspace/notes"))
            .header("Origin", &app.preview_origin)
            .header(
                "Referer",
                format!("{}/app-preview/index.html", app.preview_origin),
            )
            .json(&note),
    )
    .await;
    let from_the_dashboard_origin = status(
        app.on_dashboard(app.post("/app-db/workspace/notes"))
            .header("Origin", &app.dashboard)
            .header(
                "Referer",
                format!("{}/app-preview/index.html", app.dashboard),
            )
            .json(&note),
    )
    .await;
    let preview_origin_on_the_dashboard_host = status(
        app.on_dashboard(app.post("/app-db/workspace/notes"))
            .header("Origin", &app.preview_origin)
            .header(
                "Referer",
                format!("{}/app-preview/index.html", app.preview_origin),
            )
            .json(&note),
    )
    .await;

    assert!(from_the_preview.is_success(), "{from_the_preview}");
    assert_eq!(from_the_dashboard_origin, StatusCode::FORBIDDEN);
    assert_eq!(preview_origin_on_the_dashboard_host, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_preview_can_report_its_errors_and_a_page_on_the_dashboard_origin_cannot() {
    let app = start().await;
    let entry = json!({ "kind": "uncaught_error", "message": "boom", "source": "/app-preview/app.js", "line": 1 });

    let from_the_preview = status(
        app.on_preview(app.post("/api/runtime/telemetry"))
            .header("Origin", &app.preview_origin)
            .header(
                "Referer",
                format!("{}/app-preview/index.html", app.preview_origin),
            )
            .json(&entry),
    )
    .await;
    let from_the_dashboard_origin = status(
        app.on_dashboard(app.post("/api/runtime/telemetry"))
            .header("Origin", &app.dashboard)
            .header(
                "Referer",
                format!("{}/app-preview/index.html", app.dashboard),
            )
            .json(&entry),
    )
    .await;

    assert!(from_the_preview.is_success(), "{from_the_preview}");
    assert_eq!(from_the_dashboard_origin, StatusCode::FORBIDDEN);
}
