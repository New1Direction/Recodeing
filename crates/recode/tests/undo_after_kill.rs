//! A turn whose process is killed with SIGKILL, as in a crash: nothing in the program gets to run. What
//! the turn had done by then can still be taken back, what is not known is said, and nothing that
//! somebody saved since is written over.
#![cfg(unix)]

#[path = "common/chat.rs"]
mod chat;
#[path = "common/project.rs"]
mod project;

use chat::Chat;
use project::{Project, WAITS, said};
use serde_json::{Value, json};
use std::fs;
use std::process::Output;

/// What is said about a turn that was killed while a command ran.
const NOT_KNOWN: &str = "Recodeing was stopped in the middle of that turn. What its last call \
                         (`execute_command`) changed was not recorded and is still there: look at \
                         your files.";

fn command(command: &str) -> Value {
    json!({"tool_calls": [{"name": "execute_command", "input": {"command": command}}]})
}

/// A turn that is killed during its last step, which has to make the file `started` and wait.
fn killed(project: &Project, prompt: &str, steps: &[Value]) {
    let mut turn = project
        .turn_command(prompt, json!(steps), &[])
        .spawn()
        .unwrap();
    project.wait_for("started");
    turn.kill().unwrap();
    turn.wait().unwrap();
    // The command outlives the program. This ends it.
    project.write("go", "");
}

fn undo(project: &Project, args: &[&str]) -> Output {
    project
        .recode(&[&["undo"][..], args].concat())
        .output()
        .unwrap()
}

/// What the command printed, when it succeeded.
fn done(output: &Output) -> String {
    assert!(output.status.success(), "{}", said(output));
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn listed(project: &Project) -> Vec<Value> {
    let listed: Value = serde_json::from_str(&done(&undo(project, &["--list", "--json"]))).unwrap();
    listed["undo"].as_array().unwrap().clone()
}

/// The records of turns that have not ended, in every project of this home.
fn records(project: &Project) -> usize {
    let copies = project.home().join("recode-home/data/undo");
    let folders = fs::read_dir(copies).unwrap().flatten();
    let running = folders.filter_map(|folder| fs::read_dir(folder.path().join("running")).ok());
    running.map(Iterator::count).sum()
}

#[test]
fn a_killed_turn_is_undone_up_to_the_call_it_died_in() {
    let project = Project::new();
    let steps = [command("echo 1 > a; echo new > b; rm keep"), command(WAITS)];
    killed(&project, "Change things", &steps);
    // Somebody goes on working before anything looks at the crash.
    project.write("mine", "my own work\n");
    project.write("later", "made after the crash\n");

    let entries = listed(&project);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["files"], json!(["a", "b", "keep"]));
    assert_eq!(entries[0]["cut_off"], json!({"during": "execute_command"}));
    let text = done(&undo(&project, &["--list"]));
    assert!(
        text.contains("Change things (3 file(s), cut off)"),
        "{text}"
    );

    let text = done(&undo(&project, &[]));
    assert!(text.contains("(3 file(s) restored: a, b, keep)"), "{text}");
    assert!(text.contains(NOT_KNOWN), "{text}");
    assert_eq!(project.read("a"), "0\n");
    assert_eq!(project.read("keep"), "kept\n");
    assert!(!project.has("b"));

    // How the turn left the files is not lost by the undo.
    done(&project.recode(&["redo"]).output().unwrap());
    assert_eq!(project.read("a"), "1\n");
    assert_eq!(project.read("b"), "new\n");
    assert!(!project.has("keep"));
    assert_eq!(project.read("mine"), "my own work\n");
    assert_eq!(project.read("later"), "made after the crash\n");
    assert!(project.has("started"));
    assert_eq!(records(&project), 0);
}

#[test]
fn a_file_saved_after_the_kill_stops_the_whole_undo() {
    let project = Project::new();
    let steps = [command("echo 1 > a; echo new > b"), command(WAITS)];
    killed(&project, "Change things", &steps);
    project.write("b", "new\nand a line of mine\n");

    let output = undo(&project, &["--json"]);
    assert_eq!(output.status.code(), Some(1), "{}", said(&output));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["code"], "undo_refused");
    let why = report["message"].as_str().unwrap();
    assert!(why.contains("`b` changed after the agent's turn"), "{why}");
    assert!(why.contains("nothing was undone"), "{why}");
    assert!(why.contains("(`execute_command`)"), "{why}");
    assert_eq!(project.read("a"), "1\n");
    assert_eq!(project.read("b"), "new\nand a line of mine\n");

    project.write("b", "new\n");
    done(&undo(&project, &[]));
    assert_eq!(project.read("a"), "0\n");
    assert!(!project.has("b"));
}

#[test]
fn a_turn_killed_in_its_first_call_is_said_to_be_unknown_and_does_not_block_the_one_before() {
    let project = Project::new();
    let first = [command("echo 1 > a"), json!({"text": "One."})];
    project.turn("First thing", json!(first), &[]);
    let steps = [command(&format!("echo 2 > b; {WAITS}"))];
    killed(&project, "Second thing", &steps);

    let output = undo(&project, &["--json"]);
    assert_eq!(output.status.code(), Some(1), "{}", said(&output));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["code"], "turn_cut_off");
    let why = report["message"].as_str().unwrap();
    assert!(why.starts_with("Nothing was put back for turn-"), "{why}");
    assert!(why.contains("(`execute_command`)"), "{why}");
    assert_eq!(project.read("a"), "1\n");
    assert_eq!(project.read("b"), "2\n");

    let text = done(&undo(&project, &[]));
    assert!(text.contains("(1 file(s) restored: a)"), "{text}");
    assert!(!text.contains("stopped in the middle"), "{text}");
    assert_eq!(project.read("a"), "0\n");
    assert_eq!(project.read("b"), "2\n");
}

#[test]
fn going_back_to_before_a_killed_turn_brings_its_files_back_and_says_what_is_not_known() {
    let project = Project::new();
    let made = json!({"path": "made", "content": "by the agent\n"});
    let steps = [
        json!({"tool_calls": [{"name": "write_file", "input": made}]}),
        command(WAITS),
    ];
    killed(&project, "Make a file", &steps);
    assert!(project.has("made"));

    let take = project.takes().remove(0).to_string();
    let never = json!([{"text": "Nobody asked for this."}]);
    let mut chat = Chat::start(&project, never, &["--resume", &take]);
    let back = chat.says("/rewind 1");
    let went = "Went back to before “Make a file”. made went back; /redo brings it forward.";
    assert!(back.contains(went), "{back}");
    assert!(back.contains(NOT_KNOWN), "{back}");
    assert!(!project.has("made"));
    assert!(project.has("started"));
    assert_eq!(project.read("mine"), "nobody touches this\n");
    assert!(!chat.quits().contains("Nobody asked"));
}

#[test]
fn a_turn_at_work_is_not_taken_for_a_killed_one() {
    let project = Project::new();
    let steps = json!([command("echo 1 > a"), command(WAITS), {"text": "Done."}]);
    let mut turn = project.turn_command("Change things", steps, &[]);
    let turn = turn.spawn().unwrap();
    project.wait_for("started");
    assert!(listed(&project).is_empty());
    project.write("go", "");
    done(&turn.wait_with_output().unwrap());

    let entries = listed(&project);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["files"], json!(["a", "go", "started"]));
    assert_eq!(entries[0].get("cut_off"), None);
    assert_eq!(records(&project), 0);
}
