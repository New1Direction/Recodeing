//! Integration tests for capability-gated plugins HTTP API, CSP isolation, and SHA-256 grants.

use crate::tests::{spawn_test_server, temp_dirs, test_state};
use recode_press::plugin::PLUGIN_SCHEMA;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

async fn start() -> (
    tempfile::TempDir,
    String,
    String,
    tokio::task::JoinHandle<()>,
) {
    let tmp = tempfile::tempdir().unwrap();
    let mut st = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    st.dirs_override = Some(temp_dirs(&tmp.path().join("recode-home")));
    let (base, token, server) = spawn_test_server(st).await;
    (tmp, base, token, server)
}

async fn api_call(
    base: &str,
    token: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut req = client
        .request(method.clone(), format!("{base}{path}"))
        .bearer_auth(token);
    if method != reqwest::Method::GET {
        req = req.header("Origin", base);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send().await.unwrap();
    let status = resp.status();
    let val = resp.json::<Value>().await.unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn full_stack_plugin_lifecycle_capability_gate_and_csp() {
    let (tmp, base, token, server) = start().await;
    let src = tmp.path().join("my-plugin");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("plugin.json"),
        serde_json::to_vec_pretty(&json!({
            "schema": PLUGIN_SCHEMA,
            "id": "demo.notes",
            "version": "1.0.0",
            "title": "Demo Notes",
            "ui": { "entry": "index.html", "mount": "rail_item" },
            "capabilities": ["storage", "network:api.github.com"]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        src.join("index.html"),
        "<!DOCTYPE html><script src=\"_sdk.js\"></script><p>v1</p>",
    )
    .unwrap();

    // 1. Install without approving capabilities -> storage RPC denied (403).
    let (st, inst) = api_call(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/install",
        Some(json!({ "dir": src.display().to_string(), "enable": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inst}");
    let sha1 = inst["plugin"]["bundle_sha256"].as_str().unwrap().to_owned();
    assert_eq!(inst["plugin"]["needs_approval"], true);

    let (st, denied) = api_call(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/demo.notes/rpc",
        Some(json!({ "method": "storage.kv.set", "params": { "key": "k", "value": 1 } })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied["error"], "capability_not_granted");

    // CSP before approving `network:api.github.com` must NOT include api.github.com.
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .get(format!("{base}/plugin/demo.notes/{sha1}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let csp_before = resp
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(!csp_before.contains("api.github.com"), "{csp_before}");

    // 2. Approve `storage` + `network:api.github.com` -> RPC works & CSP allows api.github.com.
    let (st, granted) = api_call(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/demo.notes/grants",
        Some(json!({ "approve": ["storage", "network:api.github.com"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{granted}");
    assert_eq!(granted["plugin"]["needs_approval"], false);

    let (st, saved) = api_call(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/demo.notes/rpc",
        Some(json!({ "method": "storage.kv.set", "params": { "key": "k", "value": "hello" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{saved}");

    let (st, got) = api_call(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/demo.notes/rpc",
        Some(json!({ "method": "storage.kv.get", "params": { "key": "k" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{got}");
    assert_eq!(got["result"]["value"], "hello");

    let resp = client
        .get(format!("{base}/plugin/demo.notes/{sha1}/"))
        .send()
        .await
        .unwrap();
    let csp_after = resp
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(csp_after.contains("https://api.github.com"), "{csp_after}");

    // 3. Edit bundle & reload -> SHA-256 changes -> grants invalidated (fail-closed).
    std::fs::write(src.join("index.html"), "<!DOCTYPE html><p>v2</p>").unwrap();
    let (st, rel) = api_call(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/demo.notes/reload",
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rel}");
    assert_ne!(rel["plugin"]["bundle_sha256"].as_str().unwrap(), sha1);
    assert_eq!(rel["plugin"]["needs_approval"], true);

    let (st, denied2) = api_call(
        &base,
        &token,
        reqwest::Method::POST,
        "/api/plugins/demo.notes/rpc",
        Some(json!({ "method": "storage.kv.get", "params": { "key": "k" } })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied2}");

    // 4. Unvalidated/injected `{sha}` on `/plugin-frame/` is rejected (403) and unknown valid sha is 404.
    let xss_attempt = client
        .get(format!(
            "{base}/plugin-frame/demo.notes/bad%22%3Bscript-src/"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(xss_attempt.status(), StatusCode::FORBIDDEN);
    let missing_sha = "0".repeat(64);
    let unknown_frame = client
        .get(format!("{base}/plugin-frame/demo.notes/{missing_sha}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_frame.status(), StatusCode::NOT_FOUND);

    server.abort();
}
