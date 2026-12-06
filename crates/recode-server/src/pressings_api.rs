//! The Pressings view: the dashboard frames the Pressings gallery, which `recode press serve`
//! runs on its own origin. `POST /api/pressings/session` hands the dashboard page the gallery's
//! origin and token, behind the dashboard's own token and an exact `Origin`; it is a POST because
//! browsers leave `Origin` off same-origin GETs.
//!
//! Limits: the origin is fixed when the dashboard starts. If the Pressings server later moves to
//! another port, the view shows nothing until the dashboard restarts.

use crate::{
    CachedAsset, DashboardConfig, Shared, api_authenticated, asset_cached, json_response,
    status_response,
};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::json;
use std::sync::Arc;

const LOOPBACK: &str = "http://127.0.0.1:";

/// What the Pressings view says in the demo, which has no Pressings server. The first sentence
/// matches the browser demo's.
const DEMO_MESSAGE: &str = "Pressings isn't available in the demo. It starts on its own once \
     Recodeing has a project and a model.";

/// The Pressings origin, when it is exactly `http://127.0.0.1:<port>`: it goes into the
/// dashboard's `frame-src`, so nothing else may.
pub(crate) fn frame_origin(config: &DashboardConfig) -> Option<&str> {
    let origin = config.pressings_origin.as_deref()?;
    let port = origin.strip_prefix(LOOPBACK)?;
    let valid = !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port != 0);
    valid.then_some(origin)
}

pub(crate) async fn session(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Some(origin) = frame_origin(&state.config).map(str::to_owned) else {
        // The demo never runs Pressings, so the view's "start it" advice would not help there.
        let body = if state.config.intro.mode == "demo" {
            json!({ "origin": null, "message": DEMO_MESSAGE })
        } else {
            json!({ "origin": null })
        };
        return json_response(&state, StatusCode::OK, body);
    };
    let Some(dirs) = state.resolve_dirs() else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({ "origin": null, "message": "Recodeing has no data folder, so Pressings is off." }),
        );
    };
    let folder = recode_press::instance::paths(&dirs.data).dir;
    let token =
        tokio::task::spawn_blocking(move || recode_press::instance::gallery_token(&folder)).await;
    match token {
        Ok(Ok(token)) => json_response(
            &state,
            StatusCode::OK,
            json!({ "origin": origin, "token": token }),
        ),
        _ => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "unavailable", "message": "Could not read the Pressings gallery key." }),
        ),
    }
}

pub(crate) async fn view_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset = CachedAsset::new(
        "pressings-view.js",
        include_bytes!("../ui/pressings-view.js"),
    );
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &ASSET)
}

#[cfg(test)]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use reqwest::StatusCode;
    use serde_json::Value;
    use std::sync::Arc;
    use tempfile::TempDir;

    const PRESSINGS: &str = "http://127.0.0.1:4567";

    async fn start(origin: Option<&str>) -> (String, TempDir, tokio::task::JoinHandle<()>) {
        start_in("demo", origin).await
    }

    async fn start_in(
        mode: &str,
        origin: Option<&str>,
    ) -> (String, TempDir, tokio::task::JoinHandle<()>) {
        let home = TempDir::new().unwrap();
        let mut state = Arc::try_unwrap(test_state(mode, None)).ok().unwrap();
        let dirs = temp_dirs(&home.path().join("recode-home"));
        if origin.is_some() {
            // A dashboard gets an origin only once the Pressings server is up, which has made
            // its folder.
            recode_press::Press::open(&dirs.data).unwrap();
        }
        state.dirs_override = Some(dirs);
        state.config.pressings_origin = origin.map(str::to_owned);
        let (base, _token, server) = spawn_test_server(state).await;
        (base, home, server)
    }

    async fn session(
        base: &str,
        bearer: Option<&str>,
        origin: Option<&str>,
    ) -> (StatusCode, Value) {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut request = client.post(format!("{base}/api/pressings/session"));
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        if let Some(origin) = origin {
            request = request.header("Origin", origin);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    #[tokio::test]
    async fn session_needs_dashboard_auth_and_origin() {
        let (base, _home, server) = start(Some(PRESSINGS)).await;
        assert_eq!(
            session(&base, None, Some(&base)).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            session(&base, Some("wrong"), Some(&base)).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            session(&base, Some("secret"), None).await.0,
            StatusCode::FORBIDDEN
        );
        let elsewhere = session(&base, Some("secret"), Some("http://127.0.0.1:9")).await;
        assert_eq!(elsewhere.0, StatusCode::FORBIDDEN);
        assert_eq!(
            session(&base, Some("secret"), Some(&base)).await.0,
            StatusCode::OK
        );
        server.abort();
    }

    #[tokio::test]
    async fn session_returns_origin_and_token() {
        let (base, home, server) = start(Some(PRESSINGS)).await;
        let (status, body) = session(&base, Some("secret"), Some(&base)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["origin"], PRESSINGS);
        let pressings = home.path().join("recode-home/data/pressings");
        let token = recode_press::instance::gallery_token(&pressings).unwrap();
        assert_eq!(body["token"], token.as_str());
        server.abort();
    }

    #[tokio::test]
    async fn session_says_null_without_pressings() {
        let (base, home, server) = start(None).await;
        let (status, body) = session(&base, Some("secret"), Some(&base)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["origin"], Value::Null);
        assert!(body.get("token").is_none(), "{body}");
        assert!(!home.path().join("recode-home/data/pressings").exists());
        server.abort();
    }

    /// The demo never runs Pressings, so the view must not tell someone to start it.
    #[tokio::test]
    async fn session_says_the_demo_has_no_pressings() {
        let (base, _home, server) = start_in("demo", None).await;
        let (status, body) = session(&base, Some("secret"), Some(&base)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["origin"], Value::Null);
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("Pressings isn't available in the demo."),
            "{body}"
        );
        assert!(!message.contains("press serve"), "{body}");
        server.abort();
    }

    /// Outside the demo the view's own advice stands: Pressings is not running yet.
    #[tokio::test]
    async fn session_leaves_the_advice_to_the_view_outside_the_demo() {
        let (base, _home, server) = start_in("mock", None).await;
        let (status, body) = session(&base, Some("secret"), Some(&base)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["origin"], Value::Null);
        assert!(body.get("message").is_none(), "{body}");
        server.abort();
    }
}
