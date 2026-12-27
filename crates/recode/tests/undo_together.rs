//! Several `recode` programs in one project: a turn at work in one while another takes files back, and
//! many that look after a crash at once. `crates/recode-ext/tests/undo_processes.rs` has the same for
//! the journal alone, with more rounds.
#![cfg(unix)]

#[path = "common/chat.rs"]
mod chat;
#[path = "common/project.rs"]
mod project;

use chat::Chat;
use project::{Project, WAITS, runs, said};
use serde_json::{Value, json};
use std::process::{Child, Output};

const WAIT: &str = "Wait for the active turn to finish before";

fn command(command: &str) -> Value {
    json!({"tool_calls": [{"name": "execute_command", "input": {"command": command}}]})
}

/// A turn that runs `first`, then makes the file `started` and works until the file `go` is there.
fn at_work(project: &Project, first: &str, started: &str) -> Child {
    let waits = WAITS.replace("started", started);
    let steps = json!([command(first), command(&waits), {"text": "Done."}]);
    let turn = project.turn_command(first, steps, &[]).spawn().unwrap();
    project.wait_for(started);
    turn
}

fn kill(mut turn: Child) {
    turn.kill().unwrap();
    turn.wait().unwrap();
}

fn done(output: &Output) -> String {
    assert!(output.status.success(), "{}", said(output));
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn listed(output: &Output) -> Vec<Value> {
    let listed: Value = serde_json::from_str(&done(output)).unwrap();
    listed["undo"].as_array().unwrap().clone()
}

fn list(project: &Project) -> Vec<Value> {
    listed(
        &project
            .recode(&["undo", "--list", "--json"])
            .output()
            .unwrap(),
    )
}

#[test]
fn going_back_moves_no_file_while_another_turn_is_at_work() {
    let project = Project::new();
    project.turn("Change a", json!(runs("echo 1 > a", "One.")), &[]);
    let take = project.takes().remove(0).to_string();
    let mut chat = Chat::start(&project, json!([]), &["--resume", &take]);
    let turn = at_work(&project, "echo other > b", "started");

    let refused = chat.says("/rewind 1");
    assert!(refused.contains(WAIT), "{refused}");
    assert!(refused.contains("/rewind 1 chat"), "{refused}");
    assert_eq!(project.read("a"), "1\n");

    project.write("go", "");
    done(&turn.wait_with_output().unwrap());
    let entries = list(&project);
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_eq!(entries[0]["files"], json!(["b", "go", "started"]));

    let back = chat.says("/rewind 1");
    assert!(back.contains("Went back to before"), "{back}");
    assert_eq!(project.read("a"), "0\n");
    assert_eq!(project.read("b"), "other\n");
    chat.quits();
}

#[test]
fn a_chat_that_is_not_saved_waits_for_the_turn_of_another_program_too() {
    let project = Project::new();
    project.turn("Change a", json!(runs("echo 1 > a", "One.")), &[]);
    let mut chat = Chat::start(&project, json!([]), &["--no-save"]);
    let turn = at_work(&project, "echo other > b", "started");
    let refused = chat.says("/undo");
    assert!(refused.contains(WAIT), "{refused}");
    assert_eq!(project.read("a"), "1\n");
    assert_eq!(project.read("b"), "other\n");

    project.write("go", "");
    done(&turn.wait_with_output().unwrap());
    let undone = chat.says("/undo");
    assert!(undone.contains("↩ Undid "), "{undone}");
    assert!(!project.has("b"));
    assert_eq!(project.read("a"), "1\n");
    chat.quits();
}

#[test]
fn every_program_that_looks_after_a_crash_lists_every_killed_turn() {
    const TURNS: usize = 4;
    let project = Project::new();
    let turn = |n: usize| at_work(&project, &format!("echo {n} > t{n}"), &format!("s{n}"));
    let turns: Vec<Child> = (0..TURNS).map(turn).collect();
    turns.into_iter().for_each(kill);
    // The commands outlive the programs. This ends them.
    project.write("go", "");

    let look = |_| {
        let mut look = project.recode(&["undo", "--list", "--json"]);
        look.spawn().unwrap()
    };
    let looks: Vec<Child> = (0..4).map(look).collect();
    for look in looks {
        let entries = listed(&look.wait_with_output().unwrap());
        assert_eq!(entries.len(), TURNS, "{entries:?}");
    }
    assert_eq!(list(&project).len(), TURNS);
}

#[test]
fn two_undos_at_once_are_both_recorded() {
    let project = Project::new();
    project.turn("Change a", json!(runs("echo 1 > a", "One.")), &[]);
    project.turn("Make b", json!(runs("echo 2 > b", "Two.")), &[]);
    let undo = |entry: &Value| {
        let mut undo = project.recode(&["undo", entry["id"].as_str().unwrap()]);
        undo.spawn().unwrap()
    };
    let undos: Vec<Child> = list(&project).iter().map(undo).collect();
    assert_eq!(undos.len(), 2);
    for undo in undos {
        done(&undo.wait_with_output().unwrap());
    }
    assert!(list(&project).is_empty());
    assert_eq!(project.read("a"), "0\n");
    assert!(!project.has("b"));
}

#[test]
fn a_killed_turn_is_redone_when_one_of_its_files_was_put_back_by_hand() {
    let project = Project::new();
    kill(at_work(
        &project,
        "echo 1 > a; echo agent > keep",
        "started",
    ));
    project.write("go", "");
    project.write("keep", "kept\n");
    done(&project.recode(&["undo"]).output().unwrap());
    assert_eq!(project.read("a"), "0\n");
    assert_eq!(project.read("keep"), "kept\n");
    done(&project.recode(&["redo"]).output().unwrap());
    assert_eq!(project.read("a"), "1\n");
    assert_eq!(project.read("keep"), "agent\n");
    assert_eq!(project.read("mine"), "nobody touches this\n");
}
