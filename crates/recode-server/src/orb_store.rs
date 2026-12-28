//! What is kept about remote agents: the agents, triggers and settings in one file, the keys of the
//! services in another. All of it is read and changed here.
//!
//! # Limits
//!
//! - The list holds the newest agents only. One that falls off it goes on, and cannot be stopped here.
//! - A log line that cannot be written is lost.

use super::{FleetSecrets, FleetStore, OrbRecord, logs_dir};
use crate::{Shared, json_response};
use axum::http::StatusCode;
use axum::response::Response;
use recode_core::Coded;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use serde_json::json;
use std::fs;
use std::io::Write as _;
use std::path::Path;

const LIST: &str = "orb-fleet.json";
const KEYS: &str = "orb-fleet-secrets.json";

/// The person stopped it, and it has stopped. What its driver finds out later does not change that.
pub(super) const STOPPED: &str = "STOPPED";
/// It ended without having done its task, as far as its driver knows.
pub(super) const READY_FOR_REVIEW: &str = "READY_FOR_REVIEW";
/// Nothing of it runs yet.
pub(super) const PROVISIONING: &str = "PROVISIONING";
pub(super) const RUNNING: &str = "RUNNING";
/// It was started, and whether it still runs is not known. It can be spending.
pub(super) const UNKNOWN: &str = "UNKNOWN";

/// Whether an agent in this state may be running, as far as is known.
pub(super) fn may_run(status: &str) -> bool {
    matches!(status, PROVISIONING | RUNNING | UNKNOWN)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StoreError {
    #[error("There is no data folder to keep remote agents in. Set HOME or RECODE_HOME.")]
    NoStorage,
    #[error(
        "That somebody looks after the remote agent could not be noted, so it was not started: {0}"
    )]
    Watch(#[source] std::io::Error),
    #[error(transparent)]
    File(#[from] StateFileError),
}

impl Coded for StoreError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoStorage => "remote_agents_no_storage",
            Self::Watch(_) => "remote_agents_no_lock",
            Self::File(error) => error.code(),
        }
    }

    fn retryable(&self) -> bool {
        match self {
            Self::NoStorage | Self::Watch(_) => false,
            Self::File(error) => error.retryable(),
        }
    }
}

impl StoreError {
    pub(super) fn answer(&self, state: &Shared) -> Response {
        json_response(
            state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": self.code(), "message": self.to_string() }),
        )
    }
}

fn file(state: &Shared, name: &str) -> Result<StateFile, StoreError> {
    let dirs = state.resolve_dirs().ok_or(StoreError::NoStorage)?;
    Ok(StateFile::private(dirs.data.join(name)))
}

/// The files that can be set aside when they are damaged.
pub(crate) fn stores(state: &Shared) -> Vec<Store> {
    let list = "the remote agents, their triggers and settings. An agent that still runs goes on, and \
                Recodeing cannot stop it when its list starts empty";
    let list = file(state, LIST).map(|file| Store::of::<FleetStore>(list, file));
    let keys = "the keys of the services that remote agents run on";
    let keys = file(state, KEYS).map(|file| Store::of::<FleetSecrets>(keys, file));
    [list, keys].into_iter().flatten().collect()
}

pub(super) fn load_store(state: &Shared) -> Result<FleetStore, StoreError> {
    let mut store: FleetStore = file(state, LIST)?.read()?;
    store.config.fill_empty();
    Ok(store)
}

pub(super) fn change_store<R>(
    state: &Shared,
    change: impl FnOnce(&mut FleetStore) -> R,
) -> Result<R, StoreError> {
    file(state, LIST)?.update(|store: &mut FleetStore| {
        store.config.fill_empty();
        Ok(change(store))
    })
}

pub(super) fn load_secrets(state: &Shared) -> Result<FleetSecrets, StoreError> {
    Ok(file(state, KEYS)?.read()?)
}

pub(super) fn change_secrets(
    state: &Shared,
    change: impl FnOnce(&mut FleetSecrets),
) -> Result<(), StoreError> {
    file(state, KEYS)?.update(|secrets| {
        change(secrets);
        Ok(())
    })
}

/// Changes one agent. `None` when it is not listed or could not be saved, which its log then says.
pub(super) fn update_orb<R>(
    state: &Shared,
    id: &str,
    change: impl FnOnce(&mut OrbRecord) -> R,
) -> Option<R> {
    let changed = change_store(state, |store| {
        store.orbs.iter_mut().find(|orb| orb.id == id).map(change)
    });
    changed.unwrap_or_else(|error| {
        let log = logs_dir(state).join(format!("{id}.log"));
        append_log(&log, &format!("What happened could not be saved: {error}"));
        None
    })
}

/// Gives an agent the state its driver found, unless the person stopped it. Says whether it did.
pub(super) fn set_status(state: &Shared, id: &str, status: &str) -> bool {
    let set = update_orb(state, id, |orb| {
        let goes_on = orb.status != STOPPED;
        if goes_on {
            orb.status = status.to_owned();
        }
        goes_on
    });
    set.unwrap_or(false)
}

/// Nothing ran and nothing was spent, which `status` says. A trigger may start the same task again.
pub(super) fn set_not_started(state: &Shared, orb: &OrbRecord, status: &str) {
    if !set_status(state, &orb.id, status) {
        return;
    }
    let Some(trigger) = &orb.trigger else { return };
    let released = change_store(state, |store| {
        for rule in store.triggers.iter_mut().filter(|rule| rule.id == *trigger) {
            rule.seen_keys.retain(|key| *key != orb.source);
        }
    });
    if let Err(error) = released {
        let log = logs_dir(state).join(format!("{}.log", orb.id));
        append_log(
            &log,
            &format!("Its trigger will not start it again: {error}"),
        );
    }
}

pub(super) fn append_log(log: &Path, line: &str) {
    let opened = fs::OpenOptions::new().create(true).append(true).open(log);
    if let Ok(mut file) = opened {
        let _ = file.write_all(format!("{}\n", line.trim_end_matches('\n')).as_bytes());
    }
}
