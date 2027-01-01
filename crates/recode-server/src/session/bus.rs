//! Multi-subscriber live session broadcast bus (`session/bus.rs`).
//!
//! Allows desktop, phone PWA, and invited RBAC collaborators to attach simultaneously to one live
//! `recode-line@v1` agent stream without `409 Conflict` lockouts, automatically pruning closed
//! subscribers on send.

use crate::{
    CUT_LINE, INPUT_TIMEOUT, MAX_INPUT_LINE, MAX_OUTPUT_LINE, SOCKET_TIMEOUT, Shared,
    fits_input_budget, notice, ready_now, stop_reason, valid_input, write_input,
};
use axum::extract::ws::{Message, WebSocket};
use futures_util::StreamExt;
use recode_gate::programs::Program;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::codec::{FramedRead, LinesCodec};

const SUBSCRIBER_QUEUE: usize = 256;
const MAX_SUBSCRIBERS: usize = 32;
/// So many lines of an agent are passed on at once, and then as many in a minute. One that says more has to wait and is
/// not ended: each piece of an answer is a line, and a swarm on fast models says many. There is no limit for the whole
/// run, which may take a day. Nothing that is kept grows with them.
pub(super) const MAX_EVENTS: usize = 50_000;
const MINUTE: Duration = Duration::from_secs(60);

/// Lets the lines of an agent through no faster than that.
struct Pace {
    /// When the lines so far would be through, each in its share of a minute.
    through: Instant,
}

impl Pace {
    fn new(now: Instant) -> Self {
        Self { through: now }
    }

    /// How long the next line has to wait.
    fn wait(&mut self, now: Instant) -> Duration {
        self.through = self.through.max(now) + MINUTE / MAX_EVENTS as u32;
        self.through.saturating_duration_since(now + MINUTE)
    }
}

pub(super) struct StreamCheck {
    started: bool,
    session_id: Value,
    pub(super) result: bool,
    pace: Pace,
}

impl StreamCheck {
    pub(super) fn new() -> Self {
        Self {
            started: false,
            session_id: Value::Null,
            result: false,
            pace: Pace::new(Instant::now()),
        }
    }

    /// After each line. An agent that says much is slowed down by it: what it writes is not taken sooner.
    pub(super) async fn keep_pace(&mut self) {
        let wait = self.pace.wait(Instant::now());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    pub(super) fn accept(&mut self, line: &str) -> bool {
        if self.result {
            return false;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        let Some(object) = value.as_object() else {
            return false;
        };
        let Some(kind) = object.get("type").and_then(Value::as_str) else {
            return false;
        };
        if !self.started {
            if kind != "system"
                || object.get("subtype").and_then(Value::as_str) != Some("init")
                || object.get("protocol").and_then(Value::as_str) != Some("recode-line@v1")
            {
                return false;
            }
            let Some(session_id) = object.get("session_id") else {
                return false;
            };
            if !session_id.is_null() && !session_id.is_string() {
                return false;
            }
            self.session_id = session_id.clone();
            self.started = true;
            return true;
        }
        if object.get("session_id") != Some(&self.session_id)
            || object
                .get("parent_tool_use_id")
                .is_some_and(|v| !v.is_null())
            || (kind == "system" && object.get("subtype").and_then(Value::as_str) == Some("init"))
        {
            return false;
        }
        if kind == "result" {
            self.result = true;
        }
        true
    }
}

/// A page's line to the chat, until the page is gone.
struct Subscriber {
    /// What the page calls it when it comes back. Nobody else knows it.
    name: String,
    /// `None` when the page did not keep up, or has another line now.
    to_page: Option<mpsc::Sender<String>>,
    /// The page connects anew when it is told that another conversation is in its chat.
    rejoins: bool,
    /// Nothing that the page sends on it reaches the agent any more.
    is_refused: bool,
    /// Somebody with a share link.
    is_guest: bool,
}

#[derive(Default)]
pub(super) struct SessionBus {
    next_id: u64,
    subscribers: HashMap<u64, Subscriber>,
}

impl SessionBus {
    pub(super) fn subscribe(&mut self) -> Option<(u64, mpsc::Receiver<String>)> {
        if self.subscriber_count() >= MAX_SUBSCRIBERS {
            return None;
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let (tx, rx) = mpsc::channel(SUBSCRIBER_QUEUE);
        let line = Subscriber {
            name: recode_core::RunId::new().to_string(),
            to_page: Some(tx),
            rejoins: false,
            is_refused: false,
            is_guest: false,
        };
        self.subscribers.insert(id, line);
        Some((id, rx))
    }

    pub(super) fn name_of(&self, id: u64) -> Option<&str> {
        self.subscribers.get(&id).map(|one| one.name.as_str())
    }

    /// The page that knows its line by `name` gets another one.
    pub(super) fn replace(&mut self, name: &str) {
        for one in self.subscribers.values_mut().filter(|one| one.name == name) {
            (one.to_page, one.is_refused) = (None, true);
        }
    }

    pub(super) fn expect_anew(&mut self, id: u64) {
        if let Some(one) = self.subscribers.get_mut(&id) {
            one.rejoins = true;
        }
    }

    pub(super) fn is_for_guest(&mut self, id: u64) {
        if let Some(one) = self.subscribers.get_mut(&id) {
            one.is_guest = true;
        }
    }

    /// No guest gets another line, and nothing that one sent reaches the agent.
    pub(super) fn drop_guests(&mut self) {
        for one in self.subscribers.values_mut().filter(|one| one.is_guest) {
            (one.to_page, one.is_refused) = (None, true);
        }
    }

    /// The pages that connect anew have to do so before they can send something.
    pub(super) fn refuse_until_anew(&mut self) {
        for one in self.subscribers.values_mut().filter(|one| one.rejoins) {
            one.is_refused = true;
        }
    }

    pub(super) fn is_refused(&self, id: u64) -> bool {
        self.subscribers.get(&id).is_some_and(|one| one.is_refused)
    }

    pub(super) fn unsubscribe(&mut self, id: u64) {
        self.subscribers.remove(&id);
    }

    pub(super) fn subscriber_count(&self) -> usize {
        self.senders().len()
    }

    pub(super) fn senders(&self) -> Vec<(u64, mpsc::Sender<String>)> {
        self.subscribers
            .iter()
            .filter_map(|(id, one)| Some((*id, one.to_page.clone()?)))
            .collect()
    }

    pub(super) fn prune(&mut self, dead: &[u64]) {
        for id in dead {
            if let Some(one) = self.subscribers.get_mut(id) {
                one.to_page = None;
            }
        }
    }
}

pub(super) async fn wait_share_expiry(ttl: Option<std::time::Duration>) {
    match ttl {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending::<()>().await,
    }
}

pub(super) async fn share_is_active(state: &Arc<Shared>, share_id: Option<&str>) -> bool {
    let Some(sid) = share_id.map(str::to_owned) else {
        return true;
    };
    let st = Arc::clone(state);
    tokio::task::spawn_blocking(move || crate::rbac::is_share_active(&st, &sid))
        .await
        .unwrap_or(false)
}

pub(super) fn audit_share_denied(state: &Arc<Shared>, share_id: Option<&str>) {
    if let Some(sid) = share_id.map(str::to_owned) {
        let st = Arc::clone(state);
        tokio::task::spawn_blocking(move || {
            crate::rbac::record_share_event(&st, &sid, "ws_denied", "command forbidden for role");
        });
    }
}

pub(super) async fn fanout(senders: Vec<(u64, mpsc::Sender<String>)>, msg: &str) -> Vec<u64> {
    let mut dead = Vec::new();
    for (id, tx) in senders {
        // Prune both closed and lagged (full-queue) subscribers so slow clients cleanly reconnect
        // with a fresh snapshot instead of silently missing `ask` or `idle` events.
        if tx.try_send(msg.to_owned()).is_err() {
            dead.push(id);
        }
    }
    dead
}

pub(super) async fn run_single_session(mut socket: WebSocket, state: Arc<Shared>) {
    let agent = state.agent_in(&state.current_project());
    let child = agent.and_then(|(mut command, _held)| {
        let piped = std::process::Stdio::piped;
        command.args(&state.config.child_args);
        command.stdout(piped()).stderr(piped());
        Program::start(&mut command, piped())
    });
    let Ok(mut child) = child else {
        let why = "Could not start Recode. Check the launching terminal.";
        notice(&mut socket, "error", why).await;
        return;
    };
    let (Some(mut input), Some(output)) = (child.take_stdin(), child.take_stdout()) else {
        notice(&mut socket, "error", "Could not open the agent session.").await;
        return;
    };
    let mut stderr = child.take_stderr().map(stop_reason::relay);
    let ready = ready_now(
        &state,
        state.config.intro.provider.as_deref(),
        state.config.intro.model.as_deref(),
        None,
        None,
    );
    if !matches!(
        tokio::time::timeout(
            SOCKET_TIMEOUT,
            socket.send(Message::Text(ready.to_string().into()))
        )
        .await,
        Ok(Ok(()))
    ) {
        return;
    }
    let mut output = FramedRead::new(output, LinesCodec::new_with_max_length(MAX_OUTPUT_LINE));
    let mut check = StreamCheck::new();
    let mut first_sent = false;
    let mut sent_bytes = 0_usize;
    let mut disconnected = false;
    let mut uncertain_input = false;
    loop {
        tokio::select! {
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(line))) => {
                    let size = line.len().saturating_add(1);
                    let is_cut = matches!(recode_line::parse_in_line(&line, 1), Ok(Some(recode_line::InMessage::Cut | recode_line::InMessage::StopTurn)));
                    if size > MAX_INPUT_LINE || !fits_input_budget(sent_bytes, size, is_cut)
                        || !valid_input(&line, first_sent) {
                        notice(&mut socket, "input_rejected", "Input is unsupported or exceeds the session limit. Stop the turn or close the session, then inspect the project.").await;
                        continue;
                    }
                    if !write_input(&mut input, line.as_bytes(), INPUT_TIMEOUT).await {
                        uncertain_input = true;
                        notice(&mut socket, "error", "The agent's input outcome is unknown; inspect the project before retrying.").await;
                        break;
                    }
                    sent_bytes += size;
                    first_sent = true;
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Binary(_))) => notice(&mut socket, "input_rejected", "Only text messages are supported.").await,
                _ => { disconnected = true; break; }
            },
            line = output.next() => match line {
                Some(Ok(line)) if check.accept(&line) => {
                    check.keep_pace().await;
                    if !matches!(tokio::time::timeout(SOCKET_TIMEOUT, socket.send(Message::Text(line.into()))).await, Ok(Ok(()))) { disconnected = true; break; }
                }
                Some(_) => {
                    notice(&mut socket, "error", "The agent returned an invalid or oversized event; inspect the project before retrying.").await;
                    break;
                }
                None => {
                    if !check.result {
                        notice(&mut socket, "error", &stop_reason::ended_without_result(stderr.take()).await).await;
                    } else {
                        notice(&mut socket, "closed", "Session ended. Start a new dashboard for another session.").await;
                    }
                    break;
                }
            }
        }
    }
    if disconnected || !check.result {
        if first_sent && !uncertain_input && fits_input_budget(sent_bytes, CUT_LINE.len(), true) {
            let _ = write_input(&mut input, &CUT_LINE[..CUT_LINE.len() - 1], INPUT_TIMEOUT).await;
        }
        eprintln!(
            "Dashboard session interrupted; inspect the project and any running work before retrying."
        );
    }
    drop(input);
    if tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        child.stop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fanout_delivers_to_all_live_subscribers_and_prunes_closed() {
        let mut bus = SessionBus::default();
        let (id1, mut rx1) = bus.subscribe().unwrap();
        let (id2, rx2) = bus.subscribe().unwrap();
        assert_eq!(bus.subscriber_count(), 2);

        drop(rx2);
        let dead = fanout(bus.senders(), "hello").await;
        assert_eq!(dead, vec![id2]);
        bus.prune(&dead);
        assert_eq!(bus.subscriber_count(), 1);
        assert_eq!(rx1.recv().await.as_deref(), Some("hello"));

        bus.unsubscribe(id1);
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[tokio::test]
    async fn a_guest_who_is_dropped_gets_what_waited_and_nothing_more() {
        let mut bus = SessionBus::default();
        let (guest, mut to_guest) = bus.subscribe().unwrap();
        let (owner, mut to_owner) = bus.subscribe().unwrap();
        bus.is_for_guest(guest);
        fanout(bus.senders(), "before").await;
        bus.drop_guests();
        fanout(bus.senders(), "after").await;

        assert_eq!(to_guest.recv().await.as_deref(), Some("before"));
        assert_eq!(to_guest.recv().await, None);
        assert!(bus.is_refused(guest) && !bus.is_refused(owner));
        assert_eq!(to_owner.recv().await.as_deref(), Some("before"));
        assert_eq!(to_owner.recv().await.as_deref(), Some("after"));
    }

    /// Each piece of an answer is a line, a run can take a day, and a swarm on fast models says more than one agent.
    #[test]
    fn an_agent_that_says_much_has_to_wait() {
        let start = Instant::now();
        let mut pace = Pace::new(start);
        let mut now = start;
        let mut say = |lines: usize, now: &mut Instant| {
            for _ in 0..lines {
                *now += pace.wait(*now);
            }
        };
        say(MAX_EVENTS, &mut now);
        assert_eq!(now, start, "so many at once");
        say(2 * MAX_EVENTS, &mut now);
        assert_eq!(now, start + 2 * MINUTE, "then as many in each minute");
        now += MINUTE;
        let quiet = now;
        say(MAX_EVENTS, &mut now);
        assert_eq!(now, quiet, "and at once again after a quiet minute");
    }

    #[test]
    fn rush_and_smart_chats_have_no_whole_chat_request_cap() {
        let max_req = |mode: &str| {
            let args =
                super::super::build_live_args(&[], Some("anthropic"), Some("m"), mode, None, None);
            let pos = args.iter().position(|a| a == "--max-requests")?;
            args.get(pos + 1)?.to_str()?.parse::<u32>().ok()
        };
        assert_eq!(max_req("rush"), None);
        assert_eq!(max_req("smart"), None);
        for mode in ["plan", "deep", "team", "auto"] {
            let cap = max_req(mode).expect("helper modes need a shared cap");
            assert!(
                cap >= 60,
                "{mode} cap {cap} would end a chat after a few turns"
            );
        }
    }
}
