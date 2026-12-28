//! Multi-subscriber live session broadcast bus (`session/bus.rs`).
//!
//! Allows desktop, phone PWA, and invited RBAC collaborators to attach simultaneously to one live
//! `recode-line@v1` agent stream without `409 Conflict` lockouts, automatically pruning closed
//! subscribers on send.

use serde_json::Value;
use std::collections::HashMap;
use tokio::sync::mpsc;

const SUBSCRIBER_QUEUE: usize = 256;
const MAX_EVENTS: usize = 50_000;

pub(super) struct StreamCheck {
    started: bool,
    session_id: Value,
    pub(super) result: bool,
    events: usize,
}

impl StreamCheck {
    pub(super) fn new() -> Self {
        Self {
            started: false,
            session_id: Value::Null,
            result: false,
            events: 0,
        }
    }

    pub(super) fn accept(&mut self, line: &str) -> bool {
        self.events += 1;
        if self.events > MAX_EVENTS || self.result {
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

#[derive(Default)]
pub(super) struct SessionBus {
    next_id: u64,
    subscribers: HashMap<u64, mpsc::Sender<String>>,
}

impl SessionBus {
    pub(super) fn subscribe(&mut self) -> (u64, mpsc::Receiver<String>) {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let (tx, rx) = mpsc::channel(SUBSCRIBER_QUEUE);
        self.subscribers.insert(id, tx);
        (id, rx)
    }

    pub(super) fn unsubscribe(&mut self, id: u64) {
        self.subscribers.remove(&id);
    }

    pub(super) fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    pub(super) fn senders(&self) -> Vec<(u64, mpsc::Sender<String>)> {
        self.subscribers
            .iter()
            .map(|(id, tx)| (*id, tx.clone()))
            .collect()
    }

    pub(super) fn prune(&mut self, dead: &[u64]) {
        for id in dead {
            self.subscribers.remove(id);
        }
    }
}

pub(super) async fn fanout(senders: Vec<(u64, mpsc::Sender<String>)>, msg: &str) -> Vec<u64> {
    let mut dead = Vec::new();
    for (id, tx) in senders {
        if tx.try_send(msg.to_owned()).is_err() && tx.is_closed() {
            dead.push(id);
        }
    }
    dead
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fanout_delivers_to_all_live_subscribers_and_prunes_closed() {
        let mut bus = SessionBus::default();
        let (id1, mut rx1) = bus.subscribe();
        let (id2, rx2) = bus.subscribe();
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
}
