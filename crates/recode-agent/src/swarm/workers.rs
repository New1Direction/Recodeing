//! Bounded read-only dispatch to explicitly identified workers.
//!
//! The shipped workers are local, in-process readers of private project snapshots. There is no
//! network transport, remote authentication, arbitrary command execution or model-written code
//! runtime. A batch is not a transaction. Timeouts after dispatch have unknown outcomes and are
//! never retried; blocking filesystem operations may continue after their async waiter times out.
//! Call IDs are single-use within one dispatcher only; this is not a durable or cross-process journal.

use super::{restricted_path, snapshot};
use async_trait::async_trait;
use ignore::WalkBuilder;
use recode_core::config::{GateMode, GateSettings};
use recode_core::paths::Dirs;
use recode_core::{Coded, ToolCall};
use recode_gate::{Decision, Gate, GateEnv, GateRequest, GuardDirs, GuardedSet};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, Metadata, Permissions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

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
const MAX_SNAPSHOT_ENTRIES: usize = snapshot::MAX_WORKER_ENTRIES;
const MAX_SNAPSHOT_FILES: usize = snapshot::MAX_WORKER_FILES;
const MAX_SNAPSHOT_BYTES: usize = snapshot::MAX_WORKER_TOTAL_BYTES as usize;
const SNAPSHOT_DEADLINE: Duration = snapshot::WORKER_DEADLINE;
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

fn current_dir() -> String {
    ".".into()
}
fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}
fn default_matches() -> u32 {
    20
}

// An omitted query is valid, but an explicit null must not disappear in older batch formats.
fn non_null_query<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

/// The complete allowlist of operations in this first worker implementation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    ListFiles {
        #[serde(default = "current_dir")]
        path: String,
    },
    ReadFile {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line_byte_offset: Option<u32>,
    },
    SearchCode {
        #[serde(default = "current_dir")]
        path: String,
        pattern: String,
        #[serde(default)]
        literal: bool,
        #[serde(default = "default_matches")]
        max_results: u32,
    },
    FindFiles {
        #[serde(default = "current_dir")]
        path: String,
        glob: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(
            default,
            deserialize_with = "non_null_query",
            skip_serializing_if = "Option::is_none"
        )]
        query: Option<String>,
    },
}

impl Operation {
    fn capability(&self) -> Capability {
        match self {
            Self::ListFiles { .. } => Capability::ListFiles,
            Self::ReadFile { .. } => Capability::ReadFile,
            Self::SearchCode { .. } => Capability::SearchCode,
            Self::FindFiles { query: Some(_), .. } => Capability::FindFilesFuzzy,
            Self::FindFiles { query: None, .. } => Capability::FindFiles,
        }
    }

    fn path(&self) -> &str {
        match self {
            Self::ListFiles { path }
            | Self::ReadFile { path, .. }
            | Self::SearchCode { path, .. }
            | Self::FindFiles { path, .. } => path,
        }
    }

    pub(crate) fn uses_fuzzy_find(&self) -> bool {
        matches!(self, Self::FindFiles { query: Some(_), .. })
    }

    fn valid(&self) -> bool {
        let value = self.path();
        let path = Path::new(value);
        if value.is_empty()
            || value.len() > 1024
            || value.chars().any(char::is_control)
            || path.is_absolute()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return false;
        }
        if let Self::SearchCode {
            pattern,
            max_results,
            ..
        } = self
            && (pattern.is_empty()
                || pattern.len() > 4096
                || pattern.contains('\0')
                || !(1..=100).contains(max_results))
        {
            return false;
        }
        if let Self::ReadFile {
            offset,
            limit,
            line_byte_offset,
            ..
        } = self
            && (offset.is_some_and(|value| !(1..=262_145).contains(&value))
                || limit.is_some_and(|value| !(1..=2_000).contains(&value))
                || line_byte_offset.is_some_and(|value| value > 8 * 1024 * 1024)
                || (line_byte_offset.is_some() && (offset.is_none() || *limit != Some(1))))
        {
            return false;
        }
        if let Self::FindFiles {
            glob, limit, query, ..
        } = self
            && (glob.is_empty()
                || glob.len() > 1024
                || glob.chars().any(char::is_control)
                || glob.starts_with('/')
                || glob.split('/').any(|part| part == "..")
                || limit.is_some_and(|value| !(1..=1000).contains(&value))
                || query.as_ref().is_some_and(|value| {
                    value.trim().is_empty()
                        || value.len() > recode_ffi::FUZZY_MAX_QUERY_BYTES
                        || value.chars().any(char::is_control)
                }))
        {
            return false;
        }
        true
    }

    fn tool_call(&self, id: &str) -> ToolCall {
        let (name, input) = match self {
            Self::ListFiles { path } => ("list_files", json!({"path":path})),
            Self::ReadFile {
                path,
                offset,
                limit,
                line_byte_offset,
            } => {
                let mut input = json!({"path":path});
                if let Some(offset) = offset {
                    input["offset"] = json!(offset);
                }
                if let Some(limit) = limit {
                    input["limit"] = json!(limit);
                }
                if let Some(position) = line_byte_offset {
                    input["line_byte_offset"] = json!(position);
                }
                ("read_file", input)
            }
            Self::SearchCode {
                path,
                pattern,
                literal,
                max_results,
            } => (
                "search_code",
                json!({"path":path,"pattern":pattern,"literal":literal,"max_results":max_results}),
            ),
            Self::FindFiles {
                path,
                glob,
                limit,
                query,
            } => {
                let mut input = json!({"path":path,"glob":glob});
                if let Some(limit) = limit {
                    input["limit"] = json!(limit);
                }
                if let Some(query) = query {
                    input["query"] = json!(query);
                }
                ("find_files", input)
            }
        };
        ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        }
    }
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

#[derive(Clone)]
struct Registered {
    info: WorkerInfo,
    worker: Arc<dyn Worker>,
    permits: Arc<Semaphore>,
}

/// Fixed registry: this version does not attach, reconnect or replace workers dynamically.
pub struct Dispatcher {
    workers: BTreeMap<String, Registered>,
    permits: Arc<Semaphore>,
    used_call_ids: Mutex<HashSet<String>>,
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

impl Dispatcher {
    pub fn new(workers: Vec<Arc<dyn Worker>>, max_parallel: usize) -> Result<Self, WorkerError> {
        if workers.is_empty()
            || workers.len() > MAX_WORKERS
            || !(1..=MAX_PARALLEL).contains(&max_parallel)
        {
            return Err(WorkerError::Invalid(
                "worker count or parallelism is outside its limit",
            ));
        }
        let mut registry = BTreeMap::new();
        for worker in workers {
            let info = worker.info();
            if !name_ok(&info.name)
                || !hex_ok(&info.instance_id, 32)
                || !hex_ok(&info.snapshot_id, 64)
                || !(1..=MAX_PARALLEL).contains(&info.max_parallel)
                || info.capabilities.is_empty()
                || info.capabilities.len() > 5
                || info
                    .capabilities
                    .iter()
                    .enumerate()
                    .any(|(i, cap)| info.capabilities[..i].contains(cap))
                || info.kind.is_empty()
                || info.kind.len() > 64
                || crate::require_clean(
                    &serde_json::to_value(&info)
                        .map_err(|_| WorkerError::Invalid("invalid worker metadata"))?,
                )
                .is_err()
            {
                return Err(WorkerError::Invalid(
                    "invalid worker identity or capability limits",
                ));
            }
            let permits = Arc::new(Semaphore::new(info.max_parallel));
            if registry
                .insert(
                    info.name.clone(),
                    Registered {
                        info,
                        worker,
                        permits,
                    },
                )
                .is_some()
            {
                return Err(WorkerError::Invalid("worker names must be unique"));
            }
        }
        Ok(Self {
            workers: registry,
            permits: Arc::new(Semaphore::new(max_parallel)),
            used_call_ids: Mutex::new(HashSet::new()),
        })
    }

    pub fn inventory(&self) -> Vec<WorkerInfo> {
        self.workers
            .values()
            .map(|worker| worker.info.clone())
            .collect()
    }

    /// Validate and reserve the whole batch before dispatch, then return outcomes in input order.
    /// IDs are single-use for this dispatcher's lifetime, including calls not dispatched. The
    /// registry holds at most 4,096 IDs and does not survive a restart or coordinate other dispatchers.
    pub async fn dispatch(&self, calls: Vec<Call>) -> Result<Vec<CallResult>, WorkerError> {
        validate_calls(&calls)?;
        {
            let mut used = self
                .used_call_ids
                .lock()
                .map_err(|_| WorkerError::Invalid("call ID registry is unavailable"))?;
            if calls.iter().any(|call| used.contains(&call.id)) {
                return Err(WorkerError::Invalid(
                    "a call ID was already used by this dispatcher",
                ));
            }
            if used.len() + calls.len() > MAX_RETAINED_CALL_IDS {
                return Err(WorkerError::Invalid(
                    "the dispatcher call ID limit was reached",
                ));
            }
            used.extend(calls.iter().map(|call| call.id.clone()));
        }
        let mut tasks = tokio::task::JoinSet::new();
        let mut task_indices = HashMap::new();
        let mut order = Vec::with_capacity(calls.len());
        for (index, call) in calls.into_iter().enumerate() {
            let entry = self.workers.get(&call.target.name).cloned();
            let permits = self.permits.clone();
            let id = call.id.clone();
            let target = call.target.clone();
            let deadline = tokio::time::Instant::now() + Duration::from_millis(call.timeout_ms);
            order.push((id, target));
            let handle = tasks
                .spawn(async move { (index, dispatch_one(call, entry, permits, deadline).await) });
            task_indices.insert(handle.id(), index);
        }
        // Dropping this JoinSet aborts queued dispatch tasks. A spawned task checks cancellation
        // before invoking its worker; an invoked worker keeps its permits until it finishes.
        let mut outcomes: Vec<Option<Outcome>> =
            std::iter::repeat_with(|| None).take(order.len()).collect();
        while let Some(result) = tasks.join_next_with_id().await {
            match result {
                Ok((_, (index, outcome))) => outcomes[index] = Some(outcome),
                Err(error) => {
                    if let Some(index) = task_indices.get(&error.id()) {
                        outcomes[*index] = Some(Outcome::OutcomeUnknown {
                            code: "worker_task_stopped".into(),
                        });
                    }
                }
            }
        }
        Ok(order
            .into_iter()
            .zip(outcomes)
            .map(|((id, target), outcome)| CallResult {
                id,
                target,
                outcome: outcome.unwrap_or_else(|| Outcome::OutcomeUnknown {
                    code: "worker_task_stopped".into(),
                }),
            })
            .collect())
    }
}

fn validate_calls(calls: &[Call]) -> Result<(), WorkerError> {
    if calls.is_empty() || calls.len() > MAX_CALLS {
        return Err(WorkerError::Invalid("a batch needs 1 to 16 calls"));
    }
    for call in calls {
        if !id_ok(&call.id)
            || !name_ok(&call.target.name)
            || !call.operation.valid()
            || !(1..=MAX_TIMEOUT_MS).contains(&call.timeout_ms)
            || call
                .target
                .instance_id
                .as_ref()
                .is_some_and(|id| !hex_ok(id, 32))
            || call
                .target
                .snapshot_id
                .as_ref()
                .is_some_and(|id| !hex_ok(id, 64))
        {
            return Err(WorkerError::Invalid(
                "a call has invalid fields, limits or a duplicate ID",
            ));
        }
    }
    let value =
        serde_json::to_value(calls).map_err(|_| WorkerError::Invalid("cannot encode batch"))?;
    if serde_json::to_vec(&value)
        .map_err(|_| WorkerError::Invalid("cannot encode batch"))?
        .len()
        > MAX_BATCH_BYTES
        || crate::require_clean(&value).is_err()
    {
        return Err(WorkerError::Invalid(
            "batch is too large or contains credential-like text",
        ));
    }
    // Calls are size-bounded and scanned before any IDs enter a hash set.
    let mut ids = HashSet::new();
    if calls.iter().any(|call| !ids.insert(&call.id)) {
        return Err(WorkerError::Invalid(
            "a call has invalid fields, limits or a duplicate ID",
        ));
    }
    Ok(())
}

async fn dispatch_one(
    call: Call,
    entry: Option<Registered>,
    global: Arc<Semaphore>,
    deadline: tokio::time::Instant,
) -> Outcome {
    let Some(entry) = entry else {
        return Outcome::NotDispatched {
            code: "worker_not_attached".into(),
        };
    };
    if call.target.instance_id.as_deref() != Some(entry.info.instance_id.as_str())
        || call.target.snapshot_id.as_deref() != Some(entry.info.snapshot_id.as_str())
    {
        return Outcome::NotDispatched {
            code: "worker_identity_mismatch".into(),
        };
    }
    if !entry
        .info
        .capabilities
        .contains(&call.operation.capability())
    {
        return Outcome::NotDispatched {
            code: "capability_denied".into(),
        };
    }
    let worker_permit = match tokio::time::timeout_at(deadline, entry.permits.acquire_owned()).await
    {
        Ok(Ok(permit)) => permit,
        _ => {
            return Outcome::NotDispatched {
                code: "queue_deadline".into(),
            };
        }
    };
    let global_permit = match tokio::time::timeout_at(deadline, global.acquire_owned()).await {
        Ok(Ok(permit)) => permit,
        _ => {
            return Outcome::NotDispatched {
                code: "queue_deadline".into(),
            };
        }
    };
    if entry.worker.info() != entry.info {
        return Outcome::NotDispatched {
            code: "worker_identity_changed".into(),
        };
    }
    // A semaphore can be ready even when timeout_at's deadline has already passed.
    if tokio::time::Instant::now() >= deadline {
        return Outcome::NotDispatched {
            code: "queue_deadline".into(),
        };
    }
    // A timed-out blocking call can keep running. Keep both permits in the detached task until
    // the worker actually returns, so a timeout cannot silently defeat the concurrency limits.
    let worker = entry.worker.clone();
    // Dropping the sender signals cancellation to a task that has not started the worker yet.
    let (keep_running, mut cancellation) = tokio::sync::oneshot::channel::<()>();
    let mut task = tokio::spawn(async move {
        let _global_permit = global_permit;
        let _worker_permit = worker_permit;
        // The task can wait to be polled after it was spawned. Do not start stale work.
        if tokio::time::Instant::now() >= deadline {
            return WorkerReply::NotDispatched("queue_deadline");
        }
        if matches!(
            cancellation.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ) {
            return WorkerReply::NotDispatched("cancelled_before_dispatch");
        }
        worker.call(&call.id, &call.target, call.operation).await
    });
    let outcome = match tokio::time::timeout_at(deadline, &mut task).await {
        Ok(Ok(reply)) => sanitize_reply(reply),
        Ok(Err(_)) => Outcome::OutcomeUnknown {
            code: "worker_task_stopped".into(),
        },
        Err(_) => Outcome::OutcomeUnknown {
            code: "deadline_after_dispatch".into(),
        },
    };
    drop(keep_running);
    outcome
}

fn safe_code(code: &str) -> String {
    if id_ok(code) && crate::require_clean(&Value::String(code.into())).is_ok() {
        code.into()
    } else {
        "worker_error".into()
    }
}

fn bounded_output(output: &str) -> Option<(String, bool, u64)> {
    let clean = crate::clean_text(output).ok()?;
    let mut end = clean.len().min(MAX_OUTPUT_BYTES);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    let omitted = u64::try_from(clean.len() - end).ok()?;
    Some((clean[..end].to_owned(), omitted > 0, omitted))
}

fn sanitize_reply(reply: WorkerReply) -> Outcome {
    match reply {
        WorkerReply::Completed(output) if output.len() > MAX_RAW_OUTPUT_BYTES => Outcome::Failed {
            code: "worker_output_limit".into(),
            output: None,
            truncated: None,
            omitted_bytes: None,
        },
        WorkerReply::Completed(output) => match bounded_output(&output) {
            Some((output, truncated, omitted_bytes)) => Outcome::Completed {
                output,
                truncated,
                omitted_bytes,
            },
            None => Outcome::Failed {
                code: "redaction_failed".into(),
                output: None,
                truncated: None,
                omitted_bytes: None,
            },
        },
        WorkerReply::Failed { code, output } => {
            let bounded = match output {
                Some(output) if output.len() > MAX_RAW_OUTPUT_BYTES => {
                    return Outcome::Failed {
                        code: "worker_output_limit".into(),
                        output: None,
                        truncated: None,
                        omitted_bytes: None,
                    };
                }
                Some(output) => match bounded_output(&output) {
                    Some(value) => Some(value),
                    None => {
                        return Outcome::Failed {
                            code: "redaction_failed".into(),
                            output: None,
                            truncated: None,
                            omitted_bytes: None,
                        };
                    }
                },
                None => None,
            };
            let (output, truncated, omitted_bytes) = match bounded {
                Some((text, truncated, omitted)) => (Some(text), Some(truncated), Some(omitted)),
                None => (None, None, None),
            };
            Outcome::Failed {
                code: safe_code(code),
                output,
                truncated,
                omitted_bytes,
            }
        }
        WorkerReply::NotDispatched(code) => Outcome::NotDispatched {
            code: safe_code(code),
        },
        WorkerReply::OutcomeUnknown(code) => Outcome::OutcomeUnknown {
            code: safe_code(code),
        },
    }
}

#[derive(Serialize)]
struct FileFingerprint<'a> {
    path: &'a str,
    kind: &'static str,
    mode: u32,
    sha256: Option<String>,
}

#[cfg(unix)]
fn fingerprint_mode(permissions: &Permissions) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    permissions.mode() & 0o7777
}

#[cfg(not(unix))]
fn fingerprint_mode(_permissions: &Permissions) -> u32 {
    0
}

#[cfg(unix)]
fn root_still_matches(path: &Path, opened: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|current| {
        current.is_dir()
            && !current.file_type().is_symlink()
            && current.dev() == opened.dev()
            && current.ino() == opened.ino()
            && current.mode() == opened.mode()
    })
}

#[cfg(not(unix))]
fn root_still_matches(path: &Path, _opened: &Metadata) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|current| current.is_dir() && !current.file_type().is_symlink())
}

/// Open a relative directory one component at a time without following links.
fn open_directory_beneath(root: &File, relative: &Path) -> Result<File, WorkerError> {
    if snapshot::safe_relative(relative).is_none() {
        return Err(WorkerError::Snapshot("unsupported snapshot path".into()));
    }
    let mut directory = root
        .try_clone()
        .map_err(|_| WorkerError::Snapshot("cannot open snapshot directory".into()))?;
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(WorkerError::Snapshot("unsupported snapshot path".into()));
        };
        directory = recode_ffi::open_child_directory(&directory, name)
            .map_err(|_| WorkerError::Snapshot("cannot open snapshot directory".into()))?;
    }
    Ok(directory)
}

/// Hash only bounded paths and UTF-8 contents that passed credential scanning.
fn fingerprint(root: &Path, guard: &GuardedSet) -> Result<String, WorkerError> {
    let start = Instant::now();
    let root_file = recode_ffi::open_directory(root)
        .map_err(|_| WorkerError::Snapshot("cannot open the snapshot root".into()))?;
    let root_metadata = root_file
        .metadata()
        .map_err(|_| WorkerError::Snapshot("cannot inspect the snapshot root".into()))?;
    if !root_metadata.is_dir() || !root_still_matches(root, &root_metadata) {
        return Err(WorkerError::Snapshot(
            "snapshot root changed or is not a directory".into(),
        ));
    }
    let root_mode = fingerprint_mode(&root_metadata.permissions());
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(false)
        .follow_links(false)
        .max_depth(Some(33))
        .sort_by_file_path(|a, b| a.cmp(b));
    let mut entries = vec![(".".to_string(), "directory", root_mode, None)];
    let mut bytes_total = 0usize;
    let mut file_count = 0usize;
    for item in walk.build() {
        if start.elapsed() >= SNAPSHOT_DEADLINE {
            return Err(WorkerError::Snapshot(
                "fingerprinting exceeded 20 seconds".into(),
            ));
        }
        let entry =
            item.map_err(|_| WorkerError::Snapshot("cannot enumerate the snapshot".into()))?;
        if entry.depth() == 0 {
            continue;
        }
        if entries.len() >= MAX_SNAPSHOT_ENTRIES || entry.depth() > 32 {
            return Err(WorkerError::Snapshot(
                "snapshot entry or depth limit exceeded".into(),
            ));
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| WorkerError::Snapshot("snapshot path escaped".into()))?;
        let name = snapshot::safe_relative(relative)
            .ok_or_else(|| WorkerError::Snapshot("unsupported snapshot path".into()))?;
        if restricted_path(relative)
            || guard
                .check(&recode_gate::paths::normalize(entry.path(), root))
                .is_some()
        {
            return Err(WorkerError::Snapshot(
                "snapshot contains a protected path".into(),
            ));
        }
        let kind = entry
            .file_type()
            .ok_or_else(|| WorkerError::Snapshot("cannot inspect snapshot entry".into()))?;
        if kind.is_dir() {
            let directory = open_directory_beneath(&root_file, relative)?;
            let metadata = directory
                .metadata()
                .map_err(|_| WorkerError::Snapshot("cannot inspect snapshot directory".into()))?;
            if !metadata.is_dir() {
                return Err(WorkerError::Snapshot(
                    "snapshot entry is not a directory".into(),
                ));
            }
            entries.push((
                name,
                "directory",
                fingerprint_mode(&metadata.permissions()),
                None,
            ));
        } else if kind.is_file() {
            file_count += 1;
            if file_count > MAX_SNAPSHOT_FILES {
                return Err(WorkerError::Snapshot("snapshot file limit exceeded".into()));
            }
            let (bytes, permissions) =
                snapshot::read_worker_file(&root_file, relative).map_err(WorkerError::Snapshot)?;
            bytes_total = bytes_total
                .checked_add(bytes.len())
                .ok_or_else(|| WorkerError::Snapshot("snapshot size overflow".into()))?;
            if bytes_total > MAX_SNAPSHOT_BYTES || bytes.contains(&0) {
                return Err(WorkerError::Snapshot(
                    "snapshot size or text limit exceeded".into(),
                ));
            }
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| WorkerError::Snapshot("snapshot contains non-UTF-8 data".into()))?;
            crate::require_clean(&Value::String(text.to_owned())).map_err(|_| {
                WorkerError::Snapshot("snapshot contains credential-like text".into())
            })?;
            entries.push((
                name,
                "file",
                fingerprint_mode(&permissions),
                Some(hex::encode(recode_ffi::sha256(&bytes))),
            ));
        } else {
            return Err(WorkerError::Snapshot(
                "snapshot contains an unsupported entry".into(),
            ));
        }
    }
    if !root_still_matches(root, &root_metadata) {
        return Err(WorkerError::Snapshot(
            "snapshot root changed during fingerprinting".into(),
        ));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let manifest: Vec<_> = entries
        .iter()
        .map(|(path, kind, mode, sha256)| FileFingerprint {
            path,
            kind,
            mode: *mode,
            sha256: sha256.clone(),
        })
        .collect();
    let value = serde_json::to_value((&"recode-worker-snapshot@v1", manifest))
        .map_err(|_| WorkerError::Invalid("cannot encode snapshot"))?;
    crate::require_clean(&value).map_err(|_| {
        WorkerError::Snapshot("snapshot metadata contains credential-like text".into())
    })?;
    let bytes =
        serde_json::to_vec(&value).map_err(|_| WorkerError::Invalid("cannot encode snapshot"))?;
    Ok(hex::encode(recode_ffi::sha256(&bytes)))
}

/// A worker that can only read a bounded local snapshot through the existing gate and file tools.
pub struct LocalWorker {
    info: WorkerInfo,
    root: PathBuf,
    guard: Arc<GuardedSet>,
    gate: Gate,
}

impl LocalWorker {
    pub fn attach(
        name: &str,
        root: &Path,
        home: &Path,
        dirs: Option<&Dirs>,
    ) -> Result<Self, WorkerError> {
        if !name_ok(name) {
            return Err(WorkerError::Invalid("invalid worker name"));
        }
        let root = root
            .canonicalize()
            .map_err(|_| WorkerError::Snapshot("cannot open snapshot".into()))?;
        if !root.is_dir() {
            return Err(WorkerError::Snapshot("snapshot is not a directory".into()));
        }
        // Workers only read. Their gate stays in the `free` mode it has always used, whatever
        // the settings default is, so a read behaves the same as before the default changed.
        let settings = GateSettings {
            mode: GateMode::Free,
            ..GateSettings::default()
        };
        let guard_dirs = GuardDirs {
            home: crate::guard_forms(home, &root),
            roots: crate::guard_forms(&root, &root),
            config: dirs
                .map(|d| crate::guard_forms(&d.config, &root))
                .unwrap_or_default(),
            data: dirs
                .map(|d| crate::guard_data_forms(d, &root))
                .unwrap_or_default(),
        };
        let guard = Arc::new(
            GuardedSet::new(&settings, &guard_dirs, true)
                .map_err(|_| WorkerError::Invalid("cannot build worker path policy"))?,
        );
        let env = dirs.map_or_else(
            || GateEnv::new(vec![root.clone()], home),
            |dirs| GateEnv::from_dirs(vec![root.clone()], dirs),
        );
        let gate = Gate::new(&settings, env)
            .map_err(|_| WorkerError::Invalid("cannot build worker gate"))?;
        let snapshot_id = fingerprint(&root, &guard)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| WorkerError::Random)?;
        let info = WorkerInfo {
            name: name.into(),
            instance_id: hex::encode(random),
            snapshot_id,
            capabilities: vec![
                Capability::ListFiles,
                Capability::ReadFile,
                Capability::SearchCode,
                Capability::FindFiles,
                Capability::FindFilesFuzzy,
            ],
            max_parallel: 2,
            kind: "local_snapshot".into(),
        };
        Ok(Self {
            info,
            root,
            guard,
            gate,
        })
    }
}

#[async_trait]
impl Worker for LocalWorker {
    fn info(&self) -> WorkerInfo {
        self.info.clone()
    }

    async fn call(&self, id: &str, target: &Target, operation: Operation) -> WorkerReply {
        if target.name != self.info.name
            || target.instance_id.as_deref() != Some(self.info.instance_id.as_str())
            || target.snapshot_id.as_deref() != Some(self.info.snapshot_id.as_str())
        {
            return WorkerReply::NotDispatched("worker_identity_mismatch");
        }
        if !self.info.capabilities.contains(&operation.capability()) {
            return WorkerReply::NotDispatched("capability_denied");
        }
        if !id_ok(id)
            || !operation.valid()
            || restricted_path(Path::new(operation.path()))
            || serde_json::to_value(&operation)
                .ok()
                .is_none_or(|value| crate::require_clean(&value).is_err())
        {
            return WorkerReply::NotDispatched("path_or_operation_denied");
        }
        let call = operation.tool_call(id);
        let Some(spec) = recode_tools::specs()
            .into_iter()
            .find(|spec| spec.name == call.name)
        else {
            return WorkerReply::NotDispatched("capability_unavailable");
        };
        if spec.effect != recode_core::Effect::ReadOnly {
            return WorkerReply::NotDispatched("capability_not_read_only");
        }
        let prepared = match recode_tools::prepare(&call, &self.root) {
            Ok(prepared) => prepared,
            Err(_) => return WorkerReply::NotDispatched("invalid_path_or_input"),
        };
        let facts = prepared.facts();
        if !facts.writes.is_empty() || facts.command.is_some() {
            return WorkerReply::NotDispatched("capability_not_read_only");
        }
        for path in &facts.reads {
            let relative = match path.strip_prefix(&self.root) {
                Ok(path) => path,
                Err(_) => return WorkerReply::NotDispatched("path_denied"),
            };
            if restricted_path(relative)
                || self
                    .guard
                    .check(&recode_gate::paths::normalize(path, &self.root))
                    .is_some()
            {
                return WorkerReply::NotDispatched("path_denied");
            }
        }
        let verdict = self
            .gate
            .check(
                GateRequest::new(&call, &spec, &facts)
                    .cwd(&self.root)
                    .can_ask(false),
            )
            .await;
        if !matches!(verdict.decision, Decision::Allow) {
            return WorkerReply::NotDispatched("policy_denied");
        }
        let root = self.root.clone();
        let guard = self.guard.clone();
        let expected = self.info.snapshot_id.clone();
        let execution = tokio::task::spawn_blocking(move || {
            match fingerprint(&root, &guard) {
                Ok(id) if id == expected => {}
                Ok(_) => return WorkerReply::NotDispatched("snapshot_changed"),
                Err(_) => return WorkerReply::NotDispatched("snapshot_unavailable"),
            }
            let read_guard = guard.clone();
            let read_root = root.clone();
            let options = recode_tools::ExecutionOptions {
                read_allowed: Some(Arc::new(move |path| {
                    path.strip_prefix(&read_root)
                        .ok()
                        .is_some_and(|relative| !restricted_path(relative))
                        && read_guard
                            .check(&recode_gate::paths::normalize(path, &read_root))
                            .is_none()
                })),
                ..recode_tools::ExecutionOptions::default()
            };
            let output = prepared.run_with(&root, &options);
            if !matches!(fingerprint(&root, &guard), Ok(id) if id == expected) {
                return WorkerReply::Failed {
                    code: "snapshot_changed_during_call",
                    output: None,
                };
            }
            if output.is_error {
                WorkerReply::Failed {
                    code: "tool_failed",
                    output: Some(output.text()),
                }
            } else {
                WorkerReply::Completed(output.text())
            }
        })
        .await;
        execution.unwrap_or(WorkerReply::OutcomeUnknown("local_worker_stopped"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchVersion {
    V1,
    V2,
    V3,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchFile {
    pub format: String,
    pub calls: Vec<BatchEntry>,
}

impl BatchFile {
    /// Load a bounded local JSON batch; this does not dispatch any calls.
    pub fn from_file(path: &Path) -> Result<Self, WorkerError> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() > MAX_BATCH_BYTES as u64
        {
            return Err(WorkerError::Invalid(
                "batch file must be a small regular file",
            ));
        }
        let file = std::fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take(MAX_BATCH_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BATCH_BYTES {
            return Err(WorkerError::Invalid("batch file is too large"));
        }
        serde_json::from_slice(&bytes).map_err(|_| WorkerError::Invalid("batch JSON is invalid"))
    }

    pub(crate) fn validate(&self, parallelism: usize) -> Result<BatchVersion, WorkerError> {
        let version = match self.format.as_str() {
            BATCH_FORMAT => BatchVersion::V1,
            BATCH_FORMAT_V2 => BatchVersion::V2,
            BATCH_FORMAT_V3 => BatchVersion::V3,
            _ => return Err(WorkerError::Invalid("unsupported batch format")),
        };
        if version == BatchVersion::V1
            && self
                .calls
                .iter()
                .any(|entry| matches!(&entry.operation, Operation::FindFiles { .. }))
        {
            return Err(WorkerError::Invalid("find_files requires worker batch v2"));
        }
        if version == BatchVersion::V1
            && self.calls.iter().any(|entry| {
                matches!(
                    &entry.operation,
                    Operation::ReadFile {
                        line_byte_offset: Some(_),
                        ..
                    }
                )
            })
        {
            return Err(WorkerError::Invalid(
                "line_byte_offset requires worker batch v2",
            ));
        }
        if version != BatchVersion::V3
            && self
                .calls
                .iter()
                .any(|entry| entry.operation.uses_fuzzy_find())
        {
            return Err(WorkerError::Invalid(
                "fuzzy file queries require worker batch v3",
            ));
        }
        // Identities are populated after attachment; validate every other field before I/O.
        let tentative: Vec<_> = self
            .calls
            .iter()
            .map(|entry| Call {
                id: entry.id.clone(),
                target: Target {
                    name: entry.worker.clone(),
                    instance_id: None,
                    snapshot_id: None,
                },
                operation: entry.operation.clone(),
                timeout_ms: entry.timeout_ms,
            })
            .collect();
        validate_calls(&tentative)?;
        if !(1..=MAX_PARALLEL).contains(&parallelism) {
            return Err(WorkerError::Invalid("parallelism must be between 1 and 4"));
        }
        Ok(version)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchEntry {
    pub id: String,
    pub worker: String,
    pub operation: Operation,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

#[derive(Serialize)]
pub struct LocalReport {
    pub format: &'static str,
    pub workers: Vec<WorkerInfo>,
    pub snapshot: snapshot::SnapshotStats,
    pub results: Vec<CallResult>,
}

/// Run an explicitly supplied batch against two independent copies on this one local host.
pub async fn run_local(
    project: &Path,
    home: &Path,
    dirs: Option<&Dirs>,
    file: BatchFile,
    parallelism: usize,
) -> Result<LocalReport, WorkerError> {
    let version = file.validate(parallelism)?;
    let temp = recode_tools::private_tempdir("recode-worker-", None)?;
    let parent = temp.path().to_path_buf();
    let project = project.to_path_buf();
    let home = home.to_path_buf();
    let dirs = dirs.cloned();
    let (snapshot, first, second) = tokio::task::spawn_blocking(move || {
        let snapshot = snapshot::create_workers(&project, &home, &parent, dirs.as_ref())
            .map_err(WorkerError::Snapshot)?;
        let first = LocalWorker::attach("local-a", &snapshot.base, &home, dirs.as_ref())?;
        let second = LocalWorker::attach("local-b", &snapshot.work, &home, dirs.as_ref())?;
        if first.info.snapshot_id != second.info.snapshot_id {
            return Err(WorkerError::Snapshot("local copies do not match".into()));
        }
        Ok::<_, WorkerError>((snapshot, first, second))
    })
    .await
    .map_err(|_| WorkerError::Setup)??;
    let dispatcher = Dispatcher::new(vec![Arc::new(first), Arc::new(second)], parallelism)?;
    let inventory = dispatcher.inventory();
    let calls = file
        .calls
        .into_iter()
        .map(|entry| {
            let target = inventory
                .iter()
                .find(|info| info.name == entry.worker)
                .map(Target::from)
                .unwrap_or(Target {
                    name: entry.worker,
                    instance_id: None,
                    snapshot_id: None,
                });
            Call {
                id: entry.id,
                target,
                operation: entry.operation,
                timeout_ms: entry.timeout_ms,
            }
        })
        .collect();
    let results = dispatcher.dispatch(calls).await?;
    // Older readers do not know newer capability names, even though the attached workers do.
    let workers = inventory
        .into_iter()
        .map(|mut info| {
            info.capabilities.retain(|cap| match cap {
                Capability::FindFiles => version != BatchVersion::V1,
                Capability::FindFilesFuzzy => version == BatchVersion::V3,
                _ => true,
            });
            info
        })
        .collect();
    let report = LocalReport {
        format: match version {
            BatchVersion::V1 => REPORT_FORMAT,
            BatchVersion::V2 => REPORT_FORMAT_V2,
            BatchVersion::V3 => REPORT_FORMAT_V3,
        },
        workers,
        snapshot: snapshot.stats,
        results,
    };
    temp.close()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::{Barrier, Notify};

    fn fake_info(name: &str, instance: char, snapshot: char, max_parallel: usize) -> WorkerInfo {
        WorkerInfo {
            name: name.into(),
            instance_id: instance.to_string().repeat(32),
            snapshot_id: snapshot.to_string().repeat(64),
            capabilities: vec![Capability::ReadFile],
            max_parallel,
            kind: "test_only".into(),
        }
    }

    fn request(id: &str, info: &WorkerInfo, timeout_ms: u64) -> Call {
        Call {
            id: id.into(),
            target: Target::from(info),
            operation: Operation::ReadFile {
                path: "file".into(),
                offset: None,
                limit: None,
                line_byte_offset: None,
            },
            timeout_ms,
        }
    }

    struct Fake {
        info: WorkerInfo,
        calls: Arc<AtomicUsize>,
        delay: Duration,
        started: Option<Arc<Notify>>,
        release_first: Option<Arc<Notify>>,
        barrier: Option<Arc<Barrier>>,
        reply: &'static str,
    }

    #[async_trait]
    impl Worker for Fake {
        fn info(&self) -> WorkerInfo {
            self.info.clone()
        }
        async fn call(&self, _id: &str, _target: &Target, _operation: Operation) -> WorkerReply {
            let call_number = self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(started) = &self.started {
                started.notify_one();
            }
            if let Some(barrier) = &self.barrier {
                barrier.wait().await;
            }
            if call_number == 0
                && let Some(release) = &self.release_first
            {
                release.notified().await;
            }
            tokio::time::sleep(self.delay).await;
            match self.reply {
                "panic" => panic!("simulated worker failure"),
                "unknown" => WorkerReply::OutcomeUnknown("lost_after_dispatch"),
                "failure" => WorkerReply::Failed {
                    code: "tool_failed",
                    output: Some("could not read".into()),
                },
                "secret" => WorkerReply::Completed("API_TOKEN=abcdefghijklmnopqrstuvwx".into()),
                "long" => WorkerReply::Completed("é".repeat(MAX_OUTPUT_BYTES)),
                "oversized" => WorkerReply::Completed("x".repeat(MAX_RAW_OUTPUT_BYTES + 1)),
                _ => WorkerReply::Completed("ok".into()),
            }
        }
    }

    fn fake(info: WorkerInfo, calls: Arc<AtomicUsize>, reply: &'static str) -> Fake {
        Fake {
            info,
            calls,
            delay: Duration::ZERO,
            started: None,
            release_first: None,
            barrier: None,
            reply,
        }
    }

    #[tokio::test]
    async fn partial_failures_keep_every_result_without_retries_or_fallback() {
        let a = fake_info("local-a", 'a', 'a', 2);
        let b = fake_info("local-b", 'b', 'a', 2);
        let a_calls = Arc::new(AtomicUsize::new(0));
        let b_calls = Arc::new(AtomicUsize::new(0));
        let dispatcher = Dispatcher::new(
            vec![
                Arc::new(fake(a.clone(), a_calls.clone(), "ok")),
                Arc::new(fake(b.clone(), b_calls.clone(), "unknown")),
            ],
            2,
        )
        .unwrap();
        let missing = Target {
            name: "missing".into(),
            instance_id: None,
            snapshot_id: None,
        };
        let mut mismatch = request("mismatch", &a, 1000);
        mismatch.target.instance_id = Some("c".repeat(32));
        let calls = vec![
            request("first", &a, 1000),
            request("second", &b, 1000),
            Call {
                id: "absent".into(),
                target: missing,
                operation: Operation::ReadFile {
                    path: "file".into(),
                    offset: None,
                    limit: None,
                    line_byte_offset: None,
                },
                timeout_ms: 1000,
            },
            mismatch,
        ];
        let results = dispatcher.dispatch(calls).await.unwrap();
        assert_eq!(
            results.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["first", "second", "absent", "mismatch"]
        );
        assert!(matches!(results[0].outcome, Outcome::Completed { .. }));
        assert!(
            matches!(&results[1].outcome, Outcome::OutcomeUnknown {code} if code == "lost_after_dispatch")
        );
        assert!(
            matches!(&results[2].outcome, Outcome::NotDispatched {code} if code == "worker_not_attached")
        );
        assert!(
            matches!(&results[3].outcome, Outcome::NotDispatched {code} if code == "worker_identity_mismatch")
        );
        assert_eq!(a_calls.load(Ordering::SeqCst), 1);
        assert_eq!(b_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn independent_calls_really_run_in_parallel() {
        let info = fake_info("local-a", 'a', 'a', 2);
        let calls = Arc::new(AtomicUsize::new(0));
        let mut worker = fake(info.clone(), calls.clone(), "ok");
        worker.barrier = Some(Arc::new(Barrier::new(2)));
        let dispatcher = Dispatcher::new(vec![Arc::new(worker)], 2).unwrap();
        let results = dispatcher
            .dispatch(vec![
                request("one", &info, 1000),
                request("two", &info, 1000),
            ])
            .await
            .unwrap();
        assert!(results.iter().all(|result| result.outcome.is_success()));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn global_limit_applies_across_distinct_workers() {
        struct Counting {
            info: WorkerInfo,
            active: Arc<AtomicUsize>,
            peak: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl Worker for Counting {
            fn info(&self) -> WorkerInfo {
                self.info.clone()
            }
            async fn call(
                &self,
                _id: &str,
                _target: &Target,
                _operation: Operation,
            ) -> WorkerReply {
                let current = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(current, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                WorkerReply::Completed("ok".into())
            }
        }
        let a = fake_info("local-a", 'a', 'a', 2);
        let b = fake_info("local-b", 'b', 'a', 2);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let workers: Vec<Arc<dyn Worker>> = vec![
            Arc::new(Counting {
                info: a.clone(),
                active: active.clone(),
                peak: peak.clone(),
            }),
            Arc::new(Counting {
                info: b.clone(),
                active: active.clone(),
                peak: peak.clone(),
            }),
        ];
        let dispatcher = Dispatcher::new(workers, 1).unwrap();
        let results = dispatcher
            .dispatch(vec![
                request("one", &a, 1000),
                request("two", &b, 1000),
                request("three", &a, 1000),
                request("four", &b, 1000),
            ])
            .await
            .unwrap();
        assert!(results.iter().all(|result| result.outcome.is_success()));
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn worker_panic_is_unknown_and_does_not_erase_other_results() {
        let a = fake_info("local-a", 'a', 'a', 1);
        let b = fake_info("local-b", 'b', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher = Dispatcher::new(
            vec![
                Arc::new(fake(a.clone(), calls.clone(), "panic")),
                Arc::new(fake(b.clone(), calls.clone(), "ok")),
            ],
            2,
        )
        .unwrap();
        let results = dispatcher
            .dispatch(vec![
                request("first", &a, 1000),
                request("second", &b, 1000),
            ])
            .await
            .unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::OutcomeUnknown {code} if code == "worker_task_stopped")
        );
        assert!(results[1].outcome.is_success());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn timed_out_call_keeps_its_permits_until_the_worker_really_finishes() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut worker = fake(info.clone(), calls.clone(), "ok");
        worker.started = Some(started.clone());
        worker.release_first = Some(release.clone());
        let dispatcher = Arc::new(Dispatcher::new(vec![Arc::new(worker)], 1).unwrap());
        let first_dispatcher = dispatcher.clone();
        let first_info = info.clone();
        let first = tokio::spawn(async move {
            first_dispatcher
                .dispatch(vec![request("first", &first_info, 40)])
                .await
                .unwrap()
        });
        started.notified().await;
        let second = dispatcher
            .dispatch(vec![request("second", &info, 80)])
            .await
            .unwrap();
        let first = first.await.unwrap();
        assert!(
            matches!(&first[0].outcome, Outcome::OutcomeUnknown {code} if code == "deadline_after_dispatch")
        );
        assert!(
            matches!(&second[0].outcome, Outcome::NotDispatched {code} if code == "queue_deadline")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            dispatcher
                .dispatch(vec![request("first", &info, 1000)])
                .await,
            Err(WorkerError::Invalid(_))
        ));
        release.notify_one();
        let third = dispatcher
            .dispatch(vec![request("third", &info, 1000)])
            .await
            .unwrap();
        assert!(third[0].outcome.is_success());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn already_expired_call_does_not_reach_a_worker_with_free_slots() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        let expired = tokio::time::Instant::now() - Duration::from_millis(100);
        let outcome = dispatch_one(
            request("expired", &info, 1),
            dispatcher.workers.get("local-a").cloned(),
            dispatcher.permits.clone(),
            expired,
        )
        .await;
        tokio::task::yield_now().await;
        assert!(matches!(&outcome, Outcome::NotDispatched {code} if code == "queue_deadline"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_spawned_call_that_starts_after_its_deadline_does_not_invoke_the_worker() {
        use std::future::Future;
        use std::task::Context;

        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        let mut dispatch = Box::pin(dispatch_one(
            request("late", &info, 250),
            dispatcher.workers.get("local-a").cloned(),
            dispatcher.permits.clone(),
            deadline,
        ));
        let mut context = Context::from_waker(futures_util::task::noop_waker_ref());
        assert!(dispatch.as_mut().poll(&mut context).is_pending());
        // Advance the clock before the spawned task gets a chance to run.
        tokio::time::advance(Duration::from_millis(300)).await;
        let outcome = dispatch.await;
        // A timed-out spawned task retains the permit until it decides whether to call.
        let permit = dispatcher.permits.acquire().await.unwrap();
        drop(permit);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            outcome,
            Outcome::NotDispatched { .. } | Outcome::OutcomeUnknown { .. }
        ));
    }

    #[tokio::test]
    async fn dropping_a_dispatch_before_the_spawned_task_runs_does_not_start_the_worker() {
        use std::future::Future;
        use std::task::Context;

        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut dispatch = Box::pin(dispatch_one(
            request("cancelled", &info, 30_000),
            dispatcher.workers.get("local-a").cloned(),
            dispatcher.permits.clone(),
            deadline,
        ));
        let mut context = Context::from_waker(futures_util::task::noop_waker_ref());
        assert!(dispatch.as_mut().poll(&mut context).is_pending());
        drop(dispatch);
        // The spawned task holds this permit until it has observed the cancellation or finished.
        let permit = dispatcher.permits.acquire().await.unwrap();
        drop(permit);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cancelling_the_batch_does_not_free_a_still_running_worker_slot() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut worker = fake(info.clone(), calls.clone(), "ok");
        worker.started = Some(started.clone());
        worker.release_first = Some(release.clone());
        let dispatcher = Arc::new(Dispatcher::new(vec![Arc::new(worker)], 1).unwrap());
        let first_dispatcher = dispatcher.clone();
        let first_info = info.clone();
        let first = tokio::spawn(async move {
            first_dispatcher
                .dispatch(vec![request("first", &first_info, 1000)])
                .await
        });
        started.notified().await;
        first.abort();
        assert!(matches!(
            dispatcher
                .dispatch(vec![request("first", &info, 1000)])
                .await,
            Err(WorkerError::Invalid(_))
        ));
        let second = dispatcher
            .dispatch(vec![request("second", &info, 60)])
            .await
            .unwrap();
        assert!(
            matches!(&second[0].outcome, Outcome::NotDispatched {code} if code == "queue_deadline")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        release.notify_one();
        let third = dispatcher
            .dispatch(vec![request("third", &info, 1000)])
            .await
            .unwrap();
        assert!(third[0].outcome.is_success());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn cancelling_the_batch_does_not_start_calls_that_were_still_queued() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut worker = fake(info.clone(), calls.clone(), "ok");
        worker.started = Some(started.clone());
        worker.release_first = Some(release.clone());
        let dispatcher = Arc::new(Dispatcher::new(vec![Arc::new(worker)], 1).unwrap());
        let batch_dispatcher = dispatcher.clone();
        let batch_info = info.clone();
        let batch = tokio::spawn(async move {
            batch_dispatcher
                .dispatch(vec![
                    request("first", &batch_info, 1000),
                    request("queued", &batch_info, 1000),
                ])
                .await
        });
        started.notified().await;
        batch.abort();
        assert!(batch.await.unwrap_err().is_cancelled());
        release.notify_one();
        assert!(
            tokio::time::timeout(Duration::from_millis(250), started.notified())
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn invalid_batch_is_rejected_before_any_worker_call() {
        let info = fake_info("local-a", 'a', 'a', 2);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 2).unwrap();
        let duplicated = vec![request("same", &info, 1000), request("same", &info, 1000)];
        assert!(matches!(
            dispatcher.dispatch(duplicated).await,
            Err(WorkerError::Invalid(_))
        ));
        let mut traversal = request("bad", &info, 1000);
        traversal.operation = Operation::ReadFile {
            path: "../private".into(),
            offset: None,
            limit: None,
            line_byte_offset: None,
        };
        assert!(matches!(
            dispatcher.dispatch(vec![traversal]).await,
            Err(WorkerError::Invalid(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let valid = dispatcher
            .dispatch(vec![request("same", &info, 1000)])
            .await
            .unwrap();
        assert!(valid[0].outcome.is_success());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn credential_like_duplicate_ids_are_rejected_before_id_indexing() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        let fake_token = format!("ghp_{}", "a".repeat(36));
        let batch = vec![
            request(&fake_token, &info, 1000),
            request(&fake_token, &info, 1000),
        ];
        assert!(matches!(
            dispatcher.dispatch(batch).await,
            Err(WorkerError::Invalid(
                "batch is too large or contains credential-like text"
            ))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn used_call_ids_cannot_be_issued_again_after_an_unknown_outcome() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher = Dispatcher::new(
            vec![Arc::new(fake(info.clone(), calls.clone(), "unknown"))],
            1,
        )
        .unwrap();
        let first = dispatcher
            .dispatch(vec![request("first", &info, 1000)])
            .await
            .unwrap();
        assert!(matches!(first[0].outcome, Outcome::OutcomeUnknown { .. }));
        let mixed = vec![request("new", &info, 1000), request("first", &info, 1000)];
        assert!(matches!(
            dispatcher.dispatch(mixed).await,
            Err(WorkerError::Invalid(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let fresh = dispatcher
            .dispatch(vec![request("new", &info, 1000)])
            .await
            .unwrap();
        assert!(matches!(fresh[0].outcome, Outcome::OutcomeUnknown { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn concurrent_batches_cannot_both_reserve_the_same_call_id() {
        let info = fake_info("local-a", 'a', 'a', 2);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 2).unwrap();
        let (first, second) = tokio::join!(
            dispatcher.dispatch(vec![request("same", &info, 1000)]),
            dispatcher.dispatch(vec![request("same", &info, 1000)])
        );
        assert_ne!(first.is_ok(), second.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn full_call_id_registry_fails_before_dispatch() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        {
            let mut used = dispatcher.used_call_ids.lock().unwrap();
            used.extend((0..MAX_RETAINED_CALL_IDS).map(|number| format!("id-{number}")));
        }
        assert!(matches!(
            dispatcher.dispatch(vec![request("new", &info, 1000)]).await,
            Err(WorkerError::Invalid(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn outputs_are_redacted_bounded_and_keep_known_failure_status() {
        let a = fake_info("local-a", 'a', 'a', 1);
        let b = fake_info("local-b", 'b', 'a', 1);
        let c = fake_info("local-c", 'c', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher = Dispatcher::new(
            vec![
                Arc::new(fake(a.clone(), calls.clone(), "secret")),
                Arc::new(fake(b.clone(), calls.clone(), "long")),
                Arc::new(fake(c.clone(), calls.clone(), "failure")),
            ],
            3,
        )
        .unwrap();
        let results = dispatcher
            .dispatch(vec![
                request("secret", &a, 1000),
                request("long", &b, 1000),
                request("failure", &c, 1000),
            ])
            .await
            .unwrap();
        match &results[0].outcome {
            Outcome::Completed { output, .. } => {
                assert!(!output.contains("abcdefghijklmnopqrstuvwx"))
            }
            _ => panic!("expected success"),
        }
        match &results[1].outcome {
            Outcome::Completed {
                output,
                truncated,
                omitted_bytes,
            } => {
                assert!(*truncated);
                assert!(*omitted_bytes > 0);
                assert!(output.len() <= MAX_OUTPUT_BYTES);
            }
            _ => panic!("expected success"),
        }
        assert!(matches!(&results[2].outcome, Outcome::Failed {code,..} if code == "tool_failed"));
    }

    #[tokio::test]
    async fn oversized_raw_outputs_are_not_returned() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls, "oversized"))], 1).unwrap();
        let results = dispatcher
            .dispatch(vec![request("large", &info, 1000)])
            .await
            .unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::Failed {code, output:None, ..} if code == "worker_output_limit")
        );
    }

    #[tokio::test]
    async fn capability_and_snapshot_mismatches_never_reach_the_worker() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        let mut mismatch = request("snapshot", &info, 1000);
        mismatch.target.snapshot_id = Some("b".repeat(64));
        let mut denied = request("capability", &info, 1000);
        denied.operation = Operation::ListFiles { path: ".".into() };
        let results = dispatcher.dispatch(vec![mismatch, denied]).await.unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::NotDispatched {code} if code == "worker_identity_mismatch")
        );
        assert!(
            matches!(&results[1].outcome, Outcome::NotDispatched {code} if code == "capability_denied")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn find_files_requires_worker_capability_before_dispatch() {
        let info = fake_info("local-a", 'a', 'a', 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        let mut find = request("find", &info, 1000);
        find.operation = serde_json::from_value(json!({
            "type":"find_files", "glob":"*.rs"
        }))
        .unwrap();
        let results = dispatcher.dispatch(vec![find]).await.unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::NotDispatched {code} if code == "capability_denied")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn ranked_find_requires_its_own_worker_capability() {
        let mut info = fake_info("local-a", 'a', 'a', 1);
        info.capabilities = vec![Capability::FindFiles];
        let calls = Arc::new(AtomicUsize::new(0));
        let dispatcher =
            Dispatcher::new(vec![Arc::new(fake(info.clone(), calls.clone(), "ok"))], 1).unwrap();
        let mut ranked = request("ranked", &info, 1000);
        ranked.operation = serde_json::from_value(json!({
            "type":"find_files", "glob":"*.rs", "query":"main"
        }))
        .unwrap();
        let results = dispatcher.dispatch(vec![ranked]).await.unwrap();
        assert!(matches!(
            &results[0].outcome,
            Outcome::NotDispatched { code } if code == "capability_denied"
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn local_worker_itself_refuses_unadvertised_capabilities() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
        let mut worker = LocalWorker::attach("local-a", &root, temp.path(), None).unwrap();
        worker.info.capabilities = vec![Capability::ReadFile];
        let target = Target::from(&worker.info());
        let operation: Operation = serde_json::from_value(json!({
            "type":"find_files", "glob":"*.rs"
        }))
        .unwrap();
        assert!(matches!(
            worker.call("find", &target, operation).await,
            WorkerReply::NotDispatched("capability_denied")
        ));
        worker.info.capabilities = vec![Capability::FindFiles];
        let ranked: Operation = serde_json::from_value(json!({
            "type":"find_files", "glob":"*.rs", "query":"main"
        }))
        .unwrap();
        assert!(matches!(
            worker.call("ranked", &target, ranked).await,
            WorkerReply::NotDispatched("capability_denied")
        ));
    }

    #[test]
    fn find_files_rejects_unsafe_or_out_of_range_arguments() {
        for input in [
            json!({"type":"find_files", "glob":""}),
            json!({"type":"find_files", "glob":"../*.rs"}),
            json!({"type":"find_files", "glob":"/*.rs"}),
            json!({"type":"find_files", "glob":"bad\nname"}),
            json!({"type":"find_files", "glob":"x".repeat(1025)}),
            json!({"type":"find_files", "glob":"*.rs", "path":"../outside"}),
            json!({"type":"find_files", "glob":"*.rs", "limit":0}),
            json!({"type":"find_files", "glob":"*.rs", "limit":1001}),
            json!({"type":"find_files", "glob":"*.rs", "query":""}),
            json!({"type":"find_files", "glob":"*.rs", "query":"   "}),
            json!({"type":"find_files", "glob":"*.rs", "query":"bad\nquery"}),
            json!({"type":"find_files", "glob":"*.rs", "query":"é".repeat(65)}),
        ] {
            let operation: Operation = serde_json::from_value(input).unwrap();
            assert!(!operation.valid());
        }
        assert!(serde_json::from_value::<Operation>(json!({"type":"find_files"})).is_err());
        assert!(
            serde_json::from_value::<Operation>(
                json!({"type":"find_files", "glob":"*.rs", "query":null})
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<Operation>(
                json!({"type":"find_files", "glob":"*.rs", "extra":true})
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn version_two_refuses_ranked_find_before_snapshot_creation() {
        let temp = tempfile::tempdir().unwrap();
        let batch: BatchFile = serde_json::from_value(json!({
            "format": BATCH_FORMAT_V2,
            "calls": [{"id":"find", "worker":"local-a", "operation":{
                "type":"find_files", "glob":"*.rs", "query":"main"
            }}]
        }))
        .unwrap();
        let result = run_local(
            &temp.path().join("missing-project"),
            temp.path(),
            None,
            batch,
            1,
        )
        .await;
        assert!(matches!(
            result,
            Err(WorkerError::Invalid(
                "fuzzy file queries require worker batch v3"
            ))
        ));
    }

    #[tokio::test]
    async fn ranked_find_rejects_credential_like_queries_before_snapshot_creation() {
        let temp = tempfile::tempdir().unwrap();
        let fake_token = format!("ghp_{}", "a".repeat(36));
        let batch: BatchFile = serde_json::from_value(json!({
            "format": BATCH_FORMAT_V3,
            "calls": [{"id":"find", "worker":"local-a", "operation":{
                "type":"find_files", "glob":"*.rs", "query":fake_token
            }}]
        }))
        .unwrap();
        let result = run_local(
            &temp.path().join("missing-project"),
            temp.path(),
            None,
            batch,
            1,
        )
        .await;
        assert!(matches!(
            result,
            Err(WorkerError::Invalid(
                "batch is too large or contains credential-like text"
            ))
        ));
    }

    #[test]
    fn long_line_continuation_requires_one_explicit_line() {
        for input in [
            json!({"type":"read_file", "path":"x", "line_byte_offset":100}),
            json!({"type":"read_file", "path":"x", "offset":1, "line_byte_offset":100}),
            json!({"type":"read_file", "path":"x", "offset":1, "limit":2, "line_byte_offset":100}),
            json!({"type":"read_file", "path":"x", "offset":1, "limit":1, "line_byte_offset":8_388_609}),
        ] {
            let operation: Operation = serde_json::from_value(input).unwrap();
            assert!(!operation.valid());
        }
    }

    #[tokio::test]
    async fn version_one_refuses_new_operations_before_snapshot_creation() {
        let temp = tempfile::tempdir().unwrap();
        let batch: BatchFile = serde_json::from_value(json!({
            "format": BATCH_FORMAT,
            "calls": [{"id":"find", "worker":"local-a", "operation":{
                "type":"find_files", "glob":"*.rs"
            }}]
        }))
        .unwrap();
        let result = run_local(
            &temp.path().join("missing-project"),
            temp.path(),
            None,
            batch,
            1,
        )
        .await;
        assert!(matches!(
            result,
            Err(WorkerError::Invalid("find_files requires worker batch v2"))
        ));

        let read: BatchFile = serde_json::from_value(json!({
            "format": BATCH_FORMAT,
            "calls": [{"id":"read", "worker":"local-a", "operation":{
                "type":"read_file", "path":"long.txt", "offset":1, "limit":1,
                "line_byte_offset":2000
            }}]
        }))
        .unwrap();
        let result = run_local(
            &temp.path().join("missing-project"),
            temp.path(),
            None,
            read,
            1,
        )
        .await;
        assert!(matches!(
            result,
            Err(WorkerError::Invalid(
                "line_byte_offset requires worker batch v2"
            ))
        ));
    }

    #[tokio::test]
    async fn a_worker_whose_identity_changes_is_not_dispatched() {
        struct Changing {
            info: std::sync::Mutex<WorkerInfo>,
            calls: AtomicUsize,
        }
        #[async_trait]
        impl Worker for Changing {
            fn info(&self) -> WorkerInfo {
                self.info.lock().unwrap().clone()
            }
            async fn call(
                &self,
                _id: &str,
                _target: &Target,
                _operation: Operation,
            ) -> WorkerReply {
                self.calls.fetch_add(1, Ordering::SeqCst);
                WorkerReply::Completed("should not run".into())
            }
        }
        let info = fake_info("local-a", 'a', 'a', 1);
        let worker = Arc::new(Changing {
            info: std::sync::Mutex::new(info.clone()),
            calls: AtomicUsize::new(0),
        });
        let dispatcher = Dispatcher::new(vec![worker.clone()], 1).unwrap();
        worker.info.lock().unwrap().instance_id = "b".repeat(32);
        let results = dispatcher
            .dispatch(vec![request("read", &info, 1000)])
            .await
            .unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::NotDispatched {code} if code == "worker_identity_changed")
        );
        assert_eq!(worker.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn real_local_workers_read_identical_filtered_snapshots_and_report_refusals() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("notes.txt"), "hello snapshot\n").unwrap();
        std::fs::write(project.join(".env"), "API_TOKEN=abcdefghijklmnopqrstuvwx\n").unwrap();
        std::fs::write(project.join("large.txt"), "x".repeat(300_000)).unwrap();
        let file: BatchFile = serde_json::from_value(json!({"format":BATCH_FORMAT,"calls":[
            {"id":"read","worker":"local-a","operation":{"type":"read_file","path":"notes.txt"}},
            {"id":"find","worker":"local-b","operation":{"type":"search_code","pattern":"hello","literal":true}},
            {"id":"secret","worker":"local-a","operation":{"type":"read_file","path":".env"}},
            {"id":"absent","worker":"not-attached","operation":{"type":"list_files"}},
            {"id":"large","worker":"local-b","operation":{"type":"read_file","path":"large.txt"}}
        ]})).unwrap();
        let report = run_local(&project, temp.path(), None, file, 2)
            .await
            .unwrap();
        assert_eq!(report.workers.len(), 2);
        assert_eq!(report.workers[0].snapshot_id, report.workers[1].snapshot_id);
        assert_ne!(report.workers[0].instance_id, report.workers[1].instance_id);
        assert!(report.snapshot.protected_or_secret >= 1);
        assert!(report.snapshot.unsupported >= 1);
        assert!(
            matches!(&report.results[0].outcome, Outcome::Completed {output,..} if output.contains("hello snapshot"))
        );
        assert!(
            matches!(&report.results[1].outcome, Outcome::Completed {output,..} if output.contains("notes.txt"))
        );
        assert!(matches!(
            report.results[2].outcome,
            Outcome::NotDispatched { .. }
        ));
        assert!(
            matches!(&report.results[3].outcome, Outcome::NotDispatched {code} if code == "worker_not_attached")
        );
        assert!(!report.results[4].outcome.is_success());
        assert_eq!(
            std::fs::read_to_string(project.join("notes.txt")).unwrap(),
            "hello snapshot\n"
        );
    }

    #[tokio::test]
    async fn a_snapshot_changed_after_attachment_is_not_read() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("file"), "before").unwrap();
        let worker = LocalWorker::attach("local-a", &root, temp.path(), None).unwrap();
        let info = worker.info();
        let dispatcher = Dispatcher::new(vec![Arc::new(worker)], 1).unwrap();
        std::fs::write(root.join("file"), "after").unwrap();
        let results = dispatcher
            .dispatch(vec![request("read", &info, 1000)])
            .await
            .unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::NotDispatched {code} if code == "snapshot_changed")
        );
    }

    #[tokio::test]
    async fn adding_an_empty_directory_changes_the_snapshot_identity() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("file"), "before").unwrap();
        let worker = LocalWorker::attach("local-a", &root, temp.path(), None).unwrap();
        let info = worker.info();
        let dispatcher = Dispatcher::new(vec![Arc::new(worker)], 1).unwrap();
        std::fs::create_dir(root.join("new-directory")).unwrap();
        let results = dispatcher
            .dispatch(vec![request("read", &info, 1000)])
            .await
            .unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::NotDispatched {code} if code == "snapshot_changed")
        );
    }

    #[cfg(unix)]
    #[test]
    fn worker_snapshot_identity_stays_stable_for_regular_files() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(root.join("dir")).unwrap();
        std::fs::set_permissions(root.join("dir"), std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::write(root.join("dir/file.txt"), "hello\n").unwrap();
        std::fs::set_permissions(
            root.join("dir/file.txt"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        let worker = LocalWorker::attach("local-a", &root, temp.path(), None).unwrap();
        assert_eq!(
            worker.info().snapshot_id,
            "be8c1062485811456af52043aca9316fd07298b38b5f29b8d4d75fc4b6c6bc6e"
        );
    }

    #[cfg(unix)]
    #[test]
    fn worker_fingerprint_refuses_hardlinked_external_data() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        std::fs::create_dir(&root).unwrap();
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, "EXTERNAL_FINGERPRINT_SENTINEL").unwrap();
        std::fs::hard_link(&outside, root.join("file.txt")).unwrap();
        assert!(matches!(
            LocalWorker::attach("local-a", &root, temp.path(), None),
            Err(WorkerError::Snapshot(_))
        ));
        assert_eq!(
            std::fs::read_to_string(outside).unwrap(),
            "EXTERNAL_FINGERPRINT_SENTINEL"
        );
    }

    #[cfg(unix)]
    #[test]
    fn fingerprint_directory_open_refuses_a_link_swapped_after_observation() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let child = root.join("dir");
        std::fs::create_dir(&child).unwrap();
        let root_file = recode_ffi::open_directory(&root).unwrap();
        assert!(std::fs::symlink_metadata(&child).unwrap().is_dir());
        std::fs::remove_dir(&child).unwrap();
        symlink(&outside, &child).unwrap();
        assert!(open_directory_beneath(&root_file, Path::new("dir")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn fingerprint_root_identity_detects_mode_changes_and_replacement() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let opened = recode_ffi::open_directory(&root).unwrap();
        let metadata = opened.metadata().unwrap();
        assert!(root_still_matches(&root, &metadata));
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert!(!root_still_matches(&root, &metadata));
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(root_still_matches(&root, &metadata));
        std::fs::rename(&root, temp.path().join("moved")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!root_still_matches(&root, &metadata));
    }

    #[tokio::test]
    async fn replacing_the_snapshot_root_with_a_symlink_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("snapshot");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("file"), "before").unwrap();
        let worker = LocalWorker::attach("local-a", &root, temp.path(), None).unwrap();
        let info = worker.info();
        let dispatcher = Dispatcher::new(vec![Arc::new(worker)], 1).unwrap();
        let moved = temp.path().join("moved");
        std::fs::rename(&root, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &root).unwrap();
        let results = dispatcher
            .dispatch(vec![request("read", &info, 1000)])
            .await
            .unwrap();
        assert!(
            matches!(&results[0].outcome, Outcome::NotDispatched {code} if code == "snapshot_unavailable")
        );
    }
}
