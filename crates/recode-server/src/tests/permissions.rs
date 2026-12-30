//! Permission modes over HTTP.

use super::{spawn_test_server, test_state};
use crate::session;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn api_permissions_enforces_auth_and_requires_full_access_confirmation() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Unauthenticated GET must fail closed
    let unauth = client
        .get(format!("{base}/api/permissions"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    // Initial mode is guarded (ask)
    let get_ok = client
        .get(format!("{base}/api/permissions"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(get_ok.status(), StatusCode::OK);
    let init_json: Value = get_ok.json().await.unwrap();
    assert_eq!(init_json["gate_mode"], "ask");

    // Switching to free/full without confirmation must be rejected
    let reject_full = client
        .post(format!("{base}/api/permissions"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "gate_mode": "full" }))
        .send()
        .await
        .unwrap();
    assert_eq!(reject_full.status(), StatusCode::BAD_REQUEST);

    // Workspace Auto succeeds cleanly
    let ws = client
        .post(format!("{base}/api/permissions"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "gate_mode": "workspace" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ws.status(), StatusCode::OK);
    let ws_json: Value = ws.json().await.unwrap();
    assert_eq!(ws_json["gate_mode"], "workspace");

    // Confirmed Full access succeeds cleanly
    let full = client
        .post(format!("{base}/api/permissions"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "gate_mode": "full", "confirm_full_access": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), StatusCode::OK);
    let full_json: Value = full.json().await.unwrap();
    assert_eq!(full_json["gate_mode"], "free");
    assert_eq!(full_json["full_access_confirmed"], true);

    // Dev Allowlist + UltraSpeed + --no-push toggles
    let dev = client
        .post(format!("{base}/api/permissions"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "gate_mode": "dev", "ultraspeed": true, "no_push": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(dev.status(), StatusCode::OK);
    let dev_json: Value = dev.json().await.unwrap();
    assert_eq!(dev_json["gate_mode"], "dev");
    assert_eq!(dev_json["ultraspeed"], true);
    assert_eq!(dev_json["no_push"], true);
    assert_eq!(dev_json["unplugged"], false);

    // The Unplugged switch, on its own; the other switches keep their values.
    let unplugged = client
        .post(format!("{base}/api/permissions"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "unplugged": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(unplugged.status(), StatusCode::OK);
    let unplugged_json: Value = unplugged.json().await.unwrap();
    assert_eq!(unplugged_json["unplugged"], true);
    assert_eq!(unplugged_json["ultraspeed"], true);
    assert_eq!(unplugged_json["gate_mode"], "dev");

    let dev_args = session::build_live_args_with_flags(
        &[
            "--booth".into(),
            "off".into(),
            "--gate".into(),
            "ask".into(),
        ],
        Some("anthropic"),
        Some("claude-sonnet-5-5"),
        "fast",
        None,
        Some("dev"),
        true,
        true,
        false,
    );
    assert!(dev_args.iter().any(|a| a == "--ultraspeed"));
    assert!(dev_args.iter().any(|a| a == "--no-push"));
    let gpos = dev_args.iter().position(|a| a == "--gate").unwrap();
    assert_eq!(dev_args[gpos + 1], "dev");

    // Full Auto strips conflicting --booth / --gate flags and implies no_push
    let fa = client
        .post(format!("{base}/api/permissions"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "gate_mode": "full-auto" }))
        .send()
        .await
        .unwrap();
    assert_eq!(fa.status(), StatusCode::OK);
    let fa_json: Value = fa.json().await.unwrap();
    assert_eq!(fa_json["gate_mode"], "full_auto");
    assert_eq!(fa_json["no_push"], true);

    let fa_args = session::build_live_args_with_flags(
        &[
            "--booth".into(),
            "required".into(),
            "--gate".into(),
            "ask".into(),
        ],
        None,
        None,
        "fast",
        None,
        Some("full_auto"),
        true,
        true,
        false,
    );
    assert!(fa_args.iter().any(|a| a == "--full-auto"));
    assert!(fa_args.iter().any(|a| a == "--ultraspeed"));
    assert!(!fa_args.iter().any(|a| a == "--booth"));
    assert!(!fa_args.iter().any(|a| a == "--gate"));
    assert!(!fa_args.iter().any(|a| a == "--no-push"));

    server.abort();
}

#[tokio::test]
async fn a_safer_level_takes_back_what_the_browser_got_with_full_access() {
    let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    let choose = async |ask: Value| {
        let request = client
            .post(format!("{base}/api/permissions"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .json(&ask);
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let answer: Value = answer.json().await.unwrap();
        answer["browser_policy"].as_str().unwrap().to_owned()
    };
    let full = json!({"gate_mode": "full", "confirm_full_access": true});
    for open in [full, json!({"gate_mode": "full_auto"})] {
        for safer in ["workspace", "dev", "ask"] {
            assert_eq!(choose(open.clone()).await, "allow_all");
            let after = choose(json!({"gate_mode": safer})).await;
            assert_eq!(after, "ask", "{safer} after {open}");
        }
    }

    // What the person chose for the browser itself comes back, and what they denied is never opened.
    let full = json!({"gate_mode": "full", "confirm_full_access": true});
    for (choice, at_full) in [
        ("allow_all", "allow_all"),
        ("allow_read", "allow_all"),
        ("deny", "deny"),
    ] {
        let chosen = json!({"gate_mode": "workspace", "browser_policy": choice});
        assert_eq!(choose(chosen).await, choice);
        assert_eq!(choose(full.clone()).await, at_full, "{choice}");
        assert_eq!(choose(json!({"gate_mode": "dev"})).await, choice);
    }
    assert_eq!(choose(json!({"gate_mode": "ask"})).await, "deny");
    choose(json!({"browser_policy": "allow_all"})).await;
    for level in ["ask", "workspace"] {
        assert_eq!(choose(json!({"gate_mode": level})).await, "ask", "{level}");
    }
    server.abort();
}
