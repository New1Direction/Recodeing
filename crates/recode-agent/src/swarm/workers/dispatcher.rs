//! Hands calls to workers: who gets which, how many at once, and what is known of a call that did not answer.

use super::*;

#[derive(Clone)]
pub(super) struct Registered {
    info: WorkerInfo,
    worker: Arc<dyn Worker>,
    permits: Arc<Semaphore>,
}

/// Fixed registry: this version does not attach, reconnect or replace workers dynamically.
pub struct Dispatcher {
    pub(super) workers: BTreeMap<String, Registered>,
    pub(super) permits: Arc<Semaphore>,
    pub(super) used_call_ids: Mutex<HashSet<String>>,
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

pub(super) fn validate_calls(calls: &[Call]) -> Result<(), WorkerError> {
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

pub(super) async fn dispatch_one(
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
