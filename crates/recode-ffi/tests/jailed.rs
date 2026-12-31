//! What a jailed command left running, in a session of its own.
#![cfg(unix)]

use recode_ffi::{NativeError, ProcessOptions, end_jailed, jailed, probe_jail, run, wrap_jail};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The launcher of the native suite: the harness of these tests knows no `__jail`.
fn launcher(dir: &Path) -> PathBuf {
    let made = std::process::Command::new("make")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../native"))
        .args([
            format!("BUILD={}", dir.display()),
            format!("{}/test_jail", dir.display()),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    dir.join("test_jail")
}

#[test]
fn what_a_command_left_in_its_jail_is_found_and_ended() {
    if !probe_jail().is_ok_and(|can| can.fs_confine) {
        return;
    }
    let tools = tempfile::tempdir().unwrap();
    let launcher = launcher(tools.path());
    let (project, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // The system's own programs are in jails too. Whoever is found before there is one of ours is
    // a stranger, and must not come near what follows.
    assert_eq!(jailed(project.path()).unwrap(), 0);

    let leaves = [launcher.clone().into(), "__helper".into(), "leave".into()];
    let done = run(&ProcessOptions {
        argv: wrap_jail(&launcher, project.path(), &leaves).unwrap(),
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        cwd: project.path().into(),
        timeout_ms: 20_000,
    })
    .unwrap();
    let left: i32 = done.stdout.trim().parse().unwrap();
    assert!(left > 1, "{done:?}");

    assert_eq!(jailed(project.path()).unwrap(), 1);
    assert_eq!(jailed(other.path()).unwrap(), 0);
    assert_eq!(end_jailed(project.path(), true).unwrap(), 1);
    for _ in 0..500 {
        if jailed(project.path()).unwrap() == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{left} is still running");
}

#[test]
fn a_folder_that_is_not_there_has_no_jail_to_ask_about() {
    let gone = tempfile::tempdir().unwrap().path().join("gone");
    assert!(matches!(
        jailed(&gone),
        Err(NativeError::Native { status: -1, .. })
    ));
    assert!(matches!(
        end_jailed(&gone, false),
        Err(NativeError::Native { status: -1, .. })
    ));
}
