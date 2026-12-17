//! The chat's pictures: `chat-visuals.js` draws ```chart and ```timeline blocks and the card for a
//! published page, `chat-diagrams.js` adds ```diagram and ```mermaid flowcharts, and
//! `chat-visuals.css` styles both. Served through `asset_cached`, so live UI edits apply too.

use crate::{CachedAsset, Shared, asset_cached};
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use std::sync::Arc;

/// Set to `1` for the agent a live dashboard starts, so its model is told this page draws these
/// blocks (`recode_agent::CHAT_VISUALS_ENV`). Mock and demo sessions have no model to tell.
pub(crate) const AGENT_ENV: &str = "RECODE_CHAT_VISUALS";

const JS: &str = "text/javascript; charset=utf-8";
static VISUALS_JS: CachedAsset =
    CachedAsset::new("chat-visuals.js", include_bytes!("../ui/chat-visuals.js"));
static DIAGRAMS_JS: CachedAsset =
    CachedAsset::new("chat-diagrams.js", include_bytes!("../ui/chat-diagrams.js"));
static VISUALS_CSS: CachedAsset =
    CachedAsset::new("chat-visuals.css", include_bytes!("../ui/chat-visuals.css"));

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/chat-visuals.js", get(visuals_js))
        .route("/chat-diagrams.js", get(diagrams_js))
        .route("/chat-visuals.css", get(visuals_css))
}

async fn visuals_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &VISUALS_JS)
}

async fn diagrams_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &DIAGRAMS_JS)
}

async fn visuals_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &VISUALS_CSS)
}
