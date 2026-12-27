//! What a batch may ask, and the workers that read a copy of the project.

use super::*;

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
        async fn call(&self, _id: &str, _target: &Target, _operation: Operation) -> WorkerReply {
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
