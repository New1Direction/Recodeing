//! Static UI assets (`swarms.js`, `swarms.css`) served via `asset_cached` so live UI edits
//! under `RECODE_UI_DIR` also apply automatically on page reload.

use crate::{CachedAsset, Shared, asset_cached};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use std::sync::Arc;

static SWARMS_JS: CachedAsset = CachedAsset::new("swarms.js", include_bytes!("../ui/swarms.js"));
static SWARMS_CSS: CachedAsset = CachedAsset::new("swarms.css", include_bytes!("../ui/swarms.css"));

pub(crate) async fn swarms_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/javascript; charset=utf-8",
        &SWARMS_JS,
    )
}

pub(crate) async fn swarms_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &SWARMS_CSS)
}
