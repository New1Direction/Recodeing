//! The chat's own scripts. `chat-visuals.js` draws ```chart and ```timeline blocks and the card for
//! a published page, `chat-diagrams.js` adds ```diagram and ```mermaid flowcharts, and
//! `chat-visuals.css` styles both. `chat-activity.js` folds a turn's steps, `chat-images.js` shows
//! attached images, `receipt.js` sums up a turn, and `change-review.js` draws proposed changes on
//! approval cards and orders the Changes list, and `changes-panel.js` draws the Changes panel and
//! the chat's changes bar. `run-choices.js` draws the effort menu and keep rolling beside the
//! message box. Served through `asset_cached`, so live UI edits apply.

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
static ACTIVITY_JS: CachedAsset =
    CachedAsset::new("chat-activity.js", include_bytes!("../ui/chat-activity.js"));
static IMAGES_JS: CachedAsset =
    CachedAsset::new("chat-images.js", include_bytes!("../ui/chat-images.js"));
static RECEIPT_JS: CachedAsset = CachedAsset::new("receipt.js", include_bytes!("../ui/receipt.js"));
static CHANGE_REVIEW_JS: CachedAsset =
    CachedAsset::new("change-review.js", include_bytes!("../ui/change-review.js"));
static CHANGES_PANEL_JS: CachedAsset =
    CachedAsset::new("changes-panel.js", include_bytes!("../ui/changes-panel.js"));
static RUN_CHOICES_JS: CachedAsset =
    CachedAsset::new("run-choices.js", include_bytes!("../ui/run-choices.js"));

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/chat-visuals.js", get(visuals_js))
        .route("/chat-diagrams.js", get(diagrams_js))
        .route("/chat-visuals.css", get(visuals_css))
        .route("/chat-activity.js", get(activity_js))
        .route("/chat-images.js", get(images_js))
        .route("/receipt.js", get(receipt_js))
        .route("/change-review.js", get(change_review_js))
        .route("/changes-panel.js", get(changes_panel_js))
        .route("/run-choices.js", get(run_choices_js))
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

async fn activity_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &ACTIVITY_JS)
}

async fn images_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &IMAGES_JS)
}

async fn receipt_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &RECEIPT_JS)
}

async fn change_review_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &CHANGE_REVIEW_JS)
}

async fn changes_panel_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &CHANGES_PANEL_JS)
}

async fn run_choices_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &RUN_CHOICES_JS)
}
