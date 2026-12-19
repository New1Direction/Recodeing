//! Loopback HTTP end-to-end tests for project image and E2E video streaming (`/api/media/*`),
//! including ticket auth, symlink/secret-path blocking, RFC 9110 `206 Partial Content` byte
//! ranges, and recent E2E artifact discovery.

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

#[tokio::test]
async fn media_ticket_range_streaming_and_recent_e2e_discovery() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("project");
    fs::create_dir_all(project.join("test-results/login")).expect("mkdir test-results");
    fs::create_dir_all(project.join(".recode/captures")).expect("mkdir captures");
    fs::create_dir_all(project.join(".ssh")).expect("mkdir .ssh");

    let video_bytes = b"0123456789abcdefWEBPVIDEO";
    fs::write(project.join("test-results/login/video.webm"), video_bytes).expect("write video");
    fs::write(
        project.join("test-results/login/test-failed-1.png"),
        b"PNGDATA",
    )
    .expect("write png");
    fs::write(project.join(".recode/captures/e2e.mp4"), b"MP4BYTES").expect("write mp4");
    fs::write(project.join(".recode/settings.json"), b"{}").expect("write settings");
    fs::write(project.join(".ssh/id_rsa.png"), b"secret").expect("write secret");

    #[cfg(unix)]
    {
        let outside = temp.path().join("outside.webm");
        fs::write(&outside, b"outside").expect("write outside");
        std::os::unix::fs::symlink(&outside, project.join("test-results/login/escape.webm"))
            .expect("symlink");
    }

    let dashboard = Dashboard::bind_with_cloud(
        DashboardConfig {
            executable: PathBuf::from("/usr/bin/true"),
            project: project.clone(),
            child_args: Vec::new(),
            intro: SessionIntro {
                mode: "demo".to_string(),
                provider: Some("fixture".to_string()),
                model: Some("fixture-http".to_string()),
                gate: "ask".to_string(),
                booth: "off".to_string(),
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

    let server_task = tokio::spawn(async move {
        let _ = dashboard.serve().await;
    });

    let client = reqwest::Client::new();

    // 1. Static script asset is served cleanly.
    let js_res = client
        .get(format!("{origin}/chat-media.js"))
        .send()
        .await
        .expect("get chat-media.js");
    assert_eq!(js_res.status(), reqwest::StatusCode::OK);

    // 2. Unauthenticated ticket requests fail closed (403).
    let unauth = client
        .post(format!("{origin}/api/media/ticket"))
        .json(&json!({ "path": "test-results/login/video.webm" }))
        .send()
        .await
        .expect("unauth post");
    assert_eq!(unauth.status(), reqwest::StatusCode::FORBIDDEN);

    // 3. Sensitive, traversal, and symlinked paths are rejected.
    for (bad_path, expected) in [
        ("../outside.webm", reqwest::StatusCode::BAD_REQUEST),
        (".ssh/id_rsa.png", reqwest::StatusCode::FORBIDDEN),
        (".recode/settings.json", reqwest::StatusCode::FORBIDDEN),
        (
            "test-results/login/escape.webm",
            reqwest::StatusCode::NOT_FOUND,
        ),
    ] {
        let res = client
            .post(format!("{origin}/api/media/ticket"))
            .header("Authorization", format!("Bearer {token}"))
            .header("Origin", &origin)
            .json(&json!({ "path": bad_path }))
            .send()
            .await
            .expect("bad ticket post");
        assert_eq!(res.status(), expected, "path {bad_path}");
    }

    // 4. Valid ticket mints a stream URL supporting full 200 OK and 206 Partial Content ranges.
    let ticket_res = client
        .post(format!("{origin}/api/media/ticket"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Origin", &origin)
        .json(&json!({ "path": "./test-results/login/video.webm" }))
        .send()
        .await
        .expect("valid ticket post");
    assert_eq!(ticket_res.status(), reqwest::StatusCode::OK);
    let body: Value = ticket_res.json().await.expect("ticket json");
    assert_eq!(body["ok"], true);
    assert_eq!(body["kind"], "video");
    assert_eq!(body["mime"], "video/webm");
    let stream_path = body["url"].as_str().expect("stream url");

    // Full GET -> 200 OK
    let full_res = client
        .get(format!("{origin}{stream_path}"))
        .send()
        .await
        .expect("full stream get");
    assert_eq!(full_res.status(), reqwest::StatusCode::OK);
    assert_eq!(
        full_res
            .headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    let full_body = full_res.bytes().await.expect("full bytes");
    assert_eq!(full_body.as_ref(), video_bytes);

    // WebKit initial probe: Range: bytes=0-1 -> 206 Partial Content
    let probe_res = client
        .get(format!("{origin}{stream_path}"))
        .header("Range", "bytes=0-1")
        .send()
        .await
        .expect("probe range get");
    assert_eq!(probe_res.status(), reqwest::StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        probe_res
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 0-1/25")
    );
    assert_eq!(
        probe_res.bytes().await.expect("probe bytes").as_ref(),
        b"01"
    );

    // Mid-stream scrub: Range: bytes=10-15 -> 206 Partial Content
    let mid_res = client
        .get(format!("{origin}{stream_path}"))
        .header("Range", "bytes=10-15")
        .send()
        .await
        .expect("mid range get");
    assert_eq!(mid_res.status(), reqwest::StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        mid_res
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 10-15/25")
    );
    assert_eq!(
        mid_res.bytes().await.expect("mid bytes").as_ref(),
        b"abcdef"
    );

    // Invalid range -> 416 Range Not Satisfiable
    let bad_range = client
        .get(format!("{origin}{stream_path}"))
        .header("Range", "bytes=999-1000")
        .send()
        .await
        .expect("bad range get");
    assert_eq!(
        bad_range.status(),
        reqwest::StatusCode::RANGE_NOT_SATISFIABLE
    );

    // Cross-site fetch attempt -> 403 Forbidden
    let cross_site = client
        .get(format!("{origin}{stream_path}"))
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .expect("cross-site get");
    assert_eq!(cross_site.status(), reqwest::StatusCode::FORBIDDEN);

    // 5. Recent E2E artifact discovery returns videos and screenshots prioritized cleanly.
    let recent_res = client
        .post(format!("{origin}/api/media/recent"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Origin", &origin)
        .json(&json!({ "since_ms": 1 }))
        .send()
        .await
        .expect("recent media post");
    assert_eq!(recent_res.status(), reqwest::StatusCode::OK);
    let recent_json: Value = recent_res.json().await.expect("recent json");
    let items = recent_json["items"].as_array().expect("items array");
    assert_eq!(items.len(), 3);
    let paths: Vec<&str> = items
        .iter()
        .filter_map(|item| item["path"].as_str())
        .collect();
    assert!(paths.contains(&"test-results/login/video.webm"));
    assert!(paths.contains(&"test-results/login/test-failed-1.png"));
    assert!(paths.contains(&".recode/captures/e2e.mp4"));

    server_task.abort();
}
