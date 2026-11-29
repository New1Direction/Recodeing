#![cfg(unix)]

use recode_ffi::{ProcessOptions, run};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

fn options(dir: &std::path::Path, script: &str) -> ProcessOptions {
    ProcessOptions {
        argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
        env: vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("VISIBLE".into(), "yes".into()),
        ],
        cwd: dir.into(),
        timeout_ms: 2_000,
    }
}

#[test]
fn process_captures_separate_streams_exit_and_explicit_environment() {
    let dir = tempfile::tempdir().unwrap();
    let result = run(&options(
        dir.path(),
        "printf '%s' \"$VISIBLE\"; printf err >&2; exit 7",
    ))
    .unwrap();
    assert_eq!(result.stdout, "yes");
    assert_eq!(result.stderr, "err");
    assert_eq!(result.exit_code, Some(7));
    assert!(!result.timed_out);
}

#[test]
fn process_timeout_stops_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path(), "sleep 10");
    opts.timeout_ms = 100;
    let result = run(&opts).unwrap();
    assert!(result.timed_out);
}

#[test]
fn cancelling_a_started_process_stops_its_group_without_repeating_it() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let opts = options(
        dir.path(),
        "printf started > started; sleep 10; printf finished > finished",
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let worker = std::thread::spawn(move || {
        recode_ffi::run_cancellable(&opts, &|| worker_cancel.load(Ordering::SeqCst))
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.path().join("started").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(dir.path().join("started").exists());
    cancel.store(true, Ordering::SeqCst);
    let result = worker.join().unwrap().unwrap();
    assert!(result.cancelled);
    assert!(!dir.path().join("finished").exists());
}

#[test]
fn cancellation_before_spawn_does_not_run_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let opts = options(dir.path(), "printf started > started");
    let result = recode_ffi::run_cancellable(&opts, &|| true);
    assert!(matches!(
        result,
        Err(recode_ffi::NativeError::CancelledBeforeStart)
    ));
    assert!(!dir.path().join("started").exists());
}

#[test]
fn process_rejects_embedded_nuls_before_spawning() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path(), "ignored");
    opts.argv[2] = OsString::from_vec(b"echo\0ignored".to_vec());
    assert!(run(&opts).is_err());
}

#[test]
fn a_native_launch_failure_does_not_claim_the_command_definitely_never_started() {
    use recode_ffi::NativeError;

    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path(), "exit 0");
    opts.cwd = dir.path().join("missing-directory");
    match run(&opts) {
        Err(NativeError::OutcomeUnknown { .. }) => {}
        Ok(result) if result.spawn_errno.is_some() => {}
        other => panic!("unexpected launch outcome: {other:?}"),
    }
}

#[test]
fn jail_wrapper_rejects_a_protected_path_with_an_embedded_nul() {
    use recode_ffi::{NativeError, wrap_jail_with_protected};
    use std::path::{Path, PathBuf};

    let dir = tempfile::tempdir().unwrap();
    let protected = PathBuf::from(OsString::from_vec(b"bad\0path".to_vec()));
    let args = vec![
        OsString::from("/bin/sh"),
        OsString::from("-c"),
        OsString::from("true"),
    ];
    let result = wrap_jail_with_protected(Path::new("/bin/sh"), dir.path(), &[protected], &args);
    assert!(matches!(
        result,
        Err(NativeError::Invalid("protected path"))
    ));
}
#[test]
fn sandbox_probe_returns_host_capabilities() {
    let caps = recode_ffi::probe_jail().unwrap();
    assert!(!caps.mechanism.is_empty());
    assert!(!caps.detail.is_empty());
}

#[test]
fn native_errors_expose_stable_codes() {
    use recode_core::Coded;
    let error = recode_ffi::NativeError::Invalid("arguments");
    assert_eq!(error.code(), "native_invalid_argument");
    let unknown = recode_ffi::NativeError::OutcomeUnknown {
        source: Box::new(error),
    };
    assert_eq!(unknown.code(), "outcome_unknown");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn file_metadata_queries_detect_clean_and_marked_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.txt");
    std::fs::write(&path, "hello").unwrap();
    let file = std::fs::File::open(&path).unwrap();
    assert!(!recode_ffi::file_has_visible_xattrs(&file).unwrap());
    assert!(!recode_ffi::file_has_acls(&file).unwrap());

    #[cfg(target_os = "macos")]
    {
        let xattr_status = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "user.recode_test", "value"])
            .arg(&path)
            .status()
            .unwrap();
        if xattr_status.success() {
            assert!(recode_ffi::file_has_visible_xattrs(&file).unwrap());
        }

        let acl_path = dir.path().join("acl.txt");
        std::fs::write(&acl_path, "acl").unwrap();
        let acl_file = std::fs::File::open(&acl_path).unwrap();
        assert!(!recode_ffi::file_has_acls(&acl_file).unwrap());
        let chmod_status = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone deny write"])
            .arg(&acl_path)
            .status()
            .unwrap();
        if chmod_status.success() {
            assert!(recode_ffi::file_has_acls(&acl_file).unwrap());
        }
    }
}
