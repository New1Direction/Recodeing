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
    let path = project.script(json!([{"text": "Done."}, {"text": "Done."}]));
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
    assert!(said.contains("first has no persistent mode"), "{said}");
    assert_eq!(project.requests(), 0);
}

#[test]
fn another_model_in_the_plain_chat_goes_on_with_its_usual_effort() {
    let project = Project::new();
    let mut chat = Chat::of(recode(&project, &["high"], &[]));
    let switched = chat.says("/model openai/second");
    let words = "second has no persistent mode. It goes on with its usual effort.";
    assert!(switched.contains(words), "{switched}");
    chat.says("go on");
    assert_eq!(chat.quits(), "Done.\n");
    assert_eq!(project.requests(), 1);
}
