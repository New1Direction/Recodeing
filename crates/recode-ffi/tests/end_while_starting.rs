//! A program that is being started when this one ends is stopped too. A file of its own with one test, because it is the
//! end for the whole process.
#![cfg(unix)]

use recode_ffi::groups;
use std::os::unix::process::CommandExt as _;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn a_program_that_is_being_started_is_waited_for_and_stopped() {
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path().to_owned();
    let (says_begun, begun) = mpsc::channel();
    let (go_on, may_go_on) = mpsc::channel::<()>();
    let starting = std::thread::spawn(move || {
        let start = || {
            says_begun.send(()).unwrap();
            may_go_on.recv().unwrap();
            let mut command = Command::new("sh");
            command
                .args(["-c", "sleep 1; touch late"])
                .current_dir(place);
            command.process_group(0).spawn()
        };
        groups::start(start, |child| Some(child.id())).map(|_| ())
    });
    begun.recv().unwrap();

    groups::end();
    // Whoever ends this program goes when nothing is there, and nobody would stop what comes after that.
    assert!(groups::is_any_there());
    go_on.send(()).unwrap();
    assert!(starting.join().unwrap().is_err());

    let until = Instant::now() + Duration::from_secs(5);
    while groups::is_any_there() {
        assert!(Instant::now() < until, "it was not stopped");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!folder.path().join("late").exists());
}
