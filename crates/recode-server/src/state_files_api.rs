//! The way out of a damaged state file. A page asks which ones are damaged (`GET /api/state-files`)
//! and, when the person wants a fresh start, has one set aside (`POST /api/state-files/set-aside`):
//! it is renamed beside itself with a date, never deleted, and its feature starts empty.
//!
//! Every module that keeps a state file gives its [`Store`] to the one list here. The path in a
//! request only picks from that list, so nothing else on the computer can be renamed.
//!
//! Limits: the files of the open project and Recodeing's own are looked at, not those of other
//! projects. A damaged `confirmed-keys.json` (the keys that may be published) is not in the list: only the
//! refusal to publish names it. Each time all of them are read. A file that is not damaged is not set
//! aside, nor is one that cannot be opened: what is in it is not known, and that can pass.

use super::{app_db_api, bakeoff_api, lessons_api, pins_api, runtime_telemetry_api, ship_api};
use crate::state_reply::{Refusal, respond};
use crate::{Shared, api_authenticated, json_response, status_response};
use crate::{automations_api, field_api, materials_api, trace_vault_api, wallpaper_api};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use recode_ext::state_file::Store;
use recode_ext::{allowed_outside, folder_network, mcp_catalog, secrets, turn_undo};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/state-files", get(list_damaged))
        .route("/api/state-files/set-aside", post(set_aside))
}

fn stores(state: &Shared) -> Vec<Store> {
    let mut stores = automations_api::stores(state);
    stores.extend(crate::labs::stores(state));
    let of_modules = [
        app_db_api::store(state),
        bakeoff_api::store(state),
        crate::corrections_api::store(state),
        crate::labs::choice_store(state),
        field_api::store(state),
        lessons_api::store(state),
        materials_api::store(state),
        crate::panels_api::store(state),
        pins_api::store(state),
        runtime_telemetry_api::store(state),
        ship_api::answers_store(state),
        ship_api::store(state),
        trace_vault_api::state::store(state),
        wallpaper_api::store(state),
    ];
    stores.extend(of_modules.into_iter().flatten());
    if let Some(dirs) = state.resolve_dirs() {
        stores.extend(turn_undo::stores(&state.current_project(), &dirs.data));
        stores.extend([secrets::store(&dirs), mcp_catalog::store(&dirs.data)]);
        stores.extend([
            allowed_outside::store(&dirs.outside_sandbox_file()),
            folder_network::store(&dirs.sandbox_network_file()),
        ]);
        stores.extend(recode_mcp::approval::stores(&dirs));
    }
    stores
}

fn name(store: &Store) -> String {
    store.path().display().to_string()
}

async fn list_damaged(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let stores = stores(&state);
    let damaged = stores.iter().filter_map(|store| {
        let message = store.damage()?.to_string();
        Some(json!({ "file": name(store), "what": store.what(), "message": message }))
    });
    let damaged: Vec<Value> = damaged.collect();
    json_response(&state, StatusCode::OK, json!({ "damaged": damaged }))
}

#[derive(Deserialize)]
struct SetAsideRequest {
    file: String,
}

async fn set_aside(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let Ok(request) = serde_json::from_slice::<SetAsideRequest>(&body) else {
        return Refusal::new(StatusCode::BAD_REQUEST, "invalid_json").answer(&state);
    };
    respond(&state, set_file_aside(&state, &request.file))
}

fn set_file_aside(state: &Shared, file: &str) -> Result<Value, Refusal> {
    let stores = stores(state);
    let store = stores.iter().find(|store| name(store) == file);
    let store = store.ok_or_else(|| {
        let message = "This is not a file that Recodeing keeps for itself or for this project.";
        Refusal::new(StatusCode::NOT_FOUND, message)
    })?;
    let moved = store.set_aside()?.ok_or_else(|| {
        let message = "The file is not damaged now, so it was left where it is.";
        Refusal::new(StatusCode::CONFLICT, message)
    })?;
    Ok(json!({ "ok": true, "moved_to": moved.display().to_string() }))
}
