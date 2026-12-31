//! Links that let another person onto a canvas, and the door they come in by.
//!
//! A link carries a random token and nothing else is asked for: whoever has it can watch, and can
//! draw if the host allowed that. It opens one canvas. It cannot reach the chat, the files, the
//! dashboard or the agents, and a guest's words wait for the host before an agent sees them.
//!
//! The dashboard listens only on this machine. For a guest on another one the host can open the
//! **door**: a second listener on every network interface that answers the guest routes and no
//! others. It closes when the last link that uses it is closed or runs out.
//!
//! Limits: the door speaks plain HTTP, so on a network you do not trust use Tailscale. A link
//! lasts [`LIFETIME`]. Links are not saved: closing the dashboard ends them.

use super::{HOST, guests, locked, send};
use crate::Shared;
use crate::chat_visuals_assets::phone_pair_api::{detect_lan_ipv4, detect_tailscale_hosts};
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::Notify;

const LIFETIME: Duration = Duration::from_secs(4 * 60 * 60);
const MAX_INVITES: usize = 16;
/// How often an open door checks whether any link still needs it.
const DOOR_CHECK: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub(super) struct Invite {
    pub(super) token: String,
    pub(super) swarm_id: String,
    pub(super) may_draw: bool,
    /// The addresses it answers on. The first is the one to send.
    urls: Vec<String>,
    uses_door: bool,
    ends: Instant,
}

struct Door {
    port: u16,
    hosts: Vec<String>,
    shut: Arc<Notify>,
}

struct Book {
    invites: Vec<Invite>,
    door: Option<Door>,
}

static BOOK: Mutex<Book> = Mutex::new(Book {
    invites: Vec::new(),
    door: None,
});

/// The link with this token, if it is still good.
pub(super) fn find(token: &str) -> Option<Invite> {
    let now = Instant::now();
    locked(&BOOK)
        .invites
        .iter()
        .find(|invite| invite.ends > now && crate::secret_eq(&invite.token, token))
        .cloned()
}

/// What the host's page shows about the links of one swarm.
pub(super) fn for_host(swarm_id: &str) -> Value {
    let now = Instant::now();
    let list: Vec<Value> = locked(&BOOK)
        .invites
        .iter()
        .filter(|invite| invite.swarm_id == swarm_id && invite.ends > now)
        .map(|invite| {
            json!({
                "urls": invite.urls,
                "may_draw": invite.may_draw,
                "network": invite.uses_door,
                "minutes_left": (invite.ends - now).as_secs() / 60,
            })
        })
        .collect();
    json!(list)
}

fn tell_host(swarm_id: &str) {
    let invites = for_host(swarm_id);
    send(
        swarm_id,
        None,
        true,
        &json!({ "type": "invites", "invites": invites }),
    );
}

/// Makes a link. With `network` it also opens the door, if it is not open yet.
pub(super) async fn create(
    state: &Arc<Shared>,
    swarm_id: &str,
    may_draw: bool,
    network: bool,
) -> Result<Value, String> {
    let mut secret = [0_u8; 16];
    getrandom::fill(&mut secret).map_err(|_| "no random numbers to make a link from")?;
    let token = hex::encode(secret);
    let bases = if network {
        open_door(state).await?
    } else {
        vec![state.origin.clone()]
    };
    let invite = Invite {
        urls: bases
            .iter()
            .map(|base| format!("{base}/jam/{token}"))
            .collect(),
        token,
        swarm_id: swarm_id.to_string(),
        may_draw,
        uses_door: network,
        ends: Instant::now() + LIFETIME,
    };
    {
        let mut book = locked(&BOOK);
        let now = Instant::now();
        book.invites.retain(|invite| invite.ends > now);
        if book.invites.len() >= MAX_INVITES {
            return Err(format!("{MAX_INVITES} links are open; close some first"));
        }
        book.invites.push(invite.clone());
    }
    tell_host(swarm_id);
    Ok(json!({ "ok": true, "urls": invite.urls, "may_draw": may_draw, "network": network }))
}

/// Ends every link to a swarm's canvas. Guests who have it open are cut off.
pub(super) fn close(swarm_id: &str) {
    locked(&BOOK)
        .invites
        .retain(|invite| invite.swarm_id != swarm_id);
    // Wakes the guests' streams, which then find that their link is gone.
    send(swarm_id, None, false, &json!({ "type": "links_closed" }));
    tell_host(swarm_id);
    shut_unused_door();
}

fn shut_unused_door() {
    let mut book = locked(&BOOK);
    let now = Instant::now();
    if !book
        .invites
        .iter()
        .any(|invite| invite.uses_door && invite.ends > now)
        && let Some(door) = book.door.take()
    {
        door.shut.notify_one();
    }
}

/// Opens the door, or finds it open, and returns the addresses it can be reached on.
async fn open_door(state: &Arc<Shared>) -> Result<Vec<String>, String> {
    if let Some(door) = &locked(&BOOK).door {
        return Ok(addresses(&door.hosts, door.port));
    }
    let mut hosts: Vec<String> = detect_tailscale_hosts()
        .await
        .into_iter()
        .map(|(_, host)| host)
        .collect();
    hosts.extend(detect_lan_ipv4().map(|ip| ip.to_string()));
    if hosts.is_empty() {
        return Err("this machine has no network address a guest could reach".to_string());
    }
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(|error| format!("the door could not be opened: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("the door could not be opened: {error}"))?
        .port();
    let record = state.note_server(port).map_err(|error| error.to_string())?;
    let shut = Arc::new(Notify::new());
    {
        let mut book = locked(&BOOK);
        // Another request may have opened one while this one looked for addresses.
        if let Some(door) = &book.door {
            return Ok(addresses(&door.hosts, door.port));
        }
        book.door = Some(Door {
            port,
            hosts: hosts.clone(),
            shut: shut.clone(),
        });
    }
    let router = guests::guest_routes()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::labs::gate,
        ))
        .with_state(state.clone());
    let server = tokio::spawn(async move {
        // Keeps commands from the door while it is open.
        let _record = record;
        if let Err(error) = axum::serve(listener, router).await {
            tracing::warn!(%error, "the jam door stopped");
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shut.notified() => break,
                () = tokio::time::sleep(DOOR_CHECK) => shut_unused_door(),
            }
        }
        // Not a graceful stop: a guest's open stream would hold the port for as long as it liked.
        server.abort();
    });
    Ok(addresses(&hosts, port))
}

fn addresses(hosts: &[String], port: u16) -> Vec<String> {
    hosts
        .iter()
        .map(|host| format!("http://{host}:{port}"))
        .collect()
}

/// `guest:<name>.<window>`. The window's own code keeps two guests called Sam apart.
pub(super) fn guest_name(name: &str, window: &str) -> Option<String> {
    let clean: String = name
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .take(24)
        .collect();
    let window_ok = window.len() == 6 && window.bytes().all(|b| b.is_ascii_hexdigit());
    let name = clean.trim();
    (!name.is_empty() && window_ok && name != HOST)
        .then(|| format!("{}{name}.{window}", super::canvas::GUEST))
}

/// The port of the open door. Only the tests ask.
#[cfg(test)]
pub(super) fn door_port() -> Option<u16> {
    locked(&BOOK).door.as_ref().map(|door| door.port)
}
