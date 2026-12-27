//! Bounded read-only dispatch to explicitly identified workers.
//!
//! The shipped workers are local, in-process readers of private project snapshots. There is no
//! network transport, remote authentication, arbitrary command execution or model-written code
//! runtime. A batch is not a transaction. Timeouts after dispatch have unknown outcomes and are
//! never retried; blocking filesystem operations may continue after their async waiter times out.
//! Call IDs are single-use within one dispatcher only; this is not a durable or cross-process journal.

mod batch;
mod dispatcher;
mod local;
mod operation;
#[cfg(test)]
mod tests;

use super::worker_fingerprint::fingerprint;
use super::{restricted_path, snapshot};
use async_trait::async_trait;
use recode_core::Coded;
use recode_core::config::{GateMode, GateSettings};
use recode_core::paths::Dirs;
use recode_gate::{Decision, Gate, GateEnv, GateRequest, GuardDirs, GuardedSet};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

pub use batch::{BatchEntry, BatchFile, LocalReport, run_local};
pub use dispatcher::Dispatcher;
use dispatcher::validate_calls;
pub use local::LocalWorker;
pub use operation::Operation;

pub const BATCH_FORMAT: &str = "recode-worker-batch@v1";
pub const REPORT_FORMAT: &str = "recode-worker-report@v1";
pub const BATCH_FORMAT_V2: &str = "recode-worker-batch@v2";
pub const REPORT_FORMAT_V2: &str = "recode-worker-report@v2";
pub const BATCH_FORMAT_V3: &str = "recode-worker-batch@v3";
pub const REPORT_FORMAT_V3: &str = "recode-worker-report@v3";
const MAX_CALLS: usize = 16;
const MAX_RETAINED_CALL_IDS: usize = 4096;
const MAX_BATCH_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_BYTES: usize = 8 * 1024;
const MAX_RAW_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_WORKERS: usize = 8;
const MAX_PARALLEL: usize = 4;
const DEFAULT_TIMEOUT_MS: u64 = 20_000;
const MAX_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("invalid worker batch or worker configuration: {0}")]
    Invalid(&'static str),
    #[error("cannot prepare a private project snapshot: {0}")]
    Snapshot(String),
    #[error("cannot create or clean the private worker workspace: {0}")]
    Workspace(#[from] std::io::Error),
    #[error("secure randomness is unavailable for worker identity")]
    Random,
    #[error("a worker setup task stopped unexpectedly")]
    Setup,
}

impl Coded for WorkerError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "worker_invalid",
            Self::Snapshot(_) => "worker_snapshot",
            Self::Workspace(_) => "worker_workspace",
            Self::Random => "worker_random",
            Self::Setup => "worker_setup",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ListFiles,
    ReadFile,
    SearchCode,
    FindFiles,
    FindFilesFuzzy,
}

/// Immutable identity and destination-side limits for one attached worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WorkerInfo {
    pub name: String,
    pub instance_id: String,
    pub snapshot_id: String,
    pub capabilities: Vec<Capability>,
    pub max_parallel: usize,
    /// All implementations shipped today say `local_snapshot`.
    pub kind: String,
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}
fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn hex_ok(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A pinned target. A missing identity is only useful for reporting an unattached name.
#[derive(Clone, Debug, Serialize)]
pub struct Target {
    pub name: String,
    pub instance_id: Option<String>,
    pub snapshot_id: Option<String>,
}

impl From<&WorkerInfo> for Target {
    fn from(info: &WorkerInfo) -> Self {
        Self {
            name: info.name.clone(),
            instance_id: Some(info.instance_id.clone()),
            snapshot_id: Some(info.snapshot_id.clone()),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Call {
    pub id: String,
    pub target: Target,
    pub operation: Operation,
    pub timeout_ms: u64,
}

/// One result is retained for every call, even when other calls fail.
#[derive(Debug, Serialize)]
pub struct CallResult {
    pub id: String,
    pub target: Target,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Completed {
        output: String,
        truncated: bool,
        omitted_bytes: u64,
    },
    Failed {
        code: String,
        output: Option<String>,
        truncated: Option<bool>,
        omitted_bytes: Option<u64>,
    },
    NotDispatched {
        code: String,
    },
    OutcomeUnknown {
        code: String,
    },
}

impl Outcome {
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Completed { .. })
    }
}

/// Reply from a host-supplied worker. Backends and their classification are trusted inputs.
pub enum WorkerReply {
    Completed(String),
    Failed {
        code: &'static str,
        output: Option<String>,
    },
    NotDispatched(&'static str),
    OutcomeUnknown(&'static str),
}

#[async_trait]
pub trait Worker: Send + Sync {
    fn info(&self) -> WorkerInfo;
    /// The worker must enforce the pinned target, capability and workspace policy before executing.
    async fn call(&self, id: &str, target: &Target, operation: Operation) -> WorkerReply;
}
