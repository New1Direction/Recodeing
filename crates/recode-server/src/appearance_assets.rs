//! The Appearance panel's scripts and stylesheets: looks, areas, button styles and hover.
//! Also snow above the message box, Pick and Set (pick an element, set its rules' values), and
//! Climb (Uphill's scores for the project), which the page loads when it first opens.
//! The material files they build on (`material-*.js`, `material.css`) are served from `page_files.rs`.

use crate::{CachedAsset, Shared, asset_cached};
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use std::sync::Arc;

const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";

macro_rules! asset {
    ($handler:ident, $type:expr, $file:literal) => {
        async fn $handler(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
            static ASSET: CachedAsset =
                CachedAsset::new($file, include_bytes!(concat!("../ui/", $file)));
            asset_cached(&headers, &state, $type, &ASSET)
        }
    };
}

asset!(schema_js, JS, "appearance-schema.js");
asset!(render_js, JS, "appearance-render.js");
asset!(sections_js, JS, "appearance-sections.js");
asset!(gallery_js, JS, "appearance-gallery.js");
asset!(hover_panel_js, JS, "appearance-hover-panel.js");
asset!(appearance_css, CSS, "appearance.css");
asset!(panel_css, CSS, "appearance-panel.css");
asset!(presets_css, CSS, "appearance-presets.css");
asset!(hover_css, CSS, "hover.css");
asset!(snow_js, JS, "snow.js");
asset!(snow_css, CSS, "snow.css");
asset!(pick_css_js, JS, "pick-css.js");
asset!(pick_js, JS, "pick.js");
asset!(pick_css, CSS, "pick.css");
asset!(climb_js, JS, "climb.js");
asset!(climb_css, CSS, "climb.css");

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/appearance-schema.js", get(schema_js))
        .route("/appearance-render.js", get(render_js))
        .route("/appearance-sections.js", get(sections_js))
        .route("/appearance-gallery.js", get(gallery_js))
        .route("/appearance-hover-panel.js", get(hover_panel_js))
        .route("/appearance.css", get(appearance_css))
        .route("/appearance-panel.css", get(panel_css))
        .route("/appearance-presets.css", get(presets_css))
        .route("/hover.css", get(hover_css))
        .route("/snow.js", get(snow_js))
        .route("/snow.css", get(snow_css))
        .route("/pick-css.js", get(pick_css_js))
        .route("/pick.js", get(pick_js))
        .route("/pick.css", get(pick_css))
        .route("/climb.js", get(climb_js))
        .route("/climb.css", get(climb_css))
}
