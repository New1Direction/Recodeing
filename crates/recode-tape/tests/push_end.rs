//! A push is stopped when the program that sends it ends. A file of its own with one test, because the end reaches every
//! program of the process.
#![cfg(unix)]

use recode_core::Coded;
use recode_ffi::groups::{self, Signal};
use recode_tape::outgoing;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn git(folder: &Path, arguments: &[&str]) {
    let mut command = Command::new("git");
    command.current_dir(folder).args(arguments);
    for role in ["AUTHOR", "COMMITTER"] {
        command.env(format!("GIT_{role}_NAME"), "t");
        command.env(format!("GIT_{role}_EMAIL"), "t@example.invalid");
    }
    let output = command.output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {arguments:?}: {said}");
}

#[test]
fn a_push_does_not_outlive_the_program() {
    let top = tempfile::tempdir().unwrap();
    let [work, there] = ["work", "there.git"].map(|name| top.path().join(name));
    git(top.path(), &["init", "-q", "--bare", "there.git"]);
    git(top.path(), &["init", "-q", "work"]);
    git(
        &work,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        ],
    );
    let marks = ["begun", "late"].map(|name| top.path().join(name));
    let hook = work.join(".git/hooks/pre-push");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let lines = format!(
        "#!/bin/sh\ntouch '{}'\nsh -c 'sleep 4; touch \"{}\"'\n",
        marks[0].display(),
        marks[1].display()
    );
    std::fs::write(&hook, lines).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let checked = outgoing::check(&work, "HEAD", there.to_str().unwrap()).unwrap();
    let push = std::thread::spawn(move || checked.send_within(Duration::from_secs(60)));
    let until = Instant::now() + Duration::from_secs(20);
    while !marks[0].exists() {
        assert!(Instant::now() < until, "the push did not begin");
        std::thread::sleep(Duration::from_millis(20));
    }
    let from = Instant::now();
    groups::signal_all(Signal::Ask);
    let error = push.join().unwrap().unwrap_err();
    assert!(from.elapsed() < Duration::from_secs(3), "{error}");
    assert_eq!(error.code(), "git_push_unknown");
    std::thread::sleep(Duration::from_secs(5));
    assert!(!marks[1].exists(), "the hook went on");
}
