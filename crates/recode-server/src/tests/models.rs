//! Choosing models and providers, and the orchestrator that routes a prompt.

use super::{spawn_test_server, test_state};
use crate::session;
use axum::Router;
use axum::http::{StatusCode, header};
use axum::routing::post;
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::Arc;
use tokio::net::TcpListener;

#[tokio::test]
async fn api_model_validates_provider_and_flags() {
    let state = Arc::try_unwrap(test_state("live", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();
    for payload in [
        r#"{"provider":"bogus","model":"gpt-5"}"#,
        r#"{"provider":"openai","model":"--bad-flag"}"#,
        r#"{"provider":"openai","model":""}"#,
    ] {
        let resp = client
            .post(format!("{base}/api/model"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body(payload)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }
    server.abort();
}

#[tokio::test]
async fn api_orchestrator_validates_modes_and_auth() {
    let state = Arc::try_unwrap(test_state("live", None)).ok().unwrap();
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let unauth = client
        .post(format!("{base}/api/orchestrator"))
        .header("Origin", &base)
        .body(r#"{"orchestrator":"plan"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    for payload in [
        r#"{"orchestrator":"bogus"}"#,
        r#"{"orchestrator":""}"#,
        r#"{"wrong":"plan"}"#,
    ] {
        let resp = client
            .post(format!("{base}/api/orchestrator"))
            .header("Origin", &base)
            .bearer_auth(&token)
            .body(payload)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    let built = session::build_live_args(
        &["--gate".into(), "ask".into()],
        Some("anthropic"),
        Some("claude-sonnet-5-5"),
        "team",
        Some("tk_abc"),
        Some("workspace"),
    );
    assert!(built.iter().any(|a| a == "--delegate-readonly"));
    assert!(built.iter().any(|a| a == "--delegate-edit-parallel"));
    assert!(built.iter().any(|a| a == "--resume"));
    let gate_pos = built.iter().position(|a| a == "--gate").unwrap();
    assert_eq!(built[gate_pos + 1], "workspace");

    server.abort();
}

#[tokio::test]
async fn api_providers_and_new_take_enforce_auth_and_update_routing() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.dirs_override = Some(recode_core::paths::Dirs {
        home: dir.path().to_path_buf(),
        config: dir.path().join("config"),
        data: dir.path().join("data"),
        cache: dir.path().join("cache"),
    });
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    let unauth = client
        .get(format!("{base}/api/providers"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    let prov = client
        .get(format!("{base}/api/providers"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(prov.status(), StatusCode::OK);
    let pjson: Value = prov.json().await.unwrap();
    assert_eq!(pjson["providers"].as_array().unwrap().len(), 9);
    assert!(pjson["models"].as_array().unwrap().len() >= 10);

    let new_resp = client
        .post(format!("{base}/api/takes/new"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(new_resp.status(), StatusCode::OK);

    let route_resp = client
        .post(format!("{base}/api/orchestrator/models"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .body(r#"{"provider":"openrouter","model":"fable-5.2","subagent_provider":"openai","subagent_model":"gpt-6.2"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(route_resp.status(), StatusCode::OK);
    let rjson: Value = route_resp.json().await.unwrap();
    assert_eq!(rjson["orchestrator_model"], "fable-5.2");
    assert_eq!(rjson["subagent_provider"], "openai");
    assert_eq!(rjson["subagent_model"], "gpt-6.2");

    server.abort();
}

#[tokio::test]
async fn api_orchestrator_auto_route_and_config_enforce_auth() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    let dir = tempfile::tempdir().unwrap();
    let mut state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
    state.dirs_override = Some(recode_core::paths::Dirs {
        home: dir.path().to_path_buf(),
        config: dir.path().join("config"),
        data: dir.path().join("data"),
        cache: dir.path().join("cache"),
    });
    let (base, token, server) = spawn_test_server(state).await;
    let client = reqwest::Client::new();

    // Auth checks
    let unauth = client
        .get(format!("{base}/api/orchestrator/config"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    // Local mock Strands Decider HTTP server: 1st call high confidence -> "team"; 2nd call low confidence -> fallback "plan"
    let decider_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = decider_hits.clone();
    let decider_app = Router::new().route(
        "/v1/systemone",
        post(move || {
            let n = hits_clone.fetch_add(1, AtomicOrdering::SeqCst);
            async move {
                let body = if n == 0 {
                    json!({
                        "model": "strands-decider-2B",
                        "answers": {
                            "decision": {
                                "type": "choice",
                                "choice": "team",
                                "probabilities": { "fast": 0.03, "plan": 0.04, "team": 0.93 },
                                "confidence": 0.93
                            }
                        },
                        "latency_ms": 12.5
                    })
                } else {
                    json!({
                        "model": "strands-decider-2B",
                        "answers": {
                            "decision": {
                                "type": "choice",
                                "choice": "fast",
                                "probabilities": { "fast": 0.52, "plan": 0.28, "team": 0.20 },
                                "confidence": 0.52
                            }
                        },
                        "latency_ms": 10.1
                    })
                };
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    body.to_string(),
                )
            }
        }),
    );
    let d_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let d_addr = d_listener.local_addr().unwrap();
    let decider_url = format!("http://127.0.0.1:{}/v1/systemone", d_addr.port());
    let d_server = tokio::spawn(async move {
        let _ = axum::serve(d_listener, decider_app).await;
    });

    let save_cfg = client
        .post(format!("{base}/api/orchestrator/config"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({
            "decider_url": decider_url,
            "decider_threshold": 0.80,
            "verify_command": "cargo test --quiet",
            "verify_max_retries": 3,
            "verify_in_sandbox": true,
            "escalation_provider": "openrouter",
            "escalation_model": "fable-5.2",
            "external_cli_worker": "claude"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(save_cfg.status(), StatusCode::OK);
    let cfg_json: Value = save_cfg.json().await.unwrap();
    assert_eq!(cfg_json["decider"]["reachable"], true);
    assert_eq!(cfg_json["verification"]["command"], "cargo test --quiet");
    assert_eq!(cfg_json["verification"]["max_retries"], 3);
    assert_eq!(cfg_json["verification"]["escalation_model"], "fable-5.2");
    assert_eq!(cfg_json["external_cli_worker"], "claude");

    // High confidence decider pick
    let r1 = client
        .post(format!("{base}/api/orchestrator/route"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "prompt": "Refactor authentication across all crates and add tests" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let r1_json: Value = r1.json().await.unwrap();
    assert_eq!(r1_json["chosen_mode"], "team");
    assert_eq!(r1_json["source"], "strands-decider");
    assert_eq!(r1_json["low_confidence"], false);

    // Low confidence -> safe Plan escalation
    let r2 = client
        .post(format!("{base}/api/orchestrator/route"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "prompt": "Maybe change something ambiguous" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let r2_json: Value = r2.json().await.unwrap();
    assert_eq!(r2_json["chosen_mode"], "plan");
    assert_eq!(r2_json["source"], "strands-decider-low-confidence");
    assert_eq!(r2_json["low_confidence"], true);

    // Unreachable decider -> clean heuristic fallback
    d_server.abort();
    let r3 = client
        .post(format!("{base}/api/orchestrator/route"))
        .header("Origin", &base)
        .bearer_auth(&token)
        .json(&json!({ "prompt": "What does Cargo.toml configure?" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    let r3_json: Value = r3.json().await.unwrap();
    assert_eq!(r3_json["chosen_mode"], "fast");
    assert_eq!(r3_json["source"], "heuristic");

    server.abort();
}
