//! Autonomous coding agent: the Rust supervisor (`orbd host agentd`).
//!
//! Responsibilities split:
//! * `agent/loop.ts` (Bun, on the host, no credentials) owns the reasoning
//!   loop: prompt, tool schemas, parsing and validating tool calls.
//! * This module is the authority. It journals every model request and
//!   response, every tool intent and result, usage and cost; enforces budgets,
//!   permissions and approvals; is the only holder of the model API key (the
//!   gateway); executes irreversible effects exactly once; and decides
//!   completion by independent verification, never by the agent's message.
//! * Tools execute inside the orb sandbox as fenced orb tasks (Spike 001
//!   machinery), so a dead supervisor does not stop or duplicate them.
//!
//! Everything lives in host.db, which the sandbox cannot write.

use crate::db;
use crate::host::HOST_MIGRATIONS;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// Not used in this file: `engine.rs` and `pilot.rs` take these with `use super::*`.
use crate::host::Host;
use crate::util::{atomic_write, nonce, now_ms, sha256_hex};
use crate::{crash, tasks};
use anyhow::{Context, anyhow, bail};
use journal::{append_msg, assistant_turns};
use lease::check_lease;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use state::{budget_block, set_state};
use std::io::{Read, Write};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

mod agentd;
mod classify;
mod create;
pub mod effects;
pub mod gateway;
mod journal;
mod lease;
mod model;
mod operator;
mod receipt;
mod resume;
mod run;
mod socket;
mod state;
mod tools;
mod verify;

pub const LOOP_TS: &str = include_str!("../agent/loop.ts");

#[cfg(test)]
#[path = "coder_effect_tests.rs"]
mod effect_tests;
#[path = "engine.rs"]
pub mod engine;
#[path = "pilot.rs"]
pub mod pilot;

pub use crate::coder_rules::{
    Effect, is_destructive, is_test_command, parse_effect, parse_test_counts, safe_to_retry,
};
pub use agentd::agentd;
pub use classify::classify;
pub use create::create_run;
pub(crate) use create::create_run_with_step;
pub use journal::{emit, format_event, history};
pub use lease::Lease;
pub use operator::{decide_approval, request_flag, review_result, steer};
pub use receipt::write_receipt;
pub use resume::{continue_run, resume, retry_model};
pub use run::{ENGINES, KINDS, PERMISSIONS, Run, RunSpec, load};
pub(crate) use verify::independent_check;

const PROJECT_ROOT: &str = "/workspace/project";
const LONG_POLL_MS: i64 = 15_000;

pub struct Ctx {
    pub home: PathBuf,
    pub epoch: i64,
    loops: agentd::Loops,
    verifying: Mutex<HashSet<String>>,
    pilots: Mutex<HashSet<String>>,
}

pub fn hconn(home: &Path) -> Result<Connection> {
    db::open_with(&home.join("host.db"), HOST_MIGRATIONS)
}

pub fn run_dir(home: &Path, run: &str) -> PathBuf {
    home.join("agent").join(run)
}

fn excerpt(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… ({} more bytes)", &s[..end], s.len() - end)
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests;
