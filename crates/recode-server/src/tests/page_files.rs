//! The page's own files: every one is served, from the binary or from the live UI folder, with the same headers.

use super::{spawn_test_server, test_state};
use crate::page_files::SCRIPT;
use crate::{Shared, apply_security_headers, live_ui, page_script};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use serde_json::Value;
use std::sync::Arc;

fn csp_of(state: &Shared) -> String {
    let mut response = StatusCode::OK.into_response();
    apply_security_headers(&mut response, state);
    response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
        .to_owned()
}

#[test]
fn frame_src_names_the_pressings_origin_when_set() {
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.config.pressings_origin = Some("http://127.0.0.1:4567".into());
    assert!(
        csp_of(&state).contains("frame-src 'self' http://localhost:1234 http://127.0.0.1:4567;"),
        "{}",
        csp_of(&state)
    );
    state.config.pressings_origin = Some("http://evil.example; script-src *".into());
    assert!(
        csp_of(&state).contains("frame-src 'self' http://localhost:1234;"),
        "{}",
        csp_of(&state)
    );
}

#[test]
fn frame_src_is_self_only_without_pressings() {
    let state = test_state("demo", None);
    assert!(
        csp_of(&state).contains("frame-src 'self' http://localhost:1234;"),
        "{}",
        csp_of(&state)
    );
}

#[tokio::test]
async fn every_file_the_page_loads_is_served() {
    let state = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    let (base, _token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    let html = include_str!("../../ui/index.html");
    let mut paths = std::collections::BTreeSet::new();
    for marker in ["href=\"/", "src=\"/"] {
        for (start, _) in html.match_indices(marker) {
            let rest = &html[start + marker.len() - 1..];
            if let Some(end) = rest.find('"') {
                paths.insert(&rest[..end]);
            }
        }
    }
    assert!(paths.contains("/appearance-panel.css") && paths.contains("/hover.css"));
    // On-demand Swarms UI assets must also stay served cleanly.
    paths.insert("/swarms.js");
    paths.extend(["/swarms.css", "/swarms-flow.js", "/jam.js", "/jam.css"]);
    let mut missing = Vec::new();
    for path in paths {
        let status = client
            .get(format!("{base}{path}"))
            .send()
            .await
            .unwrap()
            .status();
        if status != StatusCode::OK {
            missing.push(format!("{path} -> {status}"));
        }
    }
    assert!(
        missing.is_empty(),
        "the page loads files the server does not serve: {missing:?}"
    );
    server.abort();
}

#[tokio::test]
async fn live_ui_serves_page_files_from_the_folder_on_every_load() {
    let temp = tempfile::tempdir().unwrap();
    let ui = temp.path().join("ui");
    std::fs::create_dir_all(ui.join("dashboard")).unwrap();
    std::fs::write(ui.join("index.html"), "<!doctype html><title>live</title>").unwrap();
    for part in page_script::PARTS {
        std::fs::write(ui.join(part), format!("// {part}\n")).unwrap();
    }
    std::fs::write(ui.join("dashboard.css"), "body { color: red; }").unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.config.ui_dir = live_ui::ui_dir_from(Some(ui.as_os_str())).unwrap();
    let (base, _token, _server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    let get = |path: &str| client.get(format!("{base}{path}")).send();

    let css = get("/dashboard.css").await.unwrap();
    assert_eq!(css.status(), StatusCode::OK);
    assert_eq!(css.headers()["content-type"], "text/css; charset=utf-8");
    assert_eq!(css.headers()["cache-control"], "no-store");
    assert_eq!(css.text().await.unwrap(), "body { color: red; }");

    // An edit shows on the next load: no rebuild, no restart.
    std::fs::write(ui.join("dashboard.css"), "body { color: blue; }").unwrap();
    let css = get("/dashboard.css").await.unwrap().text().await.unwrap();
    assert_eq!(css, "body { color: blue; }");
    let page = get("/").await.unwrap().text().await.unwrap();
    assert_eq!(page, "<!doctype html><title>live</title>");

    // The page's script is put together from its parts, as they are now.
    std::fs::write(ui.join(page_script::PARTS[1]), "// changed\n").unwrap();
    let script = get("/dashboard.js").await.unwrap().text().await.unwrap();
    assert!(script.starts_with("// dashboard/01-start.js\n// changed\n// dashboard/03-"));

    // A file missing from the folder is an error the page shows, never the built-in copy.
    let missing = get("/material.css").await.unwrap();
    assert_eq!(missing.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(missing.text().await.unwrap().contains("live_ui_missing"));

    let auth: Value = get("/api/auth").await.unwrap().json().await.unwrap();
    assert_eq!(auth["live_ui"], true);
}

#[tokio::test]
async fn without_live_ui_the_built_in_page_files_are_served() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, _token, _server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    let css = client
        .get(format!("{base}/dashboard.css"))
        .send()
        .await
        .unwrap();
    assert_eq!(css.status(), StatusCode::OK);
    assert!(
        css.text()
            .await
            .unwrap()
            .contains("#timeline:focus-visible")
    );
    let auth: Value = client
        .get(format!("{base}/api/auth"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(auth["live_ui"], false);
}

#[tokio::test]
async fn assets_serve_wasm_and_webgpu_with_valid_mime_and_csp() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, _token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    for path in [
        "/dollars.js",
        "/webgpu.js",
        "/browser_linux.js",
        "/browser_os.js",
        "/wasm/recode_wasm.js",
    ] {
        let res = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "failed fetching {path}");
        let csp = res
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval'"));
    }

    let wasm_res = client
        .get(format!("{base}/wasm/recode_wasm_bg.wasm"))
        .send()
        .await
        .unwrap();
    assert_eq!(wasm_res.status(), StatusCode::OK);
    assert_eq!(
        wasm_res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/wasm")
    );
    let wasm_bytes = wasm_res.bytes().await.unwrap();
    assert!(
        wasm_bytes.starts_with(b"\0asm"),
        "expected valid Wasm magic header"
    );

    let mf_res = client
        .get(format!("{base}/manifest.webmanifest"))
        .send()
        .await
        .unwrap();
    assert_eq!(mf_res.status(), StatusCode::OK);
    let mf_json: Value = mf_res.json().await.unwrap();
    assert_eq!(mf_json["name"], "Recodeing");

    let orb_res = client.get(format!("{base}/orb.png")).send().await.unwrap();
    assert_eq!(orb_res.status(), StatusCode::OK);
    assert_eq!(
        orb_res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    let orb_bytes = orb_res.bytes().await.unwrap();
    assert!(
        orb_bytes.starts_with(b"\x89PNG"),
        "expected valid PNG magic header"
    );

    let font_res = client
        .get(format!("{base}/space-grotesk.woff2"))
        .send()
        .await
        .unwrap();
    assert_eq!(font_res.status(), StatusCode::OK);
    assert_eq!(
        font_res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("font/woff2")
    );
    let font_bytes = font_res.bytes().await.unwrap();
    assert!(
        font_bytes.starts_with(b"wOF2"),
        "expected valid WOFF2 magic header"
    );

    server.abort();
}

#[tokio::test]
async fn assets_serve_precompressed_gzip_and_preserve_security_headers() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, _token, server) = spawn_test_server(state).await;
    let raw_client = reqwest::Client::builder().no_gzip().build().unwrap();

    let raw_res = raw_client
        .get(format!("{base}/dashboard.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(raw_res.status(), StatusCode::OK);
    assert!(
        raw_res
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .is_none()
    );
    let raw_bytes = raw_res.bytes().await.unwrap();
    assert_eq!(raw_bytes.as_ref(), SCRIPT.raw);

    let gz_res = raw_client
        .get(format!("{base}/dashboard.js"))
        .header(reqwest::header::ACCEPT_ENCODING, "gzip, deflate")
        .send()
        .await
        .unwrap();
    assert_eq!(gz_res.status(), StatusCode::OK);
    assert_eq!(
        gz_res
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert_eq!(
        gz_res
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert!(
        gz_res
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|csp| csp.contains("script-src 'self' 'wasm-unsafe-eval'"))
    );
    assert!(
        gz_res
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .is_some()
    );
    let etag = gz_res
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    let gz_bytes = gz_res.bytes().await.unwrap();
    assert!(
        gz_bytes.len() * 3 < raw_bytes.len(),
        "expected >=3x gzip ratio on dashboard.js"
    );
    let mut decoder = flate2::read::GzDecoder::new(gz_bytes.as_ref());
    let mut decoded = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut decoded).unwrap();
    assert_eq!(decoded.as_slice(), SCRIPT.raw);

    let not_mod_res = raw_client
        .get(format!("{base}/dashboard.js"))
        .header(reqwest::header::IF_NONE_MATCH, etag)
        .send()
        .await
        .unwrap();
    assert_eq!(not_mod_res.status(), StatusCode::NOT_MODIFIED);

    server.abort();
}
