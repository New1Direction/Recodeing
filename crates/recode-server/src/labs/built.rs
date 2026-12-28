//! The labs features of a build that has them: their routes, their state files, and what they keep open while the
//! dashboard runs. Stable code reaches them only through here, and through the routes.

use crate::Shared;
use crate::bots_cloud_api::{multiplayer_api, orb_fleet_api, portal_proxy};
use crate::chat_visuals_assets::phone_pair_api;
use crate::provider_detect::Detector;
use crate::swarm_api::jam::guests;
use crate::walkaway::{self, WalkAwayManager};
use axum::Router;
use axum::routing::{any, delete, get, post};
use recode_ext::state_file::Store;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub(crate) const IS_BUILT: bool = true;

/// What the labs features keep open. Nothing is, until one of them is used.
pub(crate) struct Kept {
    data_dir: Option<PathBuf>,
    recode: PathBuf,
    detector: Arc<Detector>,
    walkaway: OnceLock<Arc<WalkAwayManager>>,
}

impl Kept {
    pub(crate) fn new(data_dir: Option<PathBuf>, recode: &Path, detector: Arc<Detector>) -> Self {
        Self {
            data_dir,
            recode: recode.to_path_buf(),
            detector,
            walkaway: OnceLock::new(),
        }
    }

    /// The runs of Walk Away. The first call reads the saved ones, and settles those that were cut off.
    pub(crate) fn walkaway(&self) -> &Arc<WalkAwayManager> {
        self.walkaway.get_or_init(|| {
            walkaway::manager(
                self.data_dir.clone(),
                &self.recode,
                Arc::clone(&self.detector),
            )
        })
    }

    pub(crate) fn shut_down(&self) {
        if let Some(manager) = self.walkaway.get() {
            manager.shutdown_all();
        }
    }
}

/// Opens the saved runs of Walk Away when there are any, so that no request waits for it, and one that was cut off
/// is settled. Reads files.
pub(crate) fn open_saved_runs(state: &Shared) {
    let saved = state
        .labs
        .data_dir
        .as_deref()
        .map(walkaway::saved_runs_file);
    if saved.is_some_and(|file| file.exists()) {
        state.labs.walkaway();
    }
}

pub(crate) fn feature_routes() -> Router<Arc<Shared>> {
    Router::new()
        .merge(orb_fleet_api::routes())
        .merge(multiplayer_api::routes())
        .merge(phone_pair_api::routes())
        .merge(walkaway::router())
        .merge(guests::routes())
        .merge(portals())
}

/// Preview links: what a portal or a box serves, and a bot's portals.
fn portals() -> Router<Arc<Shared>> {
    Router::new()
        .route("/portal/{id}", any(portal_proxy::proxy_portal_root))
        .route("/portal/{id}/", any(portal_proxy::proxy_portal_root))
        .route("/portal/{id}/{*rest}", any(portal_proxy::proxy_portal_path))
        .route("/box/{slug}", any(portal_proxy::proxy_box_root))
        .route("/box/{slug}/", any(portal_proxy::proxy_box_root))
        .route("/box/{slug}/{*rest}", any(portal_proxy::proxy_box_path))
        .route("/api/bots/cloud/ports", get(portal_proxy::discover_ports))
        .route(
            "/api/bots/{id}/portals",
            get(portal_proxy::list_portals).post(portal_proxy::create_portal),
        )
        .route(
            "/api/bots/{id}/portals/{portal_id}/stop",
            post(portal_proxy::stop_portal),
        )
        .route(
            "/api/bots/{id}/portals/{portal_id}",
            delete(portal_proxy::delete_portal),
        )
        .route(
            "/api/bots/{id}/portal-feedback",
            post(portal_proxy::submit_portal_feedback),
        )
}

pub(crate) fn stores(state: &Shared) -> Vec<Store> {
    orb_fleet_api::stores(state)
}

/// Projects any already-opened Walk Away runs into Coordinator Board Kanban cards.
pub(crate) fn walkaway_board_cards(state: &Shared) -> Vec<serde_json::Value> {
    let Some(mgr) = state.labs.walkaway.get() else {
        return Vec::new();
    };
    mgr.runs_for(None)
        .into_iter()
        .map(|run| {
            let status = serde_json::to_value(run.state)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "running".to_owned());
            let lane = match status.as_str() {
                "queued" | "starting" => "queued",
                "running" => "working",
                "fuse_blown" | "paused" | "needs_approval" => "needs_human",
                "completed" | "ready" => "ready_review",
                "merged" => "merged",
                _ => "rejected",
            };
            serde_json::json!({
                "id": format!("walkaway:{}", run.id),
                "item_id": run.id,
                "source": "walkaway",
                "lane": lane,
                "title": run.title,
                "subtitle": format!("{} · {} · {}", run.branch, run.model, status),
                "status": status,
                "updated_ms": run.updated_ms,
            })
        })
        .collect()
}
