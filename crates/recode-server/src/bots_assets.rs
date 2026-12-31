//! The Bots view's scripts and stylesheet. Served whether or not bots are on: the page asks
//! `/api/bots/status` before it shows anything.

use crate::{CachedAsset, Shared, asset_cached};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use std::sync::Arc;

const JS: &str = "text/javascript; charset=utf-8";
static BOTS_JS: CachedAsset = CachedAsset::new("bots.js", include_bytes!("../ui/bots.js"));
static BOTS_PANELS_JS: CachedAsset =
    CachedAsset::new("bots-panels.js", include_bytes!("../ui/bots-panels.js"));
static BOTS_SETTINGS_JS: CachedAsset =
    CachedAsset::new("bots-settings.js", include_bytes!("../ui/bots-settings.js"));
static BOTS_CLOUD_JS: CachedAsset =
    CachedAsset::new("bots-cloud.js", include_bytes!("../ui/bots-cloud.js"));
static CLOUD_SHEETS_JS: CachedAsset =
    CachedAsset::new("cloud-sheets.js", include_bytes!("../ui/cloud-sheets.js"));
static PORTAL_OVERLAY_JS: CachedAsset = CachedAsset::new(
    "portal-overlay.js",
    include_bytes!("../ui/portal-overlay.js"),
);
static BOTS_CSS: CachedAsset = CachedAsset::new("bots.css", include_bytes!("../ui/bots.css"));
static MOBILE_CSS: CachedAsset = CachedAsset::new("mobile.css", include_bytes!("../ui/mobile.css"));
static MOBILE_JS: CachedAsset = CachedAsset::new("mobile.js", include_bytes!("../ui/mobile.js"));
static REBOT_HOME_CSS: CachedAsset =
    CachedAsset::new("rebot-home.css", include_bytes!("../ui/rebot-home.css"));
static REBOT_HOME_JS: CachedAsset =
    CachedAsset::new("rebot-home.js", include_bytes!("../ui/rebot-home.js"));
static AGENT_READY_CSS: CachedAsset =
    CachedAsset::new("agent-ready.css", include_bytes!("../ui/agent-ready.css"));
static AGENT_READY_JS: CachedAsset =
    CachedAsset::new("agent-ready.js", include_bytes!("../ui/agent-ready.js"));
static CLOUD_ONBOARD_JS: CachedAsset =
    CachedAsset::new("cloud-onboard.js", include_bytes!("../ui/cloud-onboard.js"));

pub(crate) async fn bots_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &BOTS_JS)
}

pub(crate) async fn bots_panels_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &BOTS_PANELS_JS)
}

pub(crate) async fn bots_settings_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &BOTS_SETTINGS_JS)
}

pub(crate) async fn bots_cloud_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &BOTS_CLOUD_JS)
}

pub(crate) async fn cloud_sheets_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &CLOUD_SHEETS_JS)
}

pub(crate) async fn portal_overlay_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &PORTAL_OVERLAY_JS)
}

pub(crate) async fn bots_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &BOTS_CSS)
}

pub(crate) async fn mobile_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &MOBILE_CSS)
}

pub(crate) async fn mobile_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &MOBILE_JS)
}

pub(crate) async fn rebot_home_css(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &REBOT_HOME_CSS)
}

pub(crate) async fn rebot_home_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &REBOT_HOME_JS)
}

pub(crate) async fn agent_ready_css(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/css; charset=utf-8",
        &AGENT_READY_CSS,
    )
}

pub(crate) async fn agent_ready_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &AGENT_READY_JS)
}

pub(crate) async fn cloud_onboard_js(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    asset_cached(&headers, &state, JS, &CLOUD_ONBOARD_JS)
}
