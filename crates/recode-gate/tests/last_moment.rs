//! An end that cannot wait: what runs is asked, has a moment, and is killed. A file of its own with one test, because it
//! is the end for the whole process.
#![cfg(unix)]

use recode_gate::programs::{self, Program};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;

const MOMENT: Duration = Duration::from_secs(1);

#[tokio::test]
async fn what_listens_puts_its_things_in_order_and_the_rest_is_killed() {
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path();
    let start = |line: &str| {
        let mut command = Command::new("sh");
        command.args(["-c", line]).current_dir(place);
        Program::start(&mut command, Stdio::null()).unwrap()
    };
    let _listens =
        start("trap 'touch in-order; exit' TERM; touch one; while :; do sleep 0.05; done");
    let _deaf = start("trap '' TERM; touch two; sleep 4; touch late");
    let is_there = |name: &str| Path::new(place).join(name).exists();
    while !(is_there("one") && is_there("two")) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let from = Instant::now();
    std::thread::spawn(|| programs::stop_all_in(MOMENT))
        .join()
        .unwrap();
    let took = from.elapsed();
    assert!(took >= MOMENT && took < MOMENT * 2, "{took:?}");
    assert!(is_there("in-order"));
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert!(!is_there("late"));
}
