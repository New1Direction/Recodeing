//! What a guest with a link can reach, and how the person at the dashboard makes and closes links.
//!
//! | Who | Routes | Checked by |
//! | --- | --- | --- |
//! | The person at the dashboard | `/api/jam/invites` | the dashboard's token and origin |
//! | A guest | `/jam/{token}`, `/api/jam/{token}/*` | the token in the link |
//!
//! `guest_routes` is all the door answers. Nothing in it reaches past the one canvas.

use super::canvas::Say;
use super::http::{
    Guest, MAX_BODY_BYTES, Pointer, Watch, answered, host_swarm, page_files, pass_cursor,
    read_body, refused, stream,
};
use super::invites::{self, Invite};
use super::{send, with_canvas};
use crate::{Shared, api_authenticated, apply_security_headers, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_WAITING_SAYS: usize = 20;
const MAX_SAY_CHARS: usize = 600;

/// The routes of links on the dashboard's own address. The page's files are there already.
pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/jam/invites", post(create_invite))
        .route("/api/jam/invites/{swarm}", delete(close_invites))
        .merge(of_guests())
}

/// Everything a guest can reach through the door.
pub(super) fn guest_routes() -> Router<Arc<Shared>> {
    of_guests().merge(page_files())
}

fn of_guests() -> Router<Arc<Shared>> {
    Router::new()
        .route("/jam/{token}", get(guest_page))
        .route("/api/jam/{token}/live", get(guest_live))
        .route("/api/jam/{token}/draw", post(guest_draw))
        .route("/api/jam/{token}/cursor", post(guest_cursor))
        .route("/api/jam/{token}/say", post(guest_say))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

#[derive(Deserialize)]
struct NewInvite {
    swarm_id: String,
    #[serde(default)]
    may_draw: bool,
    #[serde(default)]
    network: bool,
}

async fn create_invite(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let wanted: NewInvite = match read_body(&state, &body) {
        Ok(wanted) => wanted,
        Err(response) => return *response,
    };
    let swarm = match host_swarm(&state, &headers, &wanted.swarm_id, true) {
        Ok(swarm) => swarm,
        Err(response) => return *response,
    };
    let made = invites::create(&state, &swarm, wanted.may_draw, wanted.network).await;
    answered(&state, made)
}

async fn close_invites(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match host_swarm(&state, &headers, &id, true) {
        Ok(swarm) => {
            invites::close(&swarm);
            json_response(&state, StatusCode::OK, json!({ "ok": true }))
        }
        Err(response) => *response,
    }
}

async fn guest_page(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
) -> Response {
    let (status, body) = if invites::find(&token).is_some() {
        (
            StatusCode::OK,
            "<main id=\"jam-guest\"></main><script src=\"/jam.js\" defer></script>",
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            "<p class=\"jam-gone\">This link is closed or has run out. Ask for a new one.</p>",
        )
    };
    let page = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>Recodeing jam</title><link rel=\"stylesheet\" href=\"/jam.css\"></head>\
         <body class=\"jam-guest-page\">{body}</body></html>"
    );
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        page,
    )
        .into_response();
    apply_security_headers(&mut response, &state);
    response
}

/// Who a guest says they are. It tells guests apart; it does not prove anything.
#[derive(Deserialize)]
struct Who {
    name: String,
    window: String,
}

fn guest(state: &Shared, token: &str, who: &Who) -> Result<(Invite, String), Box<Response>> {
    let gone = || {
        Box::new(refused(
            state,
            StatusCode::NOT_FOUND,
            "This link is closed.",
        ))
    };
    let link = invites::find(token).ok_or_else(gone)?;
    let name = invites::guest_name(&who.name, &who.window).ok_or_else(|| {
        Box::new(refused(
            state,
            StatusCode::BAD_REQUEST,
            "A guest needs a name.",
        ))
    })?;
    Ok((link, name))
}

async fn guest_live(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    Query(who): Query<Who>,
) -> Response {
    match guest(&state, &token, &who) {
        Ok((link, name)) => {
            let guest = Guest {
                may_draw: link.may_draw,
                is_welcome: Box::new(move || invites::find(&link.token).is_some()),
            };
            stream(Watch::new(state, link.swarm_id, name, Some(guest)))
        }
        Err(response) => *response,
    }
}

async fn guest_draw(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    Query(who): Query<Who>,
    body: Bytes,
) -> Response {
    let (link, name) = match guest(&state, &token, &who) {
        Ok(found) => found,
        Err(response) => return *response,
    };
    if !link.may_draw {
        return refused(
            &state,
            StatusCode::FORBIDDEN,
            "This link is for watching only.",
        );
    }
    let sent: Value = match read_body(&state, &body) {
        Ok(sent) => sent,
        Err(response) => return *response,
    };
    // Only these two fields count: a guest's request cannot name another painter.
    let request = json!({ "marks": sent["marks"], "erase": sent["erase"] });
    answered(&state, super::draw(&state, &link.swarm_id, &name, &request))
}

async fn guest_cursor(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    Query(who): Query<Who>,
    body: Bytes,
) -> Response {
    let (link, name) = match guest(&state, &token, &who) {
        Ok(found) => found,
        Err(response) => return *response,
    };
    match read_body::<Pointer>(&state, &body) {
        Ok(at) => {
            pass_cursor(&link.swarm_id, &name, &at);
            json_response(&state, StatusCode::OK, json!({ "ok": true }))
        }
        Err(response) => *response,
    }
}

async fn guest_say(
    State(state): State<Arc<Shared>>,
    AxumPath(token): AxumPath<String>,
    Query(who): Query<Who>,
    body: Bytes,
) -> Response {
    #[derive(Deserialize)]
    struct Words {
        text: String,
    }
    let (link, name) = match guest(&state, &token, &who) {
        Ok(found) => found,
        Err(response) => return *response,
    };
    if !link.may_draw {
        return refused(
            &state,
            StatusCode::FORBIDDEN,
            "This link is for watching only.",
        );
    }
    match read_body::<Words>(&state, &body) {
        Ok(words) => answered(
            &state,
            hold_say(&state, &link.swarm_id, &name, &words.text).map(|()| json!({ "ok": true })),
        ),
        Err(response) => *response,
    }
}

/// Holds a guest's message for the host. A guest's words never reach an agent by themselves.
fn hold_say(state: &Shared, swarm_id: &str, by: &str, text: &str) -> Result<(), String> {
    let clean: String = recode_tape::redact::redact_string(text.trim())
        .0
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(MAX_SAY_CHARS)
        .collect();
    if clean.is_empty() {
        return Err("the message is empty".to_string());
    }
    let says = with_canvas(state, swarm_id, |canvas| {
        if canvas.says.len() >= MAX_WAITING_SAYS {
            return Err("the host has not read the messages before this one yet".to_string());
        }
        let id = canvas.says.last().map_or(1, |say| say.id + 1);
        canvas.says.push(Say {
            id,
            by: by.to_string(),
            text: clean,
        });
        Ok(json!(canvas.says))
    })?
    .ok_or("this swarm has no canvas yet")??;
    send(
        swarm_id,
        None,
        true,
        &json!({ "type": "says", "says": says }),
    );
    Ok(())
}
