//! `recode press serve`: page content, the gallery shell and its API, over real loopback HTTP.

use crate::publish::{PAGE, file, first};
use recode_press::{Press, PressError, csp, instance, serve};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;

pub(crate) struct Server {
    pub(crate) data: PathBuf,
    pub(crate) port: u16,
    pub(crate) token: String,
    pub(crate) task: JoinHandle<Result<(), PressError>>,
}

impl Server {
    pub(crate) fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin())
    }

    pub(crate) fn press(&self) -> Press {
        Press::open(&self.data).unwrap()
    }
}

/// Start a server on `data` and wait until it answers.
pub(crate) async fn start(data: &Path) -> Server {
    let task = tokio::spawn(serve::run(data.to_path_buf()));
    let dir = instance::paths(data).dir;
    let deadline = Instant::now() + Duration::from_secs(10);
    let probe = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    loop {
        if let Some(port) = instance::saved_port(&dir) {
            // A port saved by an earlier server may now belong to something that never answers.
            let healthy = probe
                .get(format!("http://127.0.0.1:{port}/healthz"))
                .send()
                .await
                .is_ok_and(|r| r.status() == 200);
            if healthy {
                let token = instance::gallery_token(&dir).unwrap();
                return Server {
                    data: data.to_path_buf(),
                    port,
                    token,
                    task,
                };
            }
        }
        assert!(Instant::now() < deadline, "the server did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Send one request byte for byte, so no client tidies the path first. Returns the status and
/// the raw head.
async fn raw(port: u16, method: &str, path: &str, host: &str) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await.unwrap();
    let reply = String::from_utf8_lossy(&reply).into_owned();
    let head = reply.split("\r\n\r\n").next().unwrap_or("").to_owned();
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, head)
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn publish_page(server: &Server, html: &str) -> String {
    let press = server.press();
    press
        .publish(first("Page", vec![file("index.html", html)]))
        .unwrap()
        .id
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn content_needs_no_token_and_carries_the_sandbox_csp() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, PAGE);
    let reply = client()
        .get(server.url(&format!("/p/{id}/v/1/")))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let headers = reply.headers().clone();
    let policy = headers["content-security-policy"].to_str().unwrap();
    assert_eq!(
        policy,
        csp::content_policy(&server.url(&format!("/p/{id}/")))
    );
    assert!(policy.starts_with("sandbox allow-scripts"));
    assert!(!policy.contains("allow-same-origin"));
    assert_eq!(headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["referrer-policy"], "no-referrer");
    assert_eq!(
        headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert_eq!(reply.text().await.unwrap(), PAGE);
    let named = client()
        .get(server.url(&format!("/p/{id}/v/1/index.html")))
        .send()
        .await
        .unwrap();
    assert_eq!(named.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_route_refuses_a_foreign_host() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, PAGE);
    for path in [
        "/",
        format!("/p/{id}/v/1/").as_str(),
        "/api/pressings",
        "/healthz",
        "/nowhere",
    ] {
        let (status, _) = raw(server.port, "GET", path, "example.ts.net").await;
        assert_eq!(status, 421, "{path}");
        let (status, _) = raw(
            server.port,
            "GET",
            path,
            &format!("localhost:{}", server.port),
        )
        .await;
        assert_eq!(status, 421, "{path} via localhost");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_api_needs_the_token_and_writes_need_the_origin() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, PAGE);
    let list = server.url("/api/pressings");
    assert_eq!(client().get(&list).send().await.unwrap().status(), 401);
    let wrong = client()
        .get(&list)
        .bearer_auth("0".repeat(64))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    let right = client()
        .get(&list)
        .bearer_auth(&server.token)
        .send()
        .await
        .unwrap();
    assert_eq!(right.status(), 200);

    let keep = server.url(&format!("/api/pressings/{id}/keep"));
    for origin in [None, Some("null"), Some("http://evil.example")] {
        let mut request = client().post(&keep).bearer_auth(&server.token);
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        assert_eq!(request.send().await.unwrap().status(), 403, "{origin:?}");
    }
    let allowed = client()
        .post(&keep)
        .bearer_auth(&server.token)
        .header("origin", server.origin())
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn traversal_is_never_served() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, PAGE);
    let host = format!("127.0.0.1:{}", server.port);
    for path in [
        format!("/p/{id}/v/1/%2e%2e/%2e%2e/server.json"),
        format!("/p/{id}/v/1/..%2fgallery.token"),
        format!("/p/{id}/v/1/../../server.json"),
        format!("/p/{id}/v/1/a%5cb"),
        format!("/p/{id}/v/1//etc/passwd"),
        format!("/p/{id}/v/1/%00"),
        format!("/p/{id}/v/0/"),
        format!("/p/{id}/v/x/"),
        "/p/..%2f..%2fserver.json/v/1/".to_owned(),
    ] {
        let (status, _) = raw(server.port, "GET", &path, &host).await;
        assert_eq!(status, 404, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_response_sets_a_cookie() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, PAGE);
    for path in [
        "/",
        "/gallery.js",
        "/healthz",
        "/api/pressings",
        "/nowhere",
        &format!("/p/{id}/v/1/"),
    ] {
        let reply = client()
            .get(server.url(path))
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        assert!(reply.headers().get("set-cookie").is_none(), "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn there_are_no_dashboard_routes() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    for path in ["/api/shell/exec", "/api/session", "/ws"] {
        let reply = client()
            .get(server.url(path))
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 404, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gallery_shell_has_its_policy() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    for path in ["/", "/gallery.css", "/gallery.js", "/gallery-model.js"] {
        let reply = client().get(server.url(path)).send().await.unwrap();
        assert_eq!(reply.status(), 200, "{path}");
        let headers = reply.headers();
        assert_eq!(headers["cache-control"], "no-store", "{path}");
        assert_eq!(headers["x-content-type-options"], "nosniff", "{path}");
        assert!(
            headers["content-security-policy"]
                .to_str()
                .unwrap()
                .starts_with("default-src 'none'; script-src 'self';")
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gallery_serves_the_app_font_and_only_its_own_fonts() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let reply = client()
        .get(server.url("/space-grotesk.woff2"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["content-type"], "font/woff2");
    let body = reply.bytes().await.unwrap();
    assert!(body.starts_with(b"wOF2"), "a WOFF2 file");
    let shell = client().get(server.url("/")).send().await.unwrap();
    let policy = shell.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("font-src 'self';"), "{policy}");
}

#[tokio::test(flavor = "multi_thread")]
async fn theme_is_added_to_the_html_tag() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, "<!DOCTYPE html><html lang=en><p>x</p></html>");
    let page = |theme: &str| {
        client()
            .get(server.url(&format!("/p/{id}/v/1/?theme={theme}")))
            .send()
    };
    let dark = page("dark").await.unwrap().text().await.unwrap();
    assert_eq!(
        dark,
        "<!DOCTYPE html><html data-theme=\"dark\" lang=en><p>x</p></html>"
    );
    let light = page("light").await.unwrap().text().await.unwrap();
    assert!(
        light.contains("<html data-theme=\"light\" lang=en>"),
        "{light}"
    );
    let other = page("%22%3E%3Cscript%3E")
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(other, "<!DOCTYPE html><html lang=en><p>x</p></html>");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_pressing_is_404() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, PAGE);
    let press = server.press();
    press
        .confirm_delete(&recode_press::PressingId::parse(&id).unwrap(), 1)
        .unwrap();
    let reply = client()
        .get(server.url(&format!("/p/{id}/v/1/")))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 404);
    let detail = client()
        .get(server.url(&format!("/api/pressings/{id}")))
        .bearer_auth(&server.token)
        .send()
        .await
        .unwrap();
    assert_eq!(detail.status(), 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_carries_counts_and_recent() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    for _ in 0..10 {
        publish_page(&server, PAGE);
    }
    let reply = client()
        .get(server.url("/api/pressings"))
        .bearer_auth(&server.token)
        .send()
        .await
        .unwrap();
    let body: Value = reply.json().await.unwrap();
    assert_eq!(body["pressings"].as_array().unwrap().len(), 10);
    assert_eq!(body["counts"], json!({"all": 10, "page": 10}));
    assert_eq!(body["recent"].as_array().unwrap().len(), 8);
    assert!(body["recent"][0]["title"].is_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_publishes_as_you() {
    use base64::Engine;
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let encoded = base64::engine::general_purpose::STANDARD.encode(PAGE);
    let reply = client()
        .post(server.url("/api/pressings"))
        .bearer_auth(&server.token)
        .header("origin", server.origin())
        .json(&json!({"title": "Dropped", "files": [{"path": "index.html", "base64": encoded}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let published: Value = reply.json().await.unwrap();
    let detail: Value = client()
        .get(server.url(&format!(
            "/api/pressings/{}",
            published["id"].as_str().unwrap()
        )))
        .bearer_auth(&server.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["versions"][0]["author"], "you (gallery)");
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_answers_after_a_publish() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let first_wait: Value = client()
        .get(server.url("/api/wait?since=-1"))
        .bearer_auth(&server.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let since = first_wait["data_version"].as_i64().unwrap();
    let started = Instant::now();
    let waiting = client()
        .get(server.url(&format!("/api/wait?since={since}")))
        .bearer_auth(&server.token)
        .send();
    let publisher = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        publish_page(&server, PAGE);
    };
    let (reply, ()) = tokio::join!(waiting, publisher);
    let body: Value = reply.unwrap().json().await.unwrap();
    assert_ne!(body["data_version"].as_i64().unwrap(), since);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_the_server_and_removes_server_json() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let reply = client()
        .post(server.url("/api/stop"))
        .bearer_auth(&server.token)
        .header("origin", server.origin())
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let ended = tokio::time::timeout(Duration::from_secs(5), server.task).await;
    ended.expect("the server stopped").unwrap().unwrap();
    assert!(!instance::paths(data.path()).server_json.exists());
    assert!(instance::running(data.path()).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_may_connect_only_to_its_own_files() {
    // WebKit matches `connect-src 'self'` against nothing for a sandboxed page, whose origin is
    // opaque, so `fetch("data.json")` failed there. The policy names the pressing's own folder.
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let id = publish_page(&server, PAGE);
    let reply = client()
        .get(server.url(&format!("/p/{id}/v/1/")))
        .send()
        .await
        .unwrap();
    let policy = reply.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_owned();
    let own = server.url(&format!("/p/{id}/"));
    assert!(policy.contains(&format!("connect-src {own};")), "{policy}");
    assert!(!policy.contains("connect-src 'self'"), "{policy}");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_under_p_ever_redirects() {
    // A page's policy holds its loads to its own folder by path, and browsers stop matching the
    // path after a redirect. So no answer under /p/ may be one.
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let press = server.press();
    let id = press
        .publish(first(
            "Page",
            vec![file("index.html", PAGE), file("sub/x.css", "p {}")],
        ))
        .unwrap()
        .id
        .to_string();
    let paths = [
        format!("/p/{id}/v/1"),
        format!("/p/{id}/v/1/"),
        format!("/p/{id}/v/1/index.html"),
        format!("/p/{id}/v/1/sub"),
        format!("/p/{id}/v/1/sub/"),
        format!("/p/{id}/v/1/sub/x.css"),
        format!("/p/{id}/v/1/missing.css"),
        format!("/p/{id}/v/1/%2e%2e/"),
        format!("/p/{id}/v/2/"),
        format!("/p/{id}/v/01/"),
        format!("/p/{id}/v/"),
        format!("/p/{id}/v"),
        format!("/p/{id}/"),
        format!("/p/{id}"),
        "/p//v/1/".to_owned(),
        "/p/".to_owned(),
        "/p".to_owned(),
    ];
    let host = format!("127.0.0.1:{}", server.port);
    for path in &paths {
        for method in ["GET", "HEAD", "POST"] {
            let (status, head) = raw(server.port, method, path, &host).await;
            assert!(
                !(300..400).contains(&status),
                "{method} {path} answered {status}:\n{head}"
            );
            assert!(
                !head.to_ascii_lowercase().contains("\r\nlocation:"),
                "{method} {path} sent a Location:\n{head}"
            );
        }
    }
    let (status, _) = raw(server.port, "GET", &format!("/p/{id}/v/1"), &host).await;
    assert_eq!(status, 404, "the folder without its slash");
}
