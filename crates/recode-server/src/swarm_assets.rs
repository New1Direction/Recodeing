//! Static UI assets (`swarms.js`, `swarms-flow.js`, `swarms.css`) served via `asset_cached` so live UI edits
//! under `RECODE_UI_DIR` also apply automatically on page reload.

use crate::{CachedAsset, Shared, asset_cached, swarm_api};
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use std::sync::Arc;

static SWARMS_JS: CachedAsset = CachedAsset::new("swarms.js", include_bytes!("../ui/swarms.js"));
static SWARMS_FLOW_JS: CachedAsset =
    CachedAsset::new("swarms-flow.js", include_bytes!("../ui/swarms-flow.js"));
static SWARMS_CSS: CachedAsset = CachedAsset::new("swarms.css", include_bytes!("../ui/swarms.css"));

pub(crate) fn swarm_routes() -> Router<Arc<Shared>> {
    Router::new()
        .merge(swarm_api::jam::routes())
        .route("/swarms.js", get(swarms_js))
        .route("/swarms.css", get(swarms_css))
        .route("/swarms-flow.js", get(swarms_flow_js))
        .route(
            "/api/swarms",
            get(swarm_api::list_swarms).post(swarm_api::create_swarm),
        )
        .route(
            "/api/swarms/{id}",
            get(swarm_api::get_swarm).delete(swarm_api::delete_swarm),
        )
        .route("/api/swarms/{id}/action", post(swarm_api::swarm_action))
        .route(
            "/api/swarms/{id}/members/{name}/diff",
            get(swarm_api::get_member_diff),
        )
        .route(
            "/api/swarms/{id}/members/{name}/merge",
            post(swarm_api::merge_member),
        )
        .route(
            "/api/swarms/{id}/captures/{cap_id}",
            get(swarm_api::get_capture),
        )
}

async fn swarms_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &SWARMS_JS,
    )
}

/// The Flow chart, which `swarms.js` loads the first time the Graph tab draws it.
async fn swarms_flow_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &SWARMS_FLOW_JS,
    )
}

async fn swarms_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &SWARMS_CSS)
}
