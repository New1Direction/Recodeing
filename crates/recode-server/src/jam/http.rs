//! The jam's routes, and the event stream both kinds of page read.
//!
//! | Who | Routes | Checked by |
//! | --- | --- | --- |
//! | The person at the dashboard | `/api/swarms/{id}/canvas/*`, `/api/jam/invites` | the dashboard's token and origin |
//! | The dashboard's own stream | `/api/canvas/{ticket}/live` | a ticket the dashboard asked for, good once |
//! | A guest | `/jam/{token}`, `/api/jam/{token}/*` | the token in the link |
//! | Anyone | `/jam.js`, `/jam.css` | nothing: they are the page's own files |
//!
//! `guest_routes` is all the door answers. Nothing in it reaches past the one canvas.

use super::invites::{self, Invite};
use super::{Event as JamEvent, HOST, Here, SAVED_SIDE, jams, locked, picture, send, snapshot};
use crate::{
    CachedAsset, Shared, api_authenticated, apply_security_headers, asset_cached, host_matches,
    json_response, status_response,
};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

const MAX_BODY_BYTES: usize = 64 * 1024;
/// A pointer is passed on at most this often for each person.
const CURSOR_EVERY: Duration = Duration::from_millis(40);

static JAM_JS: CachedAsset = CachedAsset::new("jam.js", include_bytes!("../../ui/jam.js"));
static JAM_CSS: CachedAsset = CachedAsset::new("jam.css", include_bytes!("../../ui/jam.css"));

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/swarms/{id}/canvas/ticket", post(host_ticket))
        .route("/api/canvas/{ticket}/live", get(host_live))
        .route("/api/swarms/{id}/canvas/cursor", post(host_cursor))
        .route("/api/swarms/{id}/canvas/picture", get(host_picture))
        .route(
            "/api/swarms/{id}/canvas/says/{say}",
            post(pass_on).delete(drop_say),
        )
        .route("/api/jam/invites", post(create_invite))
        .route("/api/jam/invites/{swarm}", delete(close_invites))
        .merge(guest_routes())
}

/// Everything a guest can reach, on the dashboard's own address and through the door.
pub(super) fn guest_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/jam.js", get(jam_js))
        .route("/jam.css", get(jam_css))
        .route("/jam/{token}", get(guest_page))
        .route("/api/jam/{token}/live", get(guest_live))
        .route("/api/jam/{token}/draw", post(guest_draw))
        .route("/api/jam/{token}/cursor", post(guest_cursor))
        .route("/api/jam/{token}/say", post(guest_say))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

async fn jam_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &JAM_JS)
}

async fn jam_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, "text/css; charset=utf-8", &JAM_CSS)
}

fn refused(state: &Shared, status: StatusCode, message: &str) -> Response {
    json_response(state, status, json!({ "error": message }))
}

fn answered(state: &Shared, result: Result<Value, String>) -> Response {
    match result {
        Ok(value) => json_response(state, StatusCode::OK, value),
        Err(message) => refused(state, StatusCode::BAD_REQUEST, &message),
    }
}

fn read_body<T: DeserializeOwned>(state: &Shared, body: &Bytes) -> Result<T, Box<Response>> {
    serde_json::from_slice(body).map_err(|error| {
        Box::new(refused(
            state,
            StatusCode::BAD_REQUEST,
            &format!("Invalid JSON: {error}"),
        ))
    })
}

/// The swarm a host's request is about, once the request has shown it comes from the dashboard.
fn host_swarm(
    state: &Shared,
    headers: &HeaderMap,
    id: &str,
    changes: bool,
) -> Result<String, Box<Response>> {
    if !api_authenticated(headers, state, changes) {
        return Err(Box::new(status_response(state, StatusCode::FORBIDDEN)));
    }
    state
        .swarm_manager
        .resolve_swarm_id(state, id)
        .ok_or_else(|| Box::new(refused(state, StatusCode::NOT_FOUND, "Swarm not found.")))
}

/// One open window: what it may see, and how far it has got.
struct Watch {
    state: Arc<Shared>,
    events: broadcast::Receiver<JamEvent>,
    swarm_id: String,
    me: String,
    /// The guest's link. `None` for the host.
    link: Option<Invite>,
    seq: u64,
    started: bool,
    _here: Here,
}

impl Watch {
    fn new(state: Arc<Shared>, swarm_id: String, me: String, link: Option<Invite>) -> Self {
        // Listening starts before the snapshot is taken, so no change falls between the two.
        let events = jams().events.subscribe();
        let here = Here::new(&swarm_id, &me);
        Self {
            state,
            events,
            swarm_id,
            me,
            link,
            seq: 0,
            started: false,
            _here: here,
        }
    }

    fn link_is_good(&self) -> bool {
        self.link
            .as_ref()
            .is_none_or(|link| invites::find(&link.token).is_some())
    }

    fn everything(&mut self) -> Option<Event> {
        let may_draw = self.link.as_ref().is_none_or(|link| link.may_draw);
        match snapshot(&self.state, &self.swarm_id, &self.me, may_draw) {
            Ok((seq, all)) => {
                self.seq = seq;
                Some(Event::default().data(all.to_string()))
            }
            Err(error) => {
                tracing::warn!(%error, "a canvas could not be shown");
                None
            }
        }
    }

    async fn next(&mut self) -> Option<Event> {
        if !self.started {
            self.started = true;
            return self.everything();
        }
        loop {
            match self.events.recv().await {
                Ok(event) if event.swarm_id != self.swarm_id => {}
                Ok(_) if !self.link_is_good() => return None,
                Ok(event) if event.host_only && self.link.is_some() => {}
                Ok(event) => {
                    if let Some(seq) = event.seq {
                        // The snapshot already had it.
                        if seq <= self.seq {
                            continue;
                        }
                        self.seq = seq;
                    }
                    return Some(Event::default().data(&*event.json));
                }
                // This window fell behind and missed some, so it starts again from everything.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    return if self.link_is_good() {
                        self.everything()
                    } else {
                        None
                    };
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

fn stream(watch: Watch) -> Response {
    let events = futures_util::stream::unfold(watch, |mut watch| async move {
        let event = watch.next().await?;
        Some((Ok::<_, Infallible>(event), watch))
    });
    let mut response = Sse::new(events)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// Passes that each open one host stream: the pass, its swarm, and when it runs out.
static TICKETS: Mutex<Vec<(String, String, Instant)>> = Mutex::new(Vec::new());
const TICKET_LIFETIME: Duration = Duration::from_secs(30);
const MAX_TICKETS: usize = 64;

/// The page reads its stream with `EventSource`, which cannot send the dashboard's token. So it asks
/// for a ticket with the token, and the ticket, which works once, goes in the stream's address.
async fn host_ticket(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let swarm = match host_swarm(&state, &headers, &id, true) {
        Ok(swarm) => swarm,
        Err(response) => return *response,
    };
    let mut secret = [0_u8; 16];
    if getrandom::fill(&mut secret).is_err() {
        let message = "no random numbers to make a ticket from";
        return refused(&state, StatusCode::INTERNAL_SERVER_ERROR, message);
    }
    let ticket = hex::encode(secret);
    {
        let mut tickets = locked(&TICKETS);
        let now = Instant::now();
        tickets.retain(|(_, _, ends)| *ends > now);
        if tickets.len() >= MAX_TICKETS {
            tickets.remove(0);
        }
        tickets.push((ticket.clone(), swarm, now + TICKET_LIFETIME));
    }
    json_response(&state, StatusCode::OK, json!({ "ticket": ticket }))
}

async fn host_live(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(ticket): AxumPath<String>,
) -> Response {
    if !host_matches(&headers, &state) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let swarm = {
        let mut tickets = locked(&TICKETS);
        let now = Instant::now();
        let place = tickets
            .iter()
            .position(|(known, _, ends)| *ends > now && crate::secret_eq(known, &ticket));
        place.map(|place| tickets.remove(place).1)
    };
    match swarm {
        Some(swarm) => stream(Watch::new(state, swarm, HOST.to_string(), None)),
        None => refused(
            &state,
            StatusCode::NOT_FOUND,
            "That ticket is used or has run out.",
        ),
    }
}

#[derive(Deserialize)]
struct Pointer {
    x: f64,
    y: f64,
}

fn pass_cursor(swarm_id: &str, by: &str, at: &Pointer) {
    static LAST: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    if !(at.x.is_finite() && at.y.is_finite()) {
        return;
    }
    {
        let mut last = locked(&LAST);
        let last = last.get_or_insert_with(HashMap::new);
        let now = Instant::now();
        last.retain(|_, sent| now.duration_since(*sent) < CURSOR_EVERY);
        if last.insert(format!("{swarm_id} {by}"), now).is_some() {
            return;
        }
    }
    let place = |value: f64| (value * 10.0).round() / 10.0;
    send(
        swarm_id,
        None,
        false,
        &json!({ "type": "cursor", "by": by, "x": place(at.x), "y": place(at.y) }),
    );
}

async fn host_cursor(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let swarm = match host_swarm(&state, &headers, &id, true) {
        Ok(swarm) => swarm,
        Err(response) => return *response,
    };
    match read_body::<Pointer>(&state, &body) {
        Ok(at) => {
            pass_cursor(&swarm, HOST, &at);
            json_response(&state, StatusCode::OK, json!({ "ok": true }))
        }
        Err(response) => *response,
    }
}

async fn host_picture(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let swarm = match host_swarm(&state, &headers, &id, false) {
        Ok(swarm) => swarm,
        Err(response) => return *response,
    };
    match picture(&state, &swarm, None, SAVED_SIDE).await {
        Ok(file) => {
            let mut response =
                (StatusCode::OK, [(header::CONTENT_TYPE, "image/png")], file).into_response();
            apply_security_headers(&mut response, &state);
            response
        }
        Err(message) => refused(&state, StatusCode::BAD_REQUEST, &message),
    }
}

/// Puts a guest's message on the swarm's board, where an `@name` in it wakes that member.
async fn pass_on(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, say)): AxumPath<(String, u64)>,
) -> Response {
    let swarm = match host_swarm(&state, &headers, &id, true) {
        Ok(swarm) => swarm,
        Err(response) => return *response,
    };
    let say = match super::take_say(&state, &swarm, say) {
        Ok(say) => say,
        Err(message) => return refused(&state, StatusCode::NOT_FOUND, &message),
    };
    let name = say.by.trim_start_matches(super::canvas::GUEST);
    let name = name.rsplit_once('.').map_or(name, |(name, _)| name);
    let post = json!({
        "action": "post",
        "body": format!("From {name}, a guest on the canvas: {}", say.text),
    });
    let result = state
        .swarm_manager
        .handle_action(&state, &swarm, &post)
        .await;
    answered(&state, result.map(|_| json!({ "ok": true })))
}

async fn drop_say(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, say)): AxumPath<(String, u64)>,
) -> Response {
    match host_swarm(&state, &headers, &id, true) {
        Ok(swarm) => answered(
            &state,
            super::take_say(&state, &swarm, say).map(|_| json!({ "ok": true })),
        ),
        Err(response) => *response,
    }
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
        Ok((link, name)) => stream(Watch::new(state, link.swarm_id.clone(), name, Some(link))),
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
            super::hold_say(&state, &link.swarm_id, &name, &words.text)
                .map(|()| json!({ "ok": true })),
        ),
        Err(response) => *response,
    }
}
