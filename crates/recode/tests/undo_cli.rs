//! `recode undo` and `recode redo` after real turns with a scripted model: which files move, what
//! is refused, and what a script is told.
#![cfg(unix)]

#[path = "common/project.rs"]
mod project;

use project::{Project, WAITS, runs, said};
use serde_json::{Value, json};
use std::process::Output;

fn ask(project: &Project, args: &[&str]) -> Output {
    project.recode(args).output().unwrap()
}

/// What the command printed, when it succeeded.
fn done(project: &Project, args: &[&str]) -> String {
    let output = ask(project, args);
    assert!(output.status.success(), "{args:?}: {}", said(&output));
    String::from_utf8(output.stdout).unwrap()
}

/// What stderr said, when the command refused: exit code 1 and nothing on stdout.
fn refused(project: &Project, args: &[&str]) -> String {
    let output = ask(project, args);
    assert_eq!(output.status.code(), Some(1), "{args:?}: {}", said(&output));
    assert!(output.stdout.is_empty(), "{args:?}: {}", said(&output));
    String::from_utf8(output.stderr).unwrap()
}

/// The refusal's code from `--json`, which says it on stdout and still fails.
fn refusal_code(project: &Project, args: &[&str]) -> String {
    let output = ask(project, args);
    assert_eq!(output.status.code(), Some(1), "{args:?}: {}", said(&output));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-undo@v1");
    assert_eq!(report["ok"], false);
    let message = report["message"].as_str().unwrap();
    assert!(said(&output).contains(message));
    report["code"].as_str().unwrap().to_owned()
}

fn ids(project: &Project) -> Vec<String> {
    let listed: Value =
        serde_json::from_str(&done(project, &["undo", "--list", "--json"])).unwrap();
    let id = |entry: &Value| entry["id"].as_str().unwrap().to_owned();
    listed["undo"].as_array().unwrap().iter().map(id).collect()
}

#[test]
fn undo_takes_back_the_files_of_the_turn_and_redo_puts_them_forward() {
    let project = Project::new();
    let command = "echo 1 > a; echo new > b; rm keep";
    project.turn("Change things", json!(runs(command, "Changed.")), &[]);
    let modified = |file: &str| {
        let about = std::fs::metadata(project.root.join(file)).unwrap();
        about.modified().unwrap()
    };
    let mine = modified("mine");

    let text = done(&project, &["undo"]);
    let id = text.split_whitespace().nth(2).unwrap().to_owned();
    assert_eq!(
        text,
        format!("↩ Undid {id} (3 file(s) restored: a, b, keep). Run `recode redo` to re-apply.\n")
    );
    assert_eq!(project.read("a"), "0\n");
    assert_eq!(project.read("keep"), "kept\n");
    assert!(!project.has("b"));

    let text = done(&project, &["redo"]);
    assert_eq!(text, format!("↪ Redid {id} (3 file(s) re-applied).\n"));
    assert_eq!(project.read("a"), "1\n");
    assert_eq!(project.read("b"), "new\n");
    assert!(!project.has("keep"));
    assert!(refused(&project, &["redo"]).contains("Nothing to redo in this project."));

    let undone: Value = serde_json::from_str(&done(&project, &["undo", "--json"])).unwrap();
    assert_eq!(
        undone,
        json!({
            "format": "recode-undo@v1", "ok": true, "action": "undo", "id": id,
            "label": "Change things", "files": ["a", "b", "keep"], "app_db": false,
        })
    );
    let redone: Value = serde_json::from_str(&done(&project, &["redo", "--json"])).unwrap();
    assert_eq!(
        (&redone["action"], &redone["id"]),
        (&json!("redo"), &json!(id))
    );
    assert_eq!(project.read("mine"), "nobody touches this\n");
    assert_eq!(modified("mine"), mine, "a file of no turn was written");
}

#[test]
fn the_list_is_newest_first_and_an_id_undoes_that_turn_only() {
    let project = Project::new();
    project.turn("First thing", json!(runs("echo 1 > a", "One.")), &[]);
    project.turn("Second thing", json!(runs("echo 2 > b", "Two.")), &[]);

    let listed = done(&project, &["undo", "--list"]);
    let ids = ids(&project);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(
        lines,
        [
            "Undo stack (2) · Redo stack (0):",
            &format!("  {} — Second thing (1 file(s))", ids[0]),
            &format!("  {} — First thing (1 file(s))", ids[1]),
        ]
    );
    assert_eq!(done(&project, &["undo", "list"]), listed);
    assert_eq!(
        (project.read("a"), project.read("b")),
        ("1\n".into(), "2\n".into())
    );

    done(&project, &["undo", &ids[1]]);
    assert_eq!(
        (project.read("a"), project.read("b")),
        ("0\n".into(), "2\n".into())
    );
    let report: Value =
        serde_json::from_str(&done(&project, &["undo", "--list", "--json"])).unwrap();
    assert_eq!(report["undo"].as_array().unwrap().len(), 1);
    assert_eq!(report["undo"][0]["label"], "Second thing");
    assert_eq!(report["redo"][0]["files"], json!(["a"]));

    // It is no longer there to undo, and nothing else is undone in its place.
    assert!(refused(&project, &["undo", &ids[1]]).contains(&ids[1]));
    assert_eq!(
        refusal_code(&project, &["undo", &ids[1], "--json"]),
        "undo_not_found"
    );
    assert_eq!(
        refusal_code(&project, &["undo", "", "--json"]),
        "undo_not_found"
    );
    assert_eq!(project.read("b"), "2\n");
}

#[test]
fn with_nothing_recorded_the_command_says_so_and_fails() {
    let project = Project::new();
    assert_eq!(
        refused(&project, &["undo"]),
        "Error: Nothing to undo in this project yet.\n"
    );
    assert_eq!(
        refusal_code(&project, &["undo", "--json"]),
        "nothing_to_undo"
    );
    assert_eq!(
        refusal_code(&project, &["redo", "--json"]),
        "nothing_to_redo"
    );
    // Asking what there is is no failure.
    let listed = done(&project, &["undo", "--list"]);
    assert_eq!(
        listed,
        "No per-turn undo snapshots recorded in this project yet.\n"
    );
    assert!(!project.database().exists(), "looking made a database");

    // A turn that is not saved leaves no copies, and another folder's turns are not this one's.
    project.turn("Unsaved", json!(runs("echo 1 > a", "One.")), &["--no-save"]);
    refused(&project, &["undo"]);
    project.turn("Saved", json!(runs("echo 2 > a", "Two.")), &[]);
    std::fs::create_dir(project.root.join("inner")).unwrap();
    let inner = project.root.join("inner");
    let output = project.recode_in(&inner, &["undo"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", said(&output));
    assert_eq!(project.read("a"), "2\n");
}

#[test]
fn a_file_changed_since_stops_the_whole_undo() {
    let project = Project::new();
    let command = "echo 1 > a; echo new > b";
    project.turn("Change things", json!(runs(command, "Changed.")), &[]);
    project.write("a", "1\nand a line of mine\n");

    let why = refused(&project, &["undo"]);
    assert!(why.contains("`a` changed after the agent's turn"), "{why}");
    assert!(why.contains("nothing was undone"), "{why}");
    assert_eq!(refusal_code(&project, &["undo", "--json"]), "undo_refused");
    assert_eq!(project.read("a"), "1\nand a line of mine\n");
    assert_eq!(project.read("b"), "new\n");

    project.write("a", "1\n");
    done(&project, &["undo"]);
    project.write("a", "0\nand a line of mine\n");
    assert_eq!(refusal_code(&project, &["redo", "--json"]), "redo_refused");
    assert_eq!(project.read("a"), "0\nand a line of mine\n");
    assert!(!project.has("b"));
}

#[test]
fn a_turn_at_work_in_another_process_is_waited_for() {
    let project = Project::new();
    project.turn("First thing", json!(runs("echo 1 > a", "One.")), &[]);
    let steps = json!(runs(WAITS, "Waited."));
    let mut other = project.turn_command("Wait", steps, &[]).spawn().unwrap();
    project.wait_for("started");

    let why = refused(&project, &["undo"]);
    assert_eq!(
        why,
        "Error: Wait for the active turn to finish before undoing changes.\n"
    );
    assert_eq!(refusal_code(&project, &["redo", "--json"]), "turn_running");
    assert_eq!(project.read("a"), "1\n");

    // A process that is gone runs nothing, whatever it last wrote down. Its own turn is said to be
    // unknown first (undo_after_kill.rs), and then the one before it goes back.
    other.kill().unwrap();
    other.wait().unwrap();
    assert_eq!(refusal_code(&project, &["undo", "--json"]), "turn_cut_off");
    assert_eq!(project.read("a"), "1\n");
    done(&project, &["undo"]);
    assert_eq!(project.read("a"), "0\n");
    project.write("go", "");
}

#[test]
fn capabilities_say_how_a_turn_is_taken_back() {
    let project = Project::new();
    let report: Value = serde_json::from_str(&done(&project, &["capabilities"])).unwrap();
    let recovery = &report["recovery"];
    assert_eq!(recovery["undo_command"], "recode undo");
    assert_eq!(recovery["redo_command"], "recode redo");
    assert_eq!(recovery["json_format"], "recode-undo@v1");
    assert_eq!(recovery["file_changed_since_the_turn"], "refused");
    assert_eq!(recovery["turn_running_in_the_project"], "refused");
    let commands = json!(["/undo", "/redo", "/rewind"]);
    assert_eq!(recovery["plain_chat_commands"], commands);
    // A build without the ACP part does not promise what it cannot do.
    let acp = cfg!(feature = "acp");
    let commands = if acp {
        json!(["undo", "redo"])
    } else {
        json!([])
    };
    assert_eq!(recovery["acp_session_load"], acp);
    assert_eq!(recovery["acp_commands"], commands);
}
