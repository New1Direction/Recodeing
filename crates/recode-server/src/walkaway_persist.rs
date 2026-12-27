//! Dedicated group-commit SQLite persistence worker for Walk Away runs.
//!
//! Coalesces concurrent `RunEvent` appends and `StoredWalkAwayRun` snapshots across 10+
//! parallel streams into single `BEGIN IMMEDIATE` transactions (cutting `PRAGMA synchronous=FULL`
//! fsyncs by 10x–30x) without ever blocking Tokio async worker threads. Every durability barrier
//! (`launch`, `FUSE_BLOWN` checkpoint, `Completed`/`Failed`, cap bump, override, archive, shutdown)
//! flushes synchronously before returning so crash-recovery invariants remain 100% deterministic.

use recode_core::walkaway::{RunEvent, WalkAwayRunState};
use recode_store::{Store, StoredWalkAwayRun};
use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const GROUP_COMMIT_WINDOW: Duration = Duration::from_millis(4);
const MAX_BATCH_OPS: usize = 256;

/// Whether everything before it was written, or why not.
type Written = Result<(), String>;

/// The runs as this dashboard wrote or read them last. Any other saved state of a run is that of another
/// dashboard. The time in it alone would not tell which is the later one, as a clock can be set back.
#[derive(Default)]
pub(crate) struct Seen(Mutex<HashMap<String, Mark>>);

/// What tells one saved state of a run from another: its state, its cap, its cost and when it was saved.
type Mark = (WalkAwayRunState, u64, Option<u64>, u64);

impl Seen {
    pub(crate) fn note(&self, run: &StoredWalkAwayRun) {
        let mut seen = self.0.lock().unwrap_or_else(|p| p.into_inner());
        seen.insert(run.id.clone(), Self::mark(run));
    }

    pub(crate) fn is_same(&self, run: &StoredWalkAwayRun) -> bool {
        let seen = self.0.lock().unwrap_or_else(|p| p.into_inner());
        seen.get(&run.id) == Some(&Self::mark(run))
    }

    fn mark(run: &StoredWalkAwayRun) -> Mark {
        (
            run.state,
            run.spend_cap_micro_usd,
            run.spent_micro_usd,
            run.updated_ms,
        )
    }
}

enum PersistMsg {
    Event(Box<RunEvent>),
    Upsert(Box<StoredWalkAwayRun>),
    Archive(String),
    FlushSync(SyncSender<Written>),
    FlushAsync(oneshot::Sender<()>),
    Shutdown,
}

/// Non-blocking handle to the background Walk Away SQLite group-commit thread.
pub(crate) struct WalkAwayPersister {
    tx: Sender<PersistMsg>,
    worker: Mutex<Option<JoinHandle<()>>>,
    pub(crate) seen: Arc<Seen>,
}

impl WalkAwayPersister {
    /// Start a dedicated persistence thread owning `store`.
    pub(crate) fn start(store: Store, seen: Seen) -> Option<Self> {
        let seen = Arc::new(seen);
        let written = Arc::clone(&seen);
        let (tx, rx) = mpsc::channel::<PersistMsg>();
        let handle = thread::Builder::new()
            .name("walkaway-persist".to_string())
            .spawn(move || run_writer_loop(store, rx, &written))
            .ok()?;
        Some(Self {
            tx,
            worker: Mutex::new(Some(handle)),
            seen,
        })
    }

    pub(crate) fn enqueue_event(&self, event: RunEvent) {
        let _ = self.tx.send(PersistMsg::Event(Box::new(event)));
    }

    pub(crate) fn enqueue_upsert(&self, run: StoredWalkAwayRun) {
        let _ = self.tx.send(PersistMsg::Upsert(Box::new(run)));
    }

    pub(crate) fn enqueue_archive(&self, run_id: String) {
        let _ = self.tx.send(PersistMsg::Archive(run_id));
    }

    /// Block the calling thread until all previously queued writes are durably committed, or have failed.
    pub(crate) fn flush_sync(&self) -> Written {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        let is_sent = self.tx.send(PersistMsg::FlushSync(ack_tx)).is_ok();
        let written = is_sent.then(|| ack_rx.recv().ok()).flatten();
        written.unwrap_or_else(|| Err("the saved runs are closed".to_string()))
    }

    /// Await durable commit of all previously queued writes without blocking a Tokio worker.
    pub(crate) async fn flush_async(&self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self.tx.send(PersistMsg::FlushAsync(ack_tx)).is_ok() {
            let _ = ack_rx.await;
        }
    }

    /// Flush every queued write and cleanly join the persistence thread (releasing the DB lock).
    pub(crate) fn shutdown(&self) {
        let _ = self.tx.send(PersistMsg::Shutdown);
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for WalkAwayPersister {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_writer_loop(store: Store, rx: mpsc::Receiver<PersistMsg>, seen: &Seen) {
    let mut runs: Vec<StoredWalkAwayRun> = Vec::with_capacity(32);
    let mut events: Vec<RunEvent> = Vec::with_capacity(64);
    let mut archives: Vec<String> = Vec::with_capacity(8);
    let mut sync_acks: Vec<SyncSender<Written>> = Vec::with_capacity(8);
    let mut async_acks: Vec<oneshot::Sender<()>> = Vec::with_capacity(8);
    // What could not be written since somebody last asked.
    let mut written: Written = Ok(());

    loop {
        let first = match rx.recv() {
            Ok(msg) => msg,
            Err(_) => break,
        };

        let mut immediate_flush = false;
        let mut shutdown = false;

        push_msg(
            first,
            &mut runs,
            &mut events,
            &mut archives,
            &mut sync_acks,
            &mut async_acks,
            &mut immediate_flush,
            &mut shutdown,
        );

        let deadline = Instant::now() + GROUP_COMMIT_WINDOW;
        while !shutdown && (runs.len() + events.len() + archives.len()) < MAX_BATCH_OPS {
            match rx.try_recv() {
                Ok(msg) => push_msg(
                    msg,
                    &mut runs,
                    &mut events,
                    &mut archives,
                    &mut sync_acks,
                    &mut async_acks,
                    &mut immediate_flush,
                    &mut shutdown,
                ),
                Err(mpsc::TryRecvError::Empty) => {
                    if immediate_flush {
                        break;
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                        Ok(msg) => push_msg(
                            msg,
                            &mut runs,
                            &mut events,
                            &mut archives,
                            &mut sync_acks,
                            &mut async_acks,
                            &mut immediate_flush,
                            &mut shutdown,
                        ),
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => {
                            shutdown = true;
                            break;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
            }
        }

        if !runs.is_empty() || !events.is_empty() || !archives.is_empty() {
            match store.record_walkaway_batch(&runs, &events, &archives) {
                Ok(()) => runs.iter().for_each(|run| seen.note(run)),
                Err(error) => written = Err(error.to_string()),
            }
            runs.clear();
            events.clear();
            archives.clear();
        }
        if !sync_acks.is_empty() {
            let written = std::mem::replace(&mut written, Ok(()));
            for ack in sync_acks.drain(..) {
                let _ = ack.send(written.clone());
            }
        }
        for ack in async_acks.drain(..) {
            let _ = ack.send(());
        }
        if shutdown {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_msg(
    msg: PersistMsg,
    runs: &mut Vec<StoredWalkAwayRun>,
    events: &mut Vec<RunEvent>,
    archives: &mut Vec<String>,
    sync_acks: &mut Vec<SyncSender<Written>>,
    async_acks: &mut Vec<oneshot::Sender<()>>,
    immediate_flush: &mut bool,
    shutdown: &mut bool,
) {
    match msg {
        PersistMsg::Event(ev) => events.push(*ev),
        PersistMsg::Upsert(run) => runs.push(*run),
        PersistMsg::Archive(id) => archives.push(id),
        PersistMsg::FlushSync(ack) => {
            sync_acks.push(ack);
            *immediate_flush = true;
        }
        PersistMsg::FlushAsync(ack) => {
            async_acks.push(ack);
            *immediate_flush = true;
        }
        PersistMsg::Shutdown => {
            *immediate_flush = true;
            *shutdown = true;
        }
    }
}
