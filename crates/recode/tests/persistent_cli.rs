//! `--effort persistent` in the real program, with a scripted model.
#![cfg(unix)]

#[path = "common/chat.rs"]
mod chat;
#[path = "common/project.rs"]
mod project;

use chat::Chat;
use project::{OPEN, Project, said};
use serde_json::{Value, json};
use std::fs;
use std::process::Command;

/// `recode --effort persistent` on a model that says "Done." and can work with `efforts`.
fn recode(project: &Project, efforts: &[&str], more: &[&str]) -> Command {
    let steps = json!([{"text": "Done."}, {"text": "Done."}]);
    recode_with(project, steps, efforts, more)
}

fn recode_with(project: &Project, steps: Value, efforts: &[&str], more: &[&str]) -> Command {
    let path = project.script(steps);
    let mut script: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    script["caps"] = json!({
        "max_output_tokens": 128_000, "efforts": efforts, "vision": false, "tools": true, "brisk": false,
    });
    fs::write(&path, script.to_string()).unwrap();
    let mode = [
        "--mock",
        path.to_str().unwrap(),
        "--model",
        "first",
        "--effort",
        "persistent",
    ];
    project.recode(&[&OPEN[..], &mode, more].concat())
}

#[test]
fn a_run_in_persistent_mode_has_room_for_long_replies() {
    let project = Project::new();
    let chosen = ["--output-per-request", "4096"];
    for (more, cap) in [(&[][..], 128_000), (&chosen[..], 4_096)] {
        let args = [&["--max-requests", "9", "-x", "go"][..], more].concat();
        let mut run = recode(&project, &["high", "persistent"], &args);
        let output = run.output().unwrap();
        let said = said(&output);
        assert!(output.status.success(), "{said}");
        let caps = format!("requested output caps: {cap};");
        assert!(said.contains(&caps), "{said}");
    }
}

#[test]
fn a_model_without_the_mode_gets_nothing() {
    let project = Project::new();
    let output = recode(&project, &["high"], &["-x", "go"]).output().unwrap();
    let said = said(&output);
    assert!(!output.status.success(), "{said}");
    assert!(said.contains("first has no persistent mode here"), "{said}");
    assert_eq!(project.requests(), 0);
}

#[test]
fn another_model_in_the_plain_chat_goes_on_with_its_usual_effort() {
    let project = Project::new();
    let mut chat = Chat::of(recode(&project, &["high"], &[]));
    let switched = chat.says("/model openai/second");
    let words = "second has no persistent mode here. It goes on with its usual effort.";
    assert!(switched.contains(words), "{switched}");
    chat.says("go on");
    assert_eq!(chat.quits(), "Done.\n");
    assert_eq!(project.requests(), 1);
}

/// The app shows a warning in the chat and keeps the rest with the steps. Without it, hours of waiting would look like
/// hours of thinking.
#[test]
fn whoever_looks_sees_that_the_agent_waits_for_the_connection() {
    let project = Project::new();
    let steps = json!([
        {"tool_calls": [{"name": "read_file", "input": {"path": "a"}}]},
        {"error": {"code": "network_error", "unsent": true, "message": "no route to host"}},
        {"text": "Done."},
    ]);
    let args = ["--stream-json", "-x", "go"];
    let mut run = recode_with(&project, steps, &["persistent"], &args);
    let output = run.output().unwrap();
    assert!(output.status.success(), "{}", said(&output));
    let events = String::from_utf8(output.stdout).unwrap();
    let events = events
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let told: Vec<(String, String)> = events
        .filter(|event: &Value| event["subtype"] == "notice")
        .map(|event| {
            let words = |field: &str| event[field].as_str().unwrap().to_string();
            (words("level"), words("text"))
        })
        .filter(|(level, text)| level != "info" || text.contains("answers again"))
        .collect();
    let gone = "No connection to mock: no route to host. The agent waits and goes on by itself when it is back.";
    let back = "The model answers again after 2 seconds.";
    let told: Vec<_> = told
        .iter()
        .map(|(level, text)| (level.as_str(), text.as_str()))
        .collect();
    assert_eq!(told, [("warn", gone), ("info", back)]);
}
