//! The dispatcher with workers that answer, fail, stop or are late as a test wants it.

use super::dispatcher::dispatch_one;
use super::*;
use crate::swarm::worker_fingerprint::{open_directory_beneath, root_still_matches};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{Barrier, Notify};

mod local;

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
        async fn call(&self, _id: &str, _target: &Target, _operation: Operation) -> WorkerReply {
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
