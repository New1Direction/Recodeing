//! A page on a chat: what it is sent when it opens or comes back, and what passes between the two after that.
//!
//! A page that lost its connection names the chat and the last line it has. It gets the lines after that one, the
//! text that is being written, and `caught_up`. Nothing is sent to the agent again.
//!
//! Every message that the page sent before is either among those lines or never reaches the agent, so that the page can
//! put the ones it does not see back into the message box. For that the page is let in when what it sent has been dealt
//! with, and names the connection it had: what that one still brings is refused.
//!
//! A guest, who has a share link, is let into the chat that is open, whichever project that is in. When it is the person's
//! home folder, or holds it, the link gives nothing: an agent there reads whatever is in it. A chat that was at work there
//! lets no guest in either while the person leaves that folder, and nothing of it ever waits for one.
//!
//! # Limits
//!
//! - After a restart of the dashboard no chat of the earlier one is open. The page is told `not_open`, and opens the
//!   saved conversation instead.
//! - A line that is only shown while it is written, such as a tool's progress, is not repeated.
//! - A client that does not say `rejoins` keeps its connection when another project is opened. What it sent in that
//!   moment may reach the agent there.
//! - What another page sends while a chat is being copied goes to the copy, or its turn is cut off.

use super::{Chat, bus, event};
use crate::{SOCKET_TIMEOUT, Shared, display_field, notice, ready_now};
use axum::extract::ws::{Message, WebSocket};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;

/// What a page asks for in the address of its socket.
#[derive(Default, Deserialize)]
pub(crate) struct Wanted {
    /// The chat's name. Without one the page gets the current chat.
    chat: Option<String>,
    /// The number of the last line that the page has.
    seen: Option<u64>,
    /// The connection that this one takes the place of, by the name that `ready` gave it.
    line: Option<String>,
    /// The page connects anew when it is told that another conversation is in its chat.
    #[serde(default)]
    rejoins: bool,
}

/// A page's place on a chat's bus, and what it is sent first.
pub(super) struct Joined {
    pub(super) sub_id: u64,
    pub(super) rx: mpsc::Receiver<String>,
    pub(super) first: Vec<String>,
}

/// Why a page did not get onto a chat: the kind of notice, and what it says.
pub(super) type Refused = (&'static str, &'static str);

pub(super) const NOT_OPEN: Refused = (
    "not_open",
    "This chat is not open in the dashboard any more.",
);

/// It does not say which folder that is.
const NOT_SHARED: Refused = (
    "closed",
    "This link does not work in the folder that is open now.",
);

pub(super) const REPLACED: Refused = (
    "input_rejected",
    "This connection to the chat is not used any more. Your message was not sent and is back in the message box.",
);

/// What the pages are told once `line` is on its way to the agent, if the page that sent it gave it a name. By that
/// a page which lost its connection knows whether the message arrived. The agent calls it line `input_line` when it has
/// no room for it.
pub(super) fn sent_event(line: &str, input_line: u64) -> Option<String> {
    let message: Value = serde_json::from_str(line).ok()?;
    let id = message.get("id")?.as_str().filter(|id| id.len() <= 64)?;
    let Ok(Some(recode_line::InMessage::User { content, .. })) =
        recode_line::parse_in_line(line, 1)
    else {
        return None;
    };
    let [recode_line::InBlock::Text { text }] = content.as_slice() else {
        return None;
    };
    let text = recode_tape::redact::redact_string(text).0;
    let delivery = message.get("delivery");
    let more = json!({"id": id, "text": text, "delivery": delivery, "input_line": input_line});
    Some(event("sent", more))
}

impl super::LiveChildState {
    /// From now on this chat is of a folder that no share link reaches.
    pub(super) fn keep_to_owner(&mut self) {
        self.is_wide = true;
        self.bus.drop_guests();
    }
}

impl Chat {
    /// Let a page in, and start the agent if it is not there. While an agent is being started anew, or is handed a
    /// message, the page waits: then it is told of that too.
    pub(super) async fn join(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        role: crate::rbac::ShareRole,
        wanted: &Wanted,
    ) -> Result<Joined, Refused> {
        let _io = self.input_lock.lock().await;
        let mut guard = self.inner.lock().await;
        if guard.closed {
            return Err(NOT_OPEN);
        }
        if let Some(before) = &wanted.line {
            guard.bus.replace(before);
        }
        if guard.child.is_none() || guard.child_ended {
            let resume_id = guard.active_take_id.clone();
            let started = self.spawn_child_locked(&mut guard, shared, resume_id.as_deref());
            started.map_err(|message| ("error", message))?;
        }
        let is_guest = role != crate::rbac::ShareRole::Owner;
        if is_guest && guard.is_wide {
            return Err(NOT_SHARED);
        }
        let Some((sub_id, rx)) = guard.bus.subscribe() else {
            let message = "Too many concurrent subscribers attached to this session.";
            return Err(("error", message));
        };
        if wanted.rejoins {
            guard.bus.expect_anew(sub_id);
        }
        if is_guest {
            guard.bus.is_for_guest(sub_id);
        }
        let (lines, resumed) = guard.history.for_page(wanted.seen);
        let mut ready = ready_now(
            shared,
            guard.provider.as_deref(),
            guard.model.as_deref(),
            Some(guard.orchestrator.as_str()),
            guard.active_take_id.as_deref(),
        );
        let shown =
            |name: &Option<String>| display_field(name.as_deref()?, 1024).map(|name| name.0);
        ready["subagent_provider"] = shown(&guard.subagent_provider).into();
        ready["subagent_model"] = shown(&guard.subagent_model).into();
        ready["chat"] = self.id.as_str().into();
        ready["line"] = guard.bus.name_of(sub_id).into();
        ready["resumed"] = resumed.into();
        ready["start_missing"] = guard.history.start_missing().into();
        ready["role"] = role.as_str().into();
        ready["subscribers"] = guard.bus.subscriber_count().into();
        let mut first = vec![ready.to_string()];
        first.extend(lines);
        let take_id = &guard.active_take_id;
        let running = |delta: Value| {
            let event = json!({"type": "content_block_delta", "index": 0, "delta": delta});
            let line = json!({"type": "stream_event", "session_id": take_id, "parent_tool_use_id": null, "event": event});
            line.to_string()
        };
        if !guard.stream_thinking.is_empty() {
            let thinking = guard.stream_thinking.as_str();
            first.push(running(
                json!({"type": "thinking_delta", "thinking": thinking}),
            ));
        }
        if !guard.stream_text.is_empty() {
            let text = guard.stream_text.as_str();
            first.push(running(json!({"type": "text_delta", "text": text})));
        }
        // A page that comes back has the `idle` that ended the turn among the lines it missed.
        if !resumed && !guard.active_turn && !guard.history.lines().is_empty() {
            let idle = json!({"type": "system", "subtype": "idle", "parent_tool_use_id": null, "session_id": take_id});
            first.push(idle.to_string());
        }
        let mut caught_up = json!({"working": guard.active_turn, "seen": guard.history.last()});
        if guard.history.start_missing() {
            if !resumed {
                let is_gone = |asked: &&String| !guard.history.lines().contains(asked);
                first.extend(guard.asked.as_ref().filter(is_gone).cloned());
                first.extend(guard.handed.told());
            }
            caught_up["taken"] = guard.handed.taken();
        }
        first.push(event("caught_up", caught_up));
        Ok(Joined { sub_id, rx, first })
    }

    async fn leave(&self, sub_id: u64) {
        self.inner.lock().await.bus.unsubscribe(sub_id);
    }
}

/// Asked anew for each line: another folder can be opened while a guest is there.
fn is_open_to(state: &Shared, role: crate::rbac::ShareRole) -> bool {
    role == crate::rbac::ShareRole::Owner || state.wide().is_none()
}

/// The page's link does not let it in any more: it need not come back.
async fn end_link(socket: &mut WebSocket, message: &str) {
    let told = event("closed", json!({"message": message, "link_ended": true}));
    send(socket, told).await;
}

/// Whether the page got `line`.
async fn send(socket: &mut WebSocket, line: String) -> bool {
    let sent = socket.send(Message::Text(line.into()));
    let sent = tokio::time::timeout(SOCKET_TIMEOUT, sent).await;
    matches!(sent, Ok(Ok(())))
}

pub(super) async fn run_live_session(
    mut socket: WebSocket,
    state: Arc<Shared>,
    ident: crate::rbac::ShareIdentity,
    wanted: Wanted,
) {
    let Some(chats) = state.live_manager.clone() else {
        return;
    };
    let role = ident.role;
    let share_id = ident.share_id.clone();
    if let Some(sid) = share_id.clone() {
        let st = Arc::clone(&state);
        let detail = format!("role={} scope={}", role.as_str(), ident.scope);
        tokio::task::spawn_blocking(move || {
            crate::rbac::record_share_event(&st, &sid, "ws_connected", &detail);
        });
    }
    if !is_open_to(&state, role) {
        return end_link(&mut socket, NOT_SHARED.1).await;
    }
    let revocations = crate::rbac::subscribe_revocations();
    let chat = match &wanted.chat {
        Some(name) => chats.open_one(name),
        None => Some(chats.current()),
    };
    let Some(chat) = chat else {
        return notice(&mut socket, NOT_OPEN.0, NOT_OPEN.1).await;
    };
    let joined = match chat.join(&state, role, &wanted).await {
        Ok(joined) => joined,
        // The person is leaving their home folder. The page tries again by itself, and gets the chat that comes next.
        Err(NOT_SHARED) if is_open_to(&state, role) => return,
        Err(NOT_SHARED) => return end_link(&mut socket, NOT_SHARED.1).await,
        Err((subtype, message)) => {
            // A page that asked for no chat by its name has to know which one it can try again.
            let told = event(subtype, json!({"message": message, "chat": chat.id}));
            send(&mut socket, told).await;
            return;
        }
    };
    let sub_id = joined.sub_id;
    pass_on(&mut socket, &state, &ident, &chat, joined, revocations).await;
    chat.leave(sub_id).await;
    chats.let_go_of_idle();
}

/// Until the page is gone, or may not be there any more.
async fn pass_on(
    socket: &mut WebSocket,
    state: &Arc<Shared>,
    ident: &crate::rbac::ShareIdentity,
    chat: &Arc<Chat>,
    joined: Joined,
    mut revocations: tokio::sync::broadcast::Receiver<String>,
) {
    let (role, share_id) = (ident.role, ident.share_id.as_deref());
    let mut rx = joined.rx;
    let line_id = Some(joined.sub_id);
    let is_owner = role == crate::rbac::ShareRole::Owner;
    // A guest was let into one chat, and hears nothing of the others.
    let is_for_page = |line: &str| is_owner || !line.contains(r#""subtype":"changed_elsewhere""#);
    for line in joined.first {
        if is_for_page(&line) && !send(socket, line).await {
            return;
        }
    }
    let ttl_sleep = bus::wait_share_expiry(ident.remaining_ttl());
    tokio::pin!(ttl_sleep);
    loop {
        tokio::select! {
            _ = &mut ttl_sleep, if ident.expires_ms.is_some() => {
                end_link(socket, "Share link has expired.").await;
                break;
            }
            revoked = revocations.recv(), if share_id.is_some() => {
                let close = match revoked {
                    Ok(rev_id) => share_id == Some(rev_id.as_str()),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        !bus::share_is_active(state, share_id).await
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => false,
                };
                if close {
                    end_link(socket, "Share access was revoked by the owner.").await;
                    break;
                }
            }
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(line))) => {
                    if !is_open_to(state, role) {
                        end_link(socket, NOT_SHARED.1).await;
                        break;
                    }
                    if !bus::share_is_active(state, share_id).await {
                        end_link(socket, "Share link has expired or been revoked.").await;
                        break;
                    }
                    let allowed = match recode_line::parse_in_line(&line, 1) {
                        Ok(Some(msg)) => role.can_send_message(&msg),
                        _ => is_owner,
                    };
                    if !allowed {
                        bus::audit_share_denied(state, share_id);
                        let refused = ("input_rejected", "Your share role cannot perform that session action.");
                        crate::changes_api::tell_refused(socket, refused, &line).await;
                    } else if let Err(refused) = chat.handle_ws_input(state, line_id, &line).await {
                        crate::changes_api::tell_refused(socket, refused, &line).await;
                        if refused.0 == "error" {
                            break;
                        }
                    }
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Binary(_))) => {
                    notice(socket, "input_rejected", "Only text messages are supported.").await;
                }
                _ => {
                    break;
                }
            },
            outgoing = rx.recv() => match outgoing {
                Some(line) => {
                    if !is_open_to(state, role) {
                        end_link(socket, NOT_SHARED.1).await;
                        break;
                    }
                    if is_for_page(&line) && !send(socket, line).await {
                        break;
                    }
                }
                None => {
                    // So it is for a guest when the home folder is opened.
                    if !is_open_to(state, role) {
                        end_link(socket, NOT_SHARED.1).await;
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "guest_tests.rs"]
mod guest_tests;
