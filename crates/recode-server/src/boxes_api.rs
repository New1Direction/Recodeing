//! 1-Click Always-On Boxes HTTP API (`/api/bots/cloud/boxes/*`).

use crate::bots_api::{blocking, guard, parse, read_allowed};
use crate::{Shared, json_response, origin_matches};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_bots::boxes as box_ctrl;
use recode_bots::store::{bots, boxes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
struct CreateBoxBody {
    slug: String,
    name: String,
    command: String,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    runtime: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    health_path: Option<String>,
    #[serde(default = "default_true")]
    auto_start: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct EditBoxBody {
    instruction: String,
}

pub(crate) async fn list_all_boxes(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        let items = boxes::list_all(conn)?;
        Ok(json!({ "boxes": items }))
    })
    .await
}

pub(crate) async fn list_bot_boxes(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    blocking(&state, move |conn| {
        bots::get(conn, &id)?;
        let items = boxes::list_for_bot(conn, &id)?;
        Ok(json!({ "boxes": items }))
    })
    .await
}

pub(crate) async fn create_box(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let req: CreateBoxBody = guard!(parse(&state, &headers, &body));
    let Some(data_dir) = state.bots.as_ref().map(|b| b.data_dir.clone()) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "bots disabled" }),
        );
    };
    blocking(&state, move |conn| {
        let bot = bots::get(conn, &id)?;
        let workdir = req
            .workdir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| bot.project_path.clone());
        let created = boxes::create(
            conn,
            &boxes::NewBox {
                bot_id: id,
                slug: req.slug,
                name: req.name,
                runtime: req.runtime,
                workdir,
                command: req.command,
                port: req.port,
                health_path: req.health_path,
            },
        )?;
        let record = if req.auto_start {
            box_ctrl::start_box(conn, &data_dir, &created.slug)?
        } else {
            created
        };
        let url = format!("/box/{}/", record.slug);
        Ok(json!({ "box": record, "url": url }))
    })
    .await
}

pub(crate) async fn start_box(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    let Some(data_dir) = state.bots.as_ref().map(|b| b.data_dir.clone()) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "bots disabled" }),
        );
    };
    blocking(&state, move |conn| {
        let record = box_ctrl::start_box(conn, &data_dir, &slug)?;
        Ok(json!({ "box": record, "url": format!("/box/{}/", record.slug) }))
    })
    .await
}

pub(crate) async fn stop_box(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        let record = box_ctrl::stop_box(conn, &slug)?;
        Ok(json!({ "box": record }))
    })
    .await
}

pub(crate) async fn restart_box(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    let Some(data_dir) = state.bots.as_ref().map(|b| b.data_dir.clone()) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "bots disabled" }),
        );
    };
    blocking(&state, move |conn| {
        let record = box_ctrl::restart_box(conn, &data_dir, &slug)?;
        Ok(json!({ "box": record, "url": format!("/box/{}/", record.slug) }))
    })
    .await
}

pub(crate) async fn check_box_health(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        let record = box_ctrl::probe_box_health(conn, &slug)?;
        Ok(json!({ "box": record }))
    })
    .await
}

pub(crate) async fn get_box_logs(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    let Some(data_dir) = state.bots.as_ref().map(|b| b.data_dir.clone()) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "bots disabled" }),
        );
    };
    blocking(&state, move |conn| {
        let logs = box_ctrl::read_box_logs(conn, &data_dir, &slug)?;
        Ok(json!({ "slug": slug, "logs": logs }))
    })
    .await
}

pub(crate) async fn edit_box(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
    body: Bytes,
) -> Response {
    let req: EditBoxBody = guard!(parse(&state, &headers, &body));
    blocking(&state, move |conn| {
        let seq = box_ctrl::send_box_edit(conn, &slug, &req.instruction)?;
        let record = boxes::get_by_slug(conn, &slug)?;
        Ok(json!({ "ok": true, "seq": seq, "bot_id": record.bot_id, "slug": slug }))
    })
    .await
}

pub(crate) async fn delete_box(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(slug): AxumPath<String>,
) -> Response {
    guard!(read_allowed(&state, &headers));
    if !origin_matches(&headers, &state) {
        return json_response(
            &state,
            StatusCode::FORBIDDEN,
            json!({ "error": "forbidden" }),
        );
    }
    let Some(data_dir) = state.bots.as_ref().map(|b| b.data_dir.clone()) else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "bots disabled" }),
        );
    };
    blocking(&state, move |conn| {
        box_ctrl::delete_box(conn, &data_dir, &slug)?;
        Ok(json!({ "deleted": slug }))
    })
    .await
}
