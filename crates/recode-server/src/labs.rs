//! The labs switch.
//!
//! Four features open something to other people or machines: phone pairing, shared rooms, jam links
//! and preview links (portals). Their routes answer `403 labs_off` until the switch is on. It starts
//! off.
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
//!
//! A build without the Cargo feature `labs` has none of them, and neither remote agents nor Walk Away, which
//! ask for no switch. There the switch stays off, the routes of all six answer `501 feature_not_built`, and the
//! page says so. The rest of the server reaches them only through `labs/built.rs`.

use crate::{CachedAsset, Shared, api_authenticated, asset_cached, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

#[cfg(feature = "labs")]
#[path = "labs/built.rs"]
mod parts;
#[cfg(not(feature = "labs"))]
#[path = "labs/missing.rs"]
mod parts;

pub(crate) use parts::{
    IS_BUILT, Kept, feature_routes, open_saved_runs, stores, walkaway_board_cards,
};

const CHOICE: &str = "the labs switch";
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

/// What only a build with labs has, and what no switch holds back there.
const WITHOUT_SWITCH: [Feature; 2] = [
    Feature {
        key: "cloud_agents",
        name: "Remote agents",
        limit: "What a remote agent changed in a submodule does not come back from another machine.",
        roots: &["/api/orbs"],
        bot_segments: &[],
    },
    Feature {
        key: "walk_away",
        name: "Background runs",
        limit: "Codex says what it used only when it is done, so it cannot be stopped at its spend limit.",
        roots: &["/api/walkaway"],
        bot_segments: &[],
    },
];

/// What the switch holds back.
pub(crate) const FEATURES: [Feature; 4] = [
    Feature {
        key: "phone_pairing",
        name: "Phone pairing",
        limit: "Every device in your network can reach the part that the phone talks to, and an app that \
                you preview on the phone could use the remote control.",
        roots: &["/api/phone-pair"],
        bot_segments: &[],
    },
    Feature {
        key: "shared_rooms",
        name: "Shared rooms",
        limit: "Anyone who has the link of a room can read that chat and write in it.",
        roots: &["/api/multiplayer", "/shared"],
        bot_segments: &[],
    },
    Feature {
        key: "jam_links",
        name: "Jam links",
        limit: "Anyone who has a jam link can watch that canvas, and draw on it if you allowed \
                that. A link for another computer can be reached by every device in your network, and what \
                is sent is not encrypted.",
        roots: &["/api/jam", "/jam"],
        bot_segments: &[],
    },
    Feature {
        key: "portals",
        name: "Preview links",
        limit: "The page behind a preview link could do what this dashboard can do, and your browser sends \
                its session value to every program on this computer that serves pages.",
        roots: &["/portal", "/box", "/api/bots/cloud/ports"],
        bot_segments: &["portals", "portal-feedback"],
    },
];

fn is_under(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The one of `features` that answers on `path`, if any.
fn feature_for_path(features: &'static [Feature], path: &str) -> Option<&'static Feature> {
    let bot_segment = path
        .strip_prefix("/api/bots/")
        .and_then(|rest| rest.split('/').nth(1));
    features.iter().find(|feature| {
        feature.roots.iter().any(|root| is_under(path, root))
            || bot_segment.is_some_and(|segment| feature.bot_segments.contains(&segment))
    })
}

fn choice_file(state: &Shared) -> Option<StateFile> {
    let dirs = state.resolve_dirs()?;
    Some(StateFile::private(dirs.data.join(CHOICE_FILE)))
}

/// The saved choice, for the list of damaged files. Every build has it.
pub(crate) fn choice_store(state: &Shared) -> Option<Store> {
    Some(Store::of::<Choice>(CHOICE, choice_file(state)?))
}

#[derive(Default, Deserialize, Serialize)]
struct Choice {
    enabled: bool,
}

/// The saved choice. A missing or damaged file means off. The dashboard lists a damaged one.
fn saved_choice(state: &Shared) -> bool {
    choice_file(state)
        .and_then(|file| file.read::<Choice>().ok())
        .is_some_and(|choice| choice.enabled)
}

/// Whether the labs features answer.
pub(crate) fn is_on(state: &Shared) -> bool {
    IS_BUILT
        && state
            .cloud_access
            .labs_for_this_run
            .unwrap_or_else(|| saved_choice(state))
}

fn save_choice(state: &Shared, enabled: bool) -> Result<(), String> {
    let file = choice_file(state).ok_or("there is no data folder to save the choice in")?;
    let saved = file.update(|choice: &mut Choice| {
        *choice = Choice { enabled };
        Ok::<_, StateFileError>(())
    });
    saved.map_err(|error| error.to_string())
}

const NOT_BUILT: &str = "This build of recode has no labs features. `recode update` installs the released \
                         build, which has them; when you build it yourself, add `--features labs`.";

fn not_built(state: &Shared, feature: &Feature) -> Response {
    let body =
        json!({ "error": "feature_not_built", "feature": feature.key, "message": NOT_BUILT });
    json_response(state, StatusCode::NOT_IMPLEMENTED, body)
}

fn is_off(state: &Shared, feature: &Feature) -> Response {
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

/// Refuses a request for a route that this build does not have, or that the switch holds back. Every other
/// request passes.
pub(crate) async fn gate(
    State(state): State<Arc<Shared>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let switched = feature_for_path(&FEATURES, path);
    if !IS_BUILT && let Some(feature) = switched.or(feature_for_path(&WITHOUT_SWITCH, path)) {
        return not_built(&state, feature);
    }
    match switched {
        Some(feature) if !is_on(&state) => is_off(&state, feature),
        _ => next.run(request).await,
    }
}

/// What the switch holds back or, in a build without labs, all that is missing.
fn listed() -> impl Iterator<Item = &'static Feature> {
    let missing = WITHOUT_SWITCH.iter().filter(|_| !IS_BUILT);
    missing.chain(&FEATURES)
}

fn state_json(state: &Shared) -> serde_json::Value {
    let features: Vec<_> = listed()
        .map(|feature| json!({ "key": feature.key, "name": feature.name, "limit": feature.limit }))
        .collect();
    json!({
        "enabled": is_on(state),
        "not_built": (!IS_BUILT).then_some(NOT_BUILT),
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
    if !IS_BUILT && choice.enabled {
        let body = json!({ "error": "feature_not_built", "message": NOT_BUILT });
        return json_response(&state, StatusCode::NOT_IMPLEMENTED, body);
    }
    if state.cloud_access.labs_for_this_run.is_some() {
        let message = "RECODE_LABS is set for this run, so the page cannot change it.";
        let body = json!({ "error": "set_for_this_run", "message": message });
        return json_response(&state, StatusCode::CONFLICT, body);
    }
    let shared = Arc::clone(&state);
    let saved = tokio::task::spawn_blocking(move || save_choice(&shared, choice.enabled));
    match saved.await.unwrap_or_else(|error| Err(error.to_string())) {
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
        feature_for_path(&FEATURES, path).map(|feature| feature.key)
    }

    #[test]
    fn each_labs_route_belongs_to_its_feature() {
        for (path, key) in [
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
    fn what_needs_no_switch_is_known_to_a_build_without_it() {
        for (path, key) in [
            ("/api/orbs", Some("cloud_agents")),
            ("/api/orbs/status", Some("cloud_agents")),
            ("/api/orbs/triggers/t1/poll", Some("cloud_agents")),
            ("/api/orbs/webhook/tok", Some("cloud_agents")),
            ("/api/walkaway/runs/r1/finish", Some("walk_away")),
            ("/api/walkaway/stream", Some("walk_away")),
            ("/api/orbsx", None),
        ] {
            let found = feature_for_path(&WITHOUT_SWITCH, path).map(|feature| feature.key);
            assert_eq!(found, key, "{path}");
        }
    }

    #[test]
    fn a_path_that_only_looks_like_a_labs_route_is_left_alone() {
        for path in [
            "/",
            "/api/orbs",
            "/api/walkaway/runs",
            "/api/phone-pairs",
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
        for feature in FEATURES.iter().chain(&WITHOUT_SWITCH) {
            assert!(feature.limit.ends_with('.'), "{}", feature.name);
            assert!(!feature.roots.is_empty(), "{}", feature.name);
        }
    }
}
