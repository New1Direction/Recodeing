//! A command that runs when this program ends is stopped, and none starts after that. A file of its own with one test,
//! because it is the end for the whole process.
#![cfg(unix)]

use recode_ffi::groups::{self, Signal};
use recode_ffi::{NativeError, ProcessOptions, run};
use std::path::Path;
use std::time::{Duration, Instant};

fn shell(folder: &Path, line: &str) -> ProcessOptions {
    ProcessOptions {
        argv: ["/bin/sh", "-c", line].map(Into::into).to_vec(),
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        cwd: folder.to_path_buf(),
        timeout_ms: 60_000,
    }
}

#[test]
fn a_command_does_not_outlive_the_program() {
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path();
    let begin = |line: &str| {
        let options = shell(place, line);
        std::thread::spawn(move || run(&options))
    };
    let listens = begin("touch one; sleep 30");
    let deaf = begin("trap '' TERM; touch two; sleep 5; touch late");
    let until = Instant::now() + Duration::from_secs(20);
    while !["one", "two"].iter().all(|name| place.join(name).exists()) {
        assert!(Instant::now() < until, "they did not begin");
        std::thread::sleep(Duration::from_millis(20));
    }

    groups::signal_all(Signal::Ask);
    let ended = listens.join().unwrap().unwrap();
    assert!(ended.signal.is_some(), "{ended:?}");
    groups::end();
    let ended = deaf.join().unwrap().unwrap();
    assert!(ended.cancelled, "{ended:?}");
    std::thread::sleep(Duration::from_secs(5));
    assert!(!place.join("late").exists());

    let refused = run(&shell(place, "touch three"));
    assert!(matches!(refused, Err(NativeError::CancelledBeforeStart)));
    assert!(!place.join("three").exists());
}
