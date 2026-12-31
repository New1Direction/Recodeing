//! How the dashboard ends: what it does once it was asked to, and how long that may take.
//!
//! # Limits
//!
//! - What has not stopped after [`TO_CLOSE`] is killed. A bot at work is left as it is then, and its next controller
//!   finds it.
//! - A thread that waits for a short question, such as one to `git` or `gh`, is not stopped here. The program ends without
//!   it, and the question ends by itself.

use crate::Shared;
use crate::chat_visuals_assets::dev_proxy_api;
use recode_gate::end_signals::EndSignals;
use recode_gate::programs;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::time::Instant;

/// How long the parts of the dashboard may take to stop what they run, the open conversation and its last words first.
const TO_CLOSE: Duration = Duration::from_secs(9);
/// How long answers under way may take once everything is stopped.
pub(crate) const LAST_ANSWERS: Duration = Duration::from_secs(2);
/// A dashboard that was asked to end is gone after this. Whoever starts the next one on its port can wait for it.
pub const LONGEST_END: Duration = Duration::from_secs(20);
/// How often a thread is looked at that is to end.
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// The parts, then everything that may still be there, and the last answers.
const _: () = assert!(
    TO_CLOSE.as_secs() + programs::GRACE.as_secs() + LAST_ANSWERS.as_secs() < LONGEST_END.as_secs()
);

/// Waits until somebody asks the dashboard to end, or the session it was started for is over.
pub(crate) async fn asked_to_end(state: &Shared, mut ends: EndSignals) {
    let is_for_one = state.config.exit_after_session && state.live_manager.is_none();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = ends.next() => {}
        () = state.session_done.notified(), if is_for_one => {}
    }
}

/// Stops everything that runs here. `bots` is the thread that looks after the bots.
pub(crate) async fn close(state: &Arc<Shared>, bots: Option<JoinHandle<()>>) {
    if let Some(bots) = state.bots.as_ref() {
        bots.stop();
    }
    state.worktree_manager.cancel_all();
    state.labs.shut_down();
    state.swarm_manager.cancel_all();
    let until = Instant::now() + TO_CLOSE;
    let chat = async {
        if let Some(manager) = state.live_manager.as_ref() {
            manager.shutdown_graceful().await;
        }
    };
    let sandbox = state.sandbox_manager.clone();
    let parts = async {
        tokio::join!(
            chat,
            state.debugger.close(),
            state.cli_manager.stop(),
            state.field_manager.stop(),
            dev_proxy_api::stop_managed(),
            tokio::task::spawn_blocking(move || sandbox.stop()),
            ended(bots),
        )
    };
    let _ = tokio::time::timeout_at(until, parts).await;
    // Whoever waits for one of them was told to stop, and may not get to it any more.
    programs::stop_all().await;
}

/// Not a wait in the thread's own way: nothing could end that.
async fn ended(thread: Option<JoinHandle<()>>) {
    let Some(thread) = thread else { return };
    while !thread.is_finished() {
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}
