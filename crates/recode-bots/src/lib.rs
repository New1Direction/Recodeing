//! Bots: persistent coding agents for Recodeing.
//!
//! A bot has one durable conversation, a lead agent that reasons and plans, and a deterministic
//! execution controller that owns leases, dispatch, limits, isolated workers, verification,
//! cancellation, restart recovery and publishing. See `docs/BOTS.md`.

pub mod actions;
pub mod agent;
pub mod backend;
pub mod boxes;
pub mod cloud_model;
pub mod commands;
pub mod controller;
pub mod db;
pub mod deploy;
pub mod error;
pub mod git;
pub mod github;
pub mod http;
pub mod lead;
pub mod linear;
pub mod mirror;
pub mod model;
pub mod notify;
pub mod orbd_backend;
pub mod proc;
pub mod schedule;
pub mod slack;
pub mod store;
pub mod triggers;

pub use error::{BotsError, Result};

#[cfg(test)]
pub(crate) mod testutil {
    use crate::model::NewBot;
    use std::path::Path;

    /// A minimal valid bot for `dir`.
    pub fn new_bot(dir: &Path) -> NewBot {
        NewBot {
            name: "Keeper".into(),
            responsibility: "Keep the app healthy".into(),
            project_path: dir.display().to_string(),
            repos: vec!["acme/app".into()],
            ..NewBot::default()
        }
    }
}
