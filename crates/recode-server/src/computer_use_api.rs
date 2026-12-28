//! Capability-gated Background macOS Computer Use HTTP endpoints (`/api/computer-use/*`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine as _;
use recode_core::Coded;
use recode_tools::computer_use::{
    self, ComputerUseConfig, ComputerUseError, capture_window_png, list_windows, load_config,
    save_config,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const MAX_BODY_BYTES: usize = 16 * 1024;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/computer-use/status", get(get_status))
        .route("/api/computer-use/toggle", post(toggle_opt_in))
        .route("/api/computer-use/capture", post(capture_window))
}

fn cu_err(state: &Shared, err: &ComputerUseError) -> Response {
    let status = match err {
        ComputerUseError::Disabled => StatusCode::FORBIDDEN,
        ComputerUseError::UnsupportedPlatform => StatusCode::NOT_IMPLEMENTED,
        ComputerUseError::InvalidInput(_) => StatusCode::BAD_REQUEST,
        ComputerUseError::Io(_) | ComputerUseError::CommandFailed(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    json_response(
        state,
        status,
        json!({ "ok": false, "error": err.code(), "message": err.to_string() }),
    )
}

async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let cfg = load_config(&dirs.data);
    let env_override = std::env::var("RECODE_COMPUTER_USE").ok().as_deref() == Some("1");
    let windows = if cfg.enabled && cfg!(target_os = "macos") {
        let data = dirs.data.clone();
        tokio::task::spawn_blocking(move || list_windows(&data).unwrap_or_default())
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "supported_platform": cfg!(target_os = "macos"),
            "enabled": cfg.enabled,
            "env_override": env_override,
            "allowed_apps": cfg.allowed_apps,
            "windows": windows,
        }),
    )
}

#[derive(Debug, Deserialize)]
struct ToggleReq {
    enabled: bool,
    #[serde(default)]
    allowed_apps: Vec<String>,
}

async fn toggle_opt_in(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<ToggleReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let cfg = ComputerUseConfig {
        enabled: req.enabled,
        allowed_apps: req.allowed_apps,
    };
    match save_config(&dirs.data, &cfg) {
        Ok(()) => json_response(
            &state,
            StatusCode::OK,
            json!({ "ok": true, "enabled": cfg.enabled, "allowed_apps": cfg.allowed_apps }),
        ),
        Err(e) => cu_err(&state, &e),
    }
}

#[derive(Debug, Deserialize)]
struct CaptureReq {
    window_id: u32,
}

async fn capture_window(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<CaptureReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let Some(dirs) = state.resolve_dirs() else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    if let Err(e) = computer_use::ensure_enabled(&dirs.data) {
        return cu_err(&state, &e);
    }
    let Ok(work) = state.work_folder("recode-cu-") else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let png_path = work.path().join("window.png");
    let data_dir = dirs.data.clone();
    let wid = req.window_id;
    let res =
        tokio::task::spawn_blocking(move || capture_window_png(&data_dir, wid, &png_path)).await;
    match res {
        Ok(Ok(bytes)) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "ok": true,
                    "window_id": wid,
                    "image_data_url": format!("data:image/png;base64,{b64}"),
                }),
            )
        }
        Ok(Err(e)) => cu_err(&state, &e),
        Err(_) => status_response(&state, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use serde_json::{Value, json};
    use std::sync::Arc;

    #[tokio::test]
    async fn computer_use_is_disabled_by_default_until_opted_in() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        st.dirs_override = Some(temp_dirs(&tmp.path().join("recode-home")));
        let (base, token, server) = spawn_test_server(st).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let status: Value = client
            .get(format!("{base}/api/computer-use/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status["enabled"], false);

        // Capture is refused (403) before opt-in.
        let denied = client
            .post(format!("{base}/api/computer-use/capture"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({ "window_id": 1 }))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), reqwest::StatusCode::FORBIDDEN);

        // Opt in with invalid app name fails 400.
        let bad = client
            .post(format!("{base}/api/computer-use/toggle"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({ "enabled": true, "allowed_apps": ["bad;cmd"] }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);

        // Opt in with valid app succeeds and persists.
        let ok = client
            .post(format!("{base}/api/computer-use/toggle"))
            .bearer_auth(&token)
            .header("Origin", &base)
            .json(&json!({ "enabled": true, "allowed_apps": ["Safari"] }))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), reqwest::StatusCode::OK);

        let status2: Value = client
            .get(format!("{base}/api/computer-use/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status2["enabled"], true);

        server.abort();
    }
}
