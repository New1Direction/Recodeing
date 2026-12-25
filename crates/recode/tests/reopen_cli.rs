//! `recode` killed with SIGKILL in the middle of a turn, then opened again with `--resume`.
#![cfg(unix)]

mod common;

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn recode(home: &Path, project: &Path, script: &Path, extra: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .args(common::pinned_modes(&[]))
        .arg("--mock")
        .arg(script)
        .args(extra)
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn write_script(path: &Path, steps: Value) {
    fs::write(
        path,
        json!({"format": "recode-mock@v1", "steps": steps}).to_string(),
    )
    .unwrap();
}

fn saved_take(home: &Path) -> String {
    let store = recode_store::Store::open(home.join("recode-home/data/recode.db")).unwrap();
    let page = recode_store::ReelPage::first(2);
    let takes = store
        .reel(&recode_store::ReelQuery::default(), &page)
        .unwrap();
    assert_eq!(takes.len(), 1);
    takes[0].take.id.to_string()
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

/// Start a turn that runs a command, kill `recode` while the command runs, and return the take.
fn killed_during_a_command(home: &Path, project: &Path, script: &Path) -> String {
    fs::create_dir(project).unwrap();
    let command = "echo ran >> log; sleep 1";
    write_script(
        script,
        json!([
            {"tool_calls": [{"name": "execute_command", "input": {"command": command}}]},
            {"text": "Must not be reached."}
        ]),
    );
    let mut child = recode(home, project, script, &["-x", "Run it"])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !project.join("log").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    child.kill().unwrap(); // SIGKILL: nothing in the program gets to run
    child.wait().unwrap();
    assert_eq!(fs::read_to_string(project.join("log")).unwrap(), "ran\n");
    saved_take(home)
}

#[test]
fn a_turn_killed_during_a_command_goes_on_and_runs_nothing_twice() {
    let temp = tempfile::tempdir().unwrap();
    let (project, script) = (temp.path().join("project"), temp.path().join("script.json"));
    let take = killed_during_a_command(temp.path(), &project, &script);

    write_script(&script, json!([{"text": "Picking it up."}]));
    let go_on = ["--resume", &take, "-x", "Go on"];
    let resumed = recode(temp.path(), &project, &script, &go_on)
        .output()
        .unwrap();
    assert!(resumed.status.success(), "{}", text(&resumed));
    assert!(
        text(&resumed).contains("Picking it up."),
        "{}",
        text(&resumed)
    );
    let said = String::from_utf8_lossy(&resumed.stderr);
    assert!(
        said.contains("last turn was cut off") && said.contains("execute_command"),
        "{said}"
    );
    assert_eq!(fs::read_to_string(project.join("log")).unwrap(), "ran\n");

    // Once a turn has finished there is nothing left to say.
    write_script(&script, json!([{"text": "And again."}]));
    let after = recode(temp.path(), &project, &script, &go_on)
        .output()
        .unwrap();
    assert!(after.status.success(), "{}", text(&after));
    assert!(!text(&after).contains("cut off"), "{}", text(&after));
}

/// The dashboard runs `recode` this way and shows its notices.
#[test]
fn a_program_reading_the_json_stream_is_told_too() {
    let temp = tempfile::tempdir().unwrap();
    let (project, script) = (temp.path().join("project"), temp.path().join("script.json"));
    let take = killed_during_a_command(temp.path(), &project, &script);
    write_script(&script, json!([{"text": "Picking it up."}]));
    let go_on = ["--resume", &take, "--stream-json", "-x", "Go on"];
    let resumed = recode(temp.path(), &project, &script, &go_on)
        .output()
        .unwrap();
    assert!(resumed.status.success(), "{}", text(&resumed));
    let stream = String::from_utf8_lossy(&resumed.stdout);
    let notices = stream.lines().filter(|line| {
        serde_json::from_str::<Value>(line).unwrap()["subtype"] == "notice"
            && line.contains("last turn was cut off")
            && line.contains("execute_command")
    });
    assert_eq!(notices.count(), 1, "{stream}");
}
