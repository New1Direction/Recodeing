//! Agents whose dashboard closed while they were at work.
//!
//! The dashboard that starts an agent holds a lock for as long as it looks after it
//! ([`recode_ext::watch_lock`]). When nobody holds that lock any more, the next dashboard finds out what
//! became of the agent, so that it is not `RUNNING` for ever and its issue can be started again.
//!
//! # Limits
//!
//! - It looks when agents are listed or triggered, not by itself.
//! - An agent of version 1.31.0 or earlier has no lock. One that had not begun is `UNKNOWN` then.

use super::orb_drivers::keep_its_work;
use super::orb_stop::is_an_agent;
use super::orb_store::{
    PROVISIONING, READY_FOR_REVIEW, RUNNING, UNKNOWN, append_log, load_store, set_not_started,
    set_status,
};
use super::{OrbRecord, logs_dir};
use crate::Shared;
use recode_ext::watch_lock::{Watch, Watched, finish, look};
use std::path::{Path, PathBuf};

/// The lock of the one that looks after agent `id`.
pub(super) fn watch_file(state: &Shared, id: &str) -> Option<PathBuf> {
    let dirs = state.resolve_dirs()?;
    Some(dirs.data.join("orb-watch").join(format!("{id}.lock")))
}

/// Whether somebody has to stay with `orb` in the state it is in.
fn needs_somebody(orb: &OrbRecord) -> bool {
    orb.status == PROVISIONING
        || (orb.status == RUNNING && matches!(orb.driver.as_str(), "local_orb" | "ssh_docker"))
}

/// Gives every agent that nobody looks after the state it is in now.
pub(super) async fn settle(state: &Shared) {
    // A list that cannot be read is reported by whoever reads it next.
    let Ok(store) = load_store(state) else { return };
    for orb in store.orbs.iter().filter(|orb| needs_somebody(orb)) {
        settle_one(state, &orb.id).await;
    }
}

async fn settle_one(state: &Shared, id: &str) {
    let Some(file) = watch_file(state, id) else {
        return;
    };
    let ours = match look(&file) {
        Ok(Watched::NoLonger(watch)) => Some(watch),
        Ok(Watched::Never) => None,
        Ok(Watched::Yes) | Err(_) => return,
    };
    // Its driver may have ended since the list was read.
    let Ok(store) = load_store(state) else { return };
    let found = store.orbs.into_iter().find(|orb| orb.id == id);
    let Some(orb) = found.filter(needs_somebody) else {
        return;
    };
    let is_settled = settle_state(state, &orb, ours.as_ref()).await;
    if let (true, Some(watch)) = (is_settled, ours) {
        finish(&file, watch);
    }
}

/// Says whether nobody has to look again. `ours` is the lock of the dashboard that closed.
async fn settle_state(state: &Shared, orb: &OrbRecord, ours: Option<&Watch>) -> bool {
    let log = logs_dir(state).join(format!("{}.log", orb.id));
    match (orb.status.as_str(), orb.driver.as_str()) {
        // It is `RUNNING` before anything is started.
        (PROVISIONING, _) if ours.is_some() => {
            append_log(
                &log,
                "Nothing was started: the dashboard closed before that.",
            );
            set_not_started(state, orb, "FAILED");
            true
        }
        (_, "local_orb") if orb.status == RUNNING => settle_here(state, orb, &log).await,
        _ => {
            append_log(
                &log,
                "The dashboard closed, and the agent may go on without it. On an SSH Docker host Pull & Tour Branch fetches its work once it has ended.",
            );
            set_status(state, &orb.id, UNKNOWN)
        }
    }
}

/// An agent on this computer goes on when its dashboard closes.
async fn settle_here(state: &Shared, orb: &OrbRecord, log: &Path) -> bool {
    if let Some(pid) = orb.pid
        && !matches!(is_an_agent(pid).await, Ok(false))
    {
        return false;
    }
    append_log(
        log,
        "The agent ended while no dashboard was open, so how it ended is not known.",
    );
    if let Some(folder) = &orb.worktree_dir {
        let project = orb
            .project
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| state.current_project());
        keep_its_work(state, &project, orb, Path::new(folder), log).await;
    }
    set_status(state, &orb.id, READY_FOR_REVIEW)
}

/// Clears up after an agent that is stopped and whose dashboard is gone. The work of one on this computer
/// goes on its branch. A driver that is still there does both itself.
pub(super) async fn settle_stopped(state: &Shared, orb: &OrbRecord) {
    let Some(file) = watch_file(state, &orb.id) else {
        return;
    };
    let ours = match look(&file) {
        Ok(Watched::NoLonger(watch)) => Some(watch),
        // One of an earlier version, or one that was cleared up: its commit has nothing to add then.
        Ok(Watched::Never) => None,
        Ok(Watched::Yes) | Err(_) => return,
    };
    let folder = orb.worktree_dir.as_deref().map(Path::new);
    if let Some(folder) = folder.filter(|folder| orb.driver == "local_orb" && folder.is_dir()) {
        let log = logs_dir(state).join(format!("{}.log", orb.id));
        let project = orb
            .project
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| state.current_project());
        keep_its_work(state, &project, orb, folder, &log).await;
    }
    if let Some(watch) = ours {
        finish(&file, watch);
    }
}
