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
