//! The labs switch.
//!
//! Six features keep fewer limits than the rest of Recodeing: remote agents, Walk Away, phone
//! pairing, shared rooms, jam links and preview links (portals). Their routes answer `403 labs_off` until
//! the switch is on. It starts off.
//!
//! The choice is saved in `labs.json` in the data folder and changed from the dashboard's Labs
//! page (`POST /api/labs`, which needs the dashboard's token and origin). `RECODE_LABS=1` or
//! `RECODE_LABS=0` sets it for one run without saving it, and then the page cannot change it.
//!
//! Limits: the switch covers the routes listed in [`FEATURES`], by path. A labs route added
//! under a new path is not covered until it is listed here. The page scripts and styles of
//! these features are still served; they call routes that refuse. A phone bridge that is
//! already running keeps running after the switch goes off, until the dashboard stops; what it
//! forwards to labs routes is refused.

use crate::{CachedAsset, Shared, api_authenticated, asset_cached, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

const CHOICE_FILE: &str = "labs.json";
const MAX_BODY_BYTES: usize = 256;
const JS: &str = "text/javascript; charset=utf-8";
static LABS_JS: CachedAsset = CachedAsset::new("labs.js", include_bytes!("../ui/labs.js"));

/// One labs feature: its name, the limit it does not keep, and the paths it answers on.
pub(crate) struct Feature {
    key: &'static str,
    name: &'static str,
    limit: &'static str,
    /// Path roots: the root itself and everything under it.
    roots: &'static [&'static str],
    /// The segment after `/api/bots/{id}/` that belongs to this feature, if any.
    bot_segments: &'static [&'static str],
}

pub(crate) const FEATURES: [Feature; 6] = [
    Feature {
        key: "cloud_agents",
        name: "Remote agents",
        limit: "A remote agent on another machine does not keep the spend ceiling.",
        roots: &["/api/orbs"],
        bot_segments: &[],
    },
    Feature {
        key: "walk_away",
        name: "Walk Away",
        limit: "Walk Away records the cost of its runs as zero.",
        roots: &["/api/walkaway"],
        bot_segments: &[],
    },
    Feature {
        key: "phone_pairing",
        name: "Phone pairing",
        limit: "The phone bridge listens on every network interface, and on the phone a \
                previewed app shares an origin with the remote control.",
        roots: &["/api/phone-pair"],
        bot_segments: &[],
    },
    Feature {
        key: "shared_rooms",
        name: "Shared rooms",
        limit: "Anyone who has a room's link can read that thread and post to it.",
        roots: &["/api/multiplayer", "/shared"],
        bot_segments: &[],
    },
    Feature {
        key: "jam_links",
        name: "Jam links",
        limit: "Anyone who has a jam link can watch that canvas, and draw on it if you allowed \
                that. A link for another machine opens a port on every network interface, over \
                plain HTTP.",
        roots: &["/api/jam", "/jam"],
        bot_segments: &[],
    },
    Feature {
        key: "portals",
        name: "Preview links",
        limit: "A preview link's page is served on the dashboard's own origin, and its session \
                value is sent to every server on 127.0.0.1.",
        roots: &["/portal", "/box", "/api/bots/cloud/ports"],
        bot_segments: &["portals", "portal-feedback"],
    },
];

fn is_under(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The labs feature that answers on `path`, if any.
pub(crate) fn feature_for_path(path: &str) -> Option<&'static Feature> {
    let bot_segment = path
        .strip_prefix("/api/bots/")
        .and_then(|rest| rest.split('/').nth(1));
    FEATURES.iter().find(|feature| {
        feature.roots.iter().any(|root| is_under(path, root))
            || bot_segment.is_some_and(|segment| feature.bot_segments.contains(&segment))
    })
}

fn choice_file(state: &Shared) -> Option<PathBuf> {
    state.resolve_dirs().map(|dirs| dirs.data.join(CHOICE_FILE))
}

#[derive(Deserialize)]
struct Choice {
    enabled: bool,
}

/// The saved choice. A missing or unreadable file means off.
fn saved_choice(state: &Shared) -> bool {
    choice_file(state)
        .and_then(|file| fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice::<Choice>(&bytes).ok())
        .is_some_and(|choice| choice.enabled)
}

/// Whether the labs features answer.
pub(crate) fn is_on(state: &Shared) -> bool {
    state
        .cloud_access
        .labs_for_this_run
        .unwrap_or_else(|| saved_choice(state))
}

fn save_choice(state: &Shared, enabled: bool) -> Result<(), String> {
    let file = choice_file(state).ok_or("there is no data folder to save the choice in")?;
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    let body = json!({ "enabled": enabled }).to_string();
    fs::write(&file, body).map_err(|error| error.to_string())
}

fn refusal(state: &Shared, feature: &Feature) -> Response {
    json_response(
        state,
        StatusCode::FORBIDDEN,
        json!({
            "error": "labs_off",
            "feature": feature.key,
            "message": format!(
                "{} is a labs feature, and labs is off. Turn it on in the dashboard, on the \
                 Labs page, or start recode with RECODE_LABS=1.",
                feature.name
            ),
        }),
    )
}

/// Refuses a request for a labs route while the switch is off. Every other request passes.
pub(crate) async fn gate(
    State(state): State<Arc<Shared>>,
    request: Request,
    next: Next,
) -> Response {
    match feature_for_path(request.uri().path()) {
        Some(feature) if !is_on(&state) => refusal(&state, feature),
        _ => next.run(request).await,
    }
}

fn state_json(state: &Shared) -> serde_json::Value {
    let features: Vec<_> = FEATURES
        .iter()
        .map(|feature| json!({ "key": feature.key, "name": feature.name, "limit": feature.limit }))
        .collect();
    json!({
        "enabled": is_on(state),
        "set_for_this_run": state.cloud_access.labs_for_this_run.is_some(),
        "features": features,
    })
}

async fn read_state(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    json_response(&state, StatusCode::OK, state_json(&state))
}

async fn write_state(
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
    let Ok(choice) = serde_json::from_slice::<Choice>(&body) else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    if state.cloud_access.labs_for_this_run.is_some() {
        let message = "RECODE_LABS is set for this run, so the page cannot change it.";
        let body = json!({ "error": "set_for_this_run", "message": message });
        return json_response(&state, StatusCode::CONFLICT, body);
    }
    match save_choice(&state, choice.enabled) {
        Ok(()) => json_response(&state, StatusCode::OK, state_json(&state)),
        Err(message) => {
            let body = json!({ "error": "not_saved", "message": message });
            json_response(&state, StatusCode::INTERNAL_SERVER_ERROR, body)
        }
    }
}

async fn labs_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &LABS_JS)
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/labs", get(read_state).post(write_state))
        .route("/labs.js", get(labs_js))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_for(path: &str) -> Option<&'static str> {
        feature_for_path(path).map(|feature| feature.key)
    }

    #[test]
    fn each_labs_route_belongs_to_its_feature() {
        for (path, key) in [
            ("/api/orbs", "cloud_agents"),
            ("/api/orbs/status", "cloud_agents"),
            ("/api/orbs/triggers/t1/poll", "cloud_agents"),
            ("/api/orbs/webhook/tok", "cloud_agents"),
            ("/api/walkaway/runs/r1/finish", "walk_away"),
            ("/api/walkaway/stream", "walk_away"),
            ("/api/phone-pair", "phone_pairing"),
            ("/api/phone-pair/qr.svg", "phone_pairing"),
            ("/api/multiplayer/rooms/r1/sync", "shared_rooms"),
            ("/api/multiplayer/public/tok/messages", "shared_rooms"),
            ("/shared/mp_room", "shared_rooms"),
            ("/api/jam/invites", "jam_links"),
            ("/api/jam/tok/draw", "jam_links"),
            ("/jam/tok", "jam_links"),
            ("/portal/p-1", "portals"),
            ("/portal/p-1/assets/app.js", "portals"),
            ("/box/demo/", "portals"),
            ("/api/bots/bot_1/portals", "portals"),
            ("/api/bots/bot_1/portals/p-1/stop", "portals"),
            ("/api/bots/bot_1/portal-feedback", "portals"),
            ("/api/bots/cloud/ports", "portals"),
        ] {
            assert_eq!(key_for(path), Some(key), "{path}");
        }
    }

    #[test]
    fn a_path_that_only_looks_like_a_labs_route_is_left_alone() {
        for path in [
            "/",
            "/api/orbsx",
            "/api/bots",
            "/api/bots/status",
            "/api/bots/bot_1/work",
            "/api/bots/cloud/boxes",
            "/api/bots/portals",
            "/shared-room.js",
            "/jam.js",
            "/api/swarms/sw-1/canvas/ticket",
            "/api/canvas/some-ticket/live",
            "/portal-overlay.js",
            "/walkaway.js",
            "/multiplayer.js",
            "/boxes",
            "/api/labs",
            "/api/providers/detect",
        ] {
            assert_eq!(key_for(path), None, "{path}");
        }
    }

    #[test]
    fn every_feature_states_a_limit_and_answers_somewhere() {
        for feature in &FEATURES {
            assert!(feature.limit.ends_with('.'), "{}", feature.name);
            assert!(!feature.roots.is_empty(), "{}", feature.name);
        }
    }
}
