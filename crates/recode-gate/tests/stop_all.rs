//! Every program that was started is stopped at the end, and none starts after that. A file of its own with one test,
//! because it is the end for the whole process.
#![cfg(unix)]

use recode_gate::programs::{self, GRACE, Program};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;

fn shell(folder: &Path, line: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", line]).current_dir(folder);
    command
}

#[tokio::test]
async fn nothing_that_was_started_outlives_the_end() {
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path();
    let start = |line: &str| Program::start(&mut shell(place, line), Stdio::null()).unwrap();
    // One is waited for, and another is only held.
    let mut waited = start("touch one; sh -c 'sleep 2; touch late'; :");
    let waited = tokio::spawn(async move { waited.wait().await });
    let _held = start("touch two; sh -c 'sleep 2; touch late'; :");
    // This one ends when it is asked, and what it had started does not listen.
    let mut deaf = start("(trap '' TERM; touch three; sleep 6; touch deaf-went-on) & wait");
    let deaf = tokio::spawn(async move { deaf.wait().await });
    // Whoever waits for this one has another step.
    let own = place.to_owned();
    let steps = tokio::spawn(async move {
        let mut first = shell(&own, "touch four; sleep 30");
        let first = programs::output_within(&mut first, GRACE * 9).await;
        assert!(!first.unwrap().status.success());
        programs::output_within(&mut shell(&own, "touch second-step"), GRACE).await
    });
    let begun = ["one", "two", "three", "four"].map(|name| place.join(name));
    while !begun.iter().all(|file| file.exists()) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let from = Instant::now();
    programs::stop_all().await;
    assert!(from.elapsed() < GRACE + Duration::from_secs(1));
    assert!(!waited.await.unwrap().unwrap().success());
    assert!(!deaf.await.unwrap().unwrap().success());
    let refused = steps.await.unwrap().unwrap_err().to_string();
    assert!(refused.contains("Recodeing is ending"), "{refused}");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    for name in ["late", "deaf-went-on", "second-step"] {
        assert!(!place.join(name).exists(), "{name}");
    }
}
