//! Walk Away races through the real dashboard: two stand-in agent programs change a project, and the
//! project's own tests decide between them.
#![cfg(unix)]

#[path = "common/walkaway.rs"]
mod walkaway;

use serde_json::{Value, json};
use std::path::Path;
use walkaway::Race;

/// Whether what these tests need is on this machine: the sandbox, and npm to run a project's tests.
fn ready() -> bool {
    let confined = recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny);
    let npm = std::process::Command::new("npm").arg("--version").output();
    let ready = confined && npm.is_ok_and(|out| out.status.success());
    if !ready {
        eprintln!("skipped: no sandbox or no npm here");
    }
    ready
}

/// What the race says of one arm.
fn arm<'a>(run: &'a Value, id: &str) -> &'a Value {
    let arms = run["race"]["arms"].as_array().expect("a race");
    arms.iter()
        .find(|arm| arm["run_id"] == id)
        .expect("the arm")
}

#[tokio::test]
async fn the_arm_whose_tests_pass_wins_over_a_faster_one_whose_tests_fail() {
    if !ready() {
        return;
    }
    let mut race = Race::new("0", "echo 41 > answer.txt", "sleep 1; echo 42 > answer.txt").await;
    let [wrong, right] = race.start().await;
    race.wait(&wrong, "COMPLETED").await;
    let run = race.wait(&right, "COMPLETED").await;
    assert_eq!(
        run["race"]["winner_run_id"],
        right.as_str(),
        "{:#}",
        run["race"]
    );
    assert_eq!(arm(&run, &right)["check"], "passed");
    assert_eq!(arm(&run, &right)["check_command"], "npm test");
    assert_eq!(run["proof_card"]["tests_status"], "passed");
    // What the tests left behind is not part of what the arm made.
    assert_eq!(run["proof_card"]["changed_files"], json!(["answer.txt"]));
    let folder = Path::new(run["worktree_path"].as_str().unwrap());
    assert!(!folder.join("leftover.txt").exists());
    assert_eq!(
        std::fs::read_to_string(folder.join("answer.txt")).unwrap(),
        "42\n"
    );
    assert_eq!(arm(&run, &wrong)["check"], "failed");
    // The project itself was not touched.
    let answer = std::fs::read_to_string(race.project.join("answer.txt")).unwrap();
    let calls = std::fs::read_to_string(race.home.path().join("calls")).unwrap();
    assert_eq!(answer, "0\n", "{calls}");
    // Each agent was given its task once, in a folder of its own.
    let task = |call: &&str| call.ends_with(" -p") || call.ends_with(" exec");
    let tasks: Vec<_> = calls.lines().filter(task).collect();
    assert_eq!(tasks.len(), 2, "{calls}");
    assert!(
        tasks
            .iter()
            .all(|call| call.contains("/.recode/worktrees/wa-")),
        "{calls}"
    );
    race.child.kill().await.unwrap();
}

#[tokio::test]
async fn an_arm_that_breaks_the_tests_or_does_nothing_never_wins() {
    if !ready() {
        return;
    }
    let mut race = Race::new("42", "echo 41 > answer.txt", "sleep 1").await;
    let [broke, idle] = race.start().await;
    race.wait(&broke, "COMPLETED").await;
    let run = race.wait(&idle, "COMPLETED").await;
    assert_eq!(arm(&run, &broke)["check"], "failed", "{:#}", run["race"]);
    assert_eq!(arm(&run, &idle)["check"], "unknown");
    assert_eq!(run["race"]["winner_run_id"], Value::Null);
    race.child.kill().await.unwrap();
}

#[tokio::test]
async fn nobody_wins_while_an_arm_is_still_running_and_a_stopped_arm_loses() {
    if !ready() {
        return;
    }
    let go = "while [ ! -e ../../../go ]; do sleep 0.05; done; echo half > other.txt; exit 3";
    let mut race = Race::new("0", "echo 42 > answer.txt", go).await;
    let [done, late] = race.start().await;
    race.wait(&done, "COMPLETED").await;
    let run = race.arm(&done).await;
    assert_eq!(arm(&run, &done)["check"], "passed", "{:#}", run["race"]);
    assert_eq!(
        run["race"]["winner_run_id"],
        Value::Null,
        "the other still runs"
    );
    std::fs::write(race.project.join("go"), "").unwrap();
    race.wait(&late, "FAILED").await;
    let run = race.arm(&done).await;
    assert_eq!(
        run["race"]["winner_run_id"],
        done.as_str(),
        "{:#}",
        run["race"]
    );
    race.child.kill().await.unwrap();
}
