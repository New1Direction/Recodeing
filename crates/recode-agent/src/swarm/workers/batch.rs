//! A batch of calls from a file, run by two workers on this computer.

use super::*;

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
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
