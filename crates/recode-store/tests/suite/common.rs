//! Shared helpers for the integration tests.
#![allow(dead_code)]

use recode_core::{Block, Gain, Message, MessageKind, ModelRef, TakeId};
use recode_store::{NewTake, Store, Take};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// 2026-11-10T12:00:00Z.
pub const T0: u64 = 1_794_312_000_000;
pub const SECOND: u64 = 1_000;
pub const DAY: u64 = 86_400_000;

/// A clock the test moves by hand.
#[derive(Clone)]
pub struct TestClock(Arc<AtomicU64>);

impl TestClock {
    pub fn at(ms: u64) -> Self {
        Self(Arc::new(AtomicU64::new(ms)))
    }

    pub fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }

    pub fn advance(&self, ms: u64) -> u64 {
        self.0.fetch_add(ms, Ordering::SeqCst) + ms
    }

    pub fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    pub fn reader(&self) -> impl Fn() -> u64 + Send + Sync + 'static {
        let now = self.0.clone();
        move || now.load(Ordering::SeqCst)
    }
}

/// A clock that starts at [`T0`] and moves one second every time it is read, so every write gets
/// its own timestamp without the test having to say so.
pub fn ticking() -> impl Fn() -> u64 + Send + Sync + 'static {
    let now = Arc::new(AtomicU64::new(T0));
    move || now.fetch_add(SECOND, Ordering::SeqCst)
}

/// An in-memory store on a ticking clock.
pub fn memory() -> Store {
    Store::open_in_memory().unwrap().with_clock(ticking())
}

/// An in-memory store on a clock the test controls, starting at [`T0`].
pub fn memory_at() -> (Store, TestClock) {
    let clock = TestClock::at(T0);
    let store = Store::open_in_memory().unwrap().with_clock(clock.reader());
    (store, clock)
}

/// A store on a file, on the system clock.
pub fn open(path: &Path) -> Store {
    Store::open(path).unwrap()
}

pub fn model() -> ModelRef {
    ModelRef::new("mock", "mock-1")
}

pub fn plain_take() -> NewTake {
    NewTake::new("/w/app", "/w/app", Gain::Warm, model())
}

pub fn new_take(store: &Store) -> Take {
    store.create_take(&plain_take()).unwrap()
}

/// A take id that sorts by `n` and is easy to recognise.
pub fn take_id(n: u8) -> TakeId {
    TakeId::from_parts(u64::from(n) * 1_000, [n; 10])
}

pub fn user(text: &str) -> Message {
    Message::user(text)
}

pub fn assistant(text: &str) -> Message {
    Message::assistant(vec![Block::text(text)])
}

pub fn summary(text: &str) -> Message {
    Message::user(text).with_kind(MessageKind::BounceSummary)
}

/// The text of each message, in order.
pub fn texts(messages: &[recode_store::StoredMessage]) -> Vec<String> {
    messages.iter().map(|m| m.message.text()).collect()
}

/// The sequence number of each message, in order.
pub fn seqs(messages: &[recode_store::StoredMessage]) -> Vec<u64> {
    messages.iter().map(|m| m.seq).collect()
}
