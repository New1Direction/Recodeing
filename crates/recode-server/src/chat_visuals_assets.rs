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

#[path = "app_db_api.rs"]
pub(crate) mod app_db_api;
#[path = "bakeoff_api.rs"]
pub(crate) mod bakeoff_api;
#[path = "context_suggest_api.rs"]
pub(crate) mod context_suggest_api;
#[path = "dev_proxy_api.rs"]
pub(crate) mod dev_proxy_api;
#[path = "file_tour_api.rs"]
pub(crate) mod file_tour_api;
#[path = "hunk_actions_api.rs"]
mod hunk_actions_api;
#[path = "lessons_api.rs"]
pub(crate) mod lessons_api;
#[path = "librarian_api.rs"]
pub(crate) mod librarian_api;
#[path = "mcp_catalog_api.rs"]
pub(crate) mod mcp_catalog_api;
#[cfg(feature = "labs")]
#[path = "phone_pair_api.rs"]
pub(crate) mod phone_pair_api;
#[path = "pins_api.rs"]
pub(crate) mod pins_api;
#[path = "project_media.rs"]
pub(crate) mod project_media;
#[path = "provider_connect_api.rs"]
pub(crate) mod provider_connect_api;
#[path = "runtime_telemetry_api.rs"]
pub(crate) mod runtime_telemetry_api;
#[path = "ship_api.rs"]
pub(crate) mod ship_api;
#[path = "state_files_api.rs"]
pub(crate) mod state_files_api;
#[path = "tool_stream_api.rs"]
pub(crate) mod tool_stream_api;
#[path = "undo_api.rs"]
pub(crate) mod undo_api;
#[path = "update_api.rs"]
pub(crate) mod update_api;
#[path = "visual_audit_api.rs"]
pub(crate) mod visual_audit_api;
#[path = "visual_intake_api.rs"]
pub(crate) mod visual_intake_api;
#[path = "workspace_bridge_api.rs"]
pub(crate) mod workspace_bridge_api;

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
static RC_ICONS_JS: CachedAsset =
    CachedAsset::new("rc-icons.js", include_bytes!("../ui/rc-icons.js"));
static ACTIVITY_JS: CachedAsset =
    CachedAsset::new("chat-activity.js", include_bytes!("../ui/chat-activity.js"));
static IMAGES_JS: CachedAsset =
    CachedAsset::new("chat-images.js", include_bytes!("../ui/chat-images.js"));
static MEDIA_JS: CachedAsset =
    CachedAsset::new("chat-media.js", include_bytes!("../ui/chat-media.js"));
static RECEIPT_JS: CachedAsset = CachedAsset::new("receipt.js", include_bytes!("../ui/receipt.js"));
static CHANGE_REVIEW_JS: CachedAsset =
    CachedAsset::new("change-review.js", include_bytes!("../ui/change-review.js"));
static CHANGES_PANEL_JS: CachedAsset =
    CachedAsset::new("changes-panel.js", include_bytes!("../ui/changes-panel.js"));
static RUN_CHOICES_JS: CachedAsset =
    CachedAsset::new("run-choices.js", include_bytes!("../ui/run-choices.js"));
static FILE_TOUR_JS: CachedAsset =
    CachedAsset::new("file-tour.js", include_bytes!("../ui/file-tour.js"));
static APP_CREATOR_JS: CachedAsset =
    CachedAsset::new("app-creator.js", include_bytes!("../ui/app-creator.js"));
static WORK_RECEIPT_JS: CachedAsset =
    CachedAsset::new("work-receipt.js", include_bytes!("../ui/work-receipt.js"));
static LIVE_STEER_JS: CachedAsset =
    CachedAsset::new("live-steer.js", include_bytes!("../ui/live-steer.js"));
static BAKEOFF_JS: CachedAsset = CachedAsset::new("bakeoff.js", include_bytes!("../ui/bakeoff.js"));
static PREVIEW_ORIGIN_JS: CachedAsset = CachedAsset::new(
    "preview-origin.js",
    include_bytes!("../ui/preview-origin.js"),
);
static SHIP_JS: CachedAsset = CachedAsset::new("ship.js", include_bytes!("../ui/ship.js"));
static PINS_JS: CachedAsset = CachedAsset::new("pins.js", include_bytes!("../ui/pins.js"));
static VISUAL_INTAKE_JS: CachedAsset =
    CachedAsset::new("visual-intake.js", include_bytes!("../ui/visual-intake.js"));
static PHONE_PAIR_JS: CachedAsset =
    CachedAsset::new("phone-pair.js", include_bytes!("../ui/phone-pair.js"));
static PROVIDER_CONNECT_JS: CachedAsset = CachedAsset::new(
    "provider-connect.js",
    include_bytes!("../ui/provider-connect.js"),
);
static COMPOSER_CONTEXT_JS: CachedAsset = CachedAsset::new(
    "composer-context.js",
    include_bytes!("../ui/composer-context.js"),
);
static PLAN_CARD_JS: CachedAsset =
    CachedAsset::new("plan-card.js", include_bytes!("../ui/plan-card.js"));
static HOME_QUICKSTART_JS: CachedAsset = CachedAsset::new(
    "home-quickstart.js",
    include_bytes!("../ui/home-quickstart.js"),
);
static BUSINESS_STARTERS_JS: CachedAsset = CachedAsset::new(
    "business-starters.js",
    include_bytes!("../ui/business-starters.js"),
);
static EXPERIENCE_MODE_JS: CachedAsset = CachedAsset::new(
    "experience-mode.js",
    include_bytes!("../ui/experience-mode.js"),
);
static BUILDER_LAUNCH_CSS: CachedAsset = CachedAsset::new(
    "builder-launch.css",
    include_bytes!("../ui/builder-launch.css"),
);
static STATE_FILES_JS: CachedAsset =
    CachedAsset::new("state-files.js", include_bytes!("../ui/state-files.js"));
static STUDIO_HUB_JS: CachedAsset =
    CachedAsset::new("studio-hub.js", include_bytes!("../ui/studio-hub.js"));
static STUDIO_FULLSTACK_CSS: CachedAsset = CachedAsset::new(
    "studio-fullstack.css",
    include_bytes!("../ui/studio-fullstack.css"),
);

static PROJECT_TOOLS: CachedAsset =
    CachedAsset::new("project-tools.js", include_bytes!("../ui/project-tools.js"));

async fn project_tools(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &PROJECT_TOOLS)
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/chat-visuals.js", get(visuals_js))
        .route("/chat-diagrams.js", get(diagrams_js))
        .route("/chat-visuals.css", get(visuals_css))
        .route("/rc-icons.js", get(rc_icons_js))
        .route("/studio-fullstack.css", get(studio_fullstack_css))
        .route("/builder-launch.css", get(builder_launch_css))
        .route("/chat-activity.js", get(activity_js))
        .route("/chat-images.js", get(images_js))
        .route("/chat-media.js", get(media_js))
        .route("/receipt.js", get(receipt_js))
        .route("/change-review.js", get(change_review_js))
        .route("/changes-panel.js", get(changes_panel_js))
        .route("/run-choices.js", get(run_choices_js))
        .route("/file-tour.js", get(file_tour_js))
        .route("/app-creator.js", get(app_creator_js))
        .route("/work-receipt.js", get(work_receipt_js))
        .route("/live-steer.js", get(live_steer_js))
        .route("/bakeoff.js", get(bakeoff_js))
        .route("/preview-origin.js", get(preview_origin_js))
        .route("/ship.js", get(ship_js))
        .route("/pins.js", get(pins_js))
        .route("/visual-intake.js", get(visual_intake_js))
        .route("/phone-pair.js", get(phone_pair_js))
        .route("/provider-connect.js", get(provider_connect_js))
        .route("/composer-context.js", get(composer_context_js))
        .route("/plan-card.js", get(plan_card_js))
        .route("/home-quickstart.js", get(home_quickstart_js))
        .route("/project-tools.js", get(project_tools))
        .route("/business-starters.js", get(business_starters_js))
        .route("/experience-mode.js", get(experience_mode_js))
        .route("/studio-hub.js", get(studio_hub_js))
        .route("/state-files.js", get(state_files_js))
        .merge(project_media::routes())
        .merge(provider_connect_api::routes())
        .merge(context_suggest_api::routes())
        .merge(librarian_api::routes())
        .merge(mcp_catalog_api::routes())
        .merge(file_tour_api::routes())
        .merge(hunk_actions_api::routes())
        .merge(lessons_api::routes())
        .merge(visual_audit_api::routes())
        .merge(tool_stream_api::routes())
        .merge(runtime_telemetry_api::routes())
        .merge(bakeoff_api::routes())
        .merge(crate::labs::routes())
        .merge(dev_proxy_api::routes())
        .merge(ship_api::routes())
        .merge(app_db_api::routes())
        .merge(pins_api::routes())
        .merge(visual_intake_api::routes())
        .merge(state_files_api::routes())
        .merge(undo_api::routes())
        .merge(update_api::routes())
        .merge(workspace_bridge_api::routes())
}

async fn studio_fullstack_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/css; charset=utf-8",
        &STUDIO_FULLSTACK_CSS,
    )
}

async fn state_files_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &STATE_FILES_JS)
}

async fn rc_icons_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &RC_ICONS_JS)
}

async fn pins_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &PINS_JS)
}

async fn visual_intake_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &VISUAL_INTAKE_JS)
}

async fn phone_pair_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &PHONE_PAIR_JS)
}

async fn provider_connect_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &PROVIDER_CONNECT_JS)
}

async fn composer_context_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &COMPOSER_CONTEXT_JS)
}

async fn plan_card_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &PLAN_CARD_JS)
}

async fn home_quickstart_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &HOME_QUICKSTART_JS)
}

async fn business_starters_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &BUSINESS_STARTERS_JS)
}

async fn experience_mode_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &EXPERIENCE_MODE_JS)
}

async fn builder_launch_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(
        &headers,
        &state,
        "text/css; charset=utf-8",
        &BUILDER_LAUNCH_CSS,
    )
}

async fn studio_hub_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &STUDIO_HUB_JS)
}

async fn live_steer_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &LIVE_STEER_JS)
}

async fn bakeoff_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &BAKEOFF_JS)
}

async fn preview_origin_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &PREVIEW_ORIGIN_JS)
}

async fn ship_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &SHIP_JS)
}

async fn file_tour_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &FILE_TOUR_JS)
}

async fn app_creator_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &APP_CREATOR_JS)
}

async fn work_receipt_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &WORK_RECEIPT_JS)
}

async fn media_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &MEDIA_JS)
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
