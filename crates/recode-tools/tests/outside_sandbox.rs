//! `execute_command` can ask to run outside the sandbox. Asking is not leaving: the command
//! runs unconfined only when the caller says the person approved this call.
//!
//! The tests use a booth that is required with no launcher, which refuses every confined
//! command before it starts. So "it ran" means it left the booth.

use recode_core::{ToolCall, ToolOutput};
use recode_tools::{Booth, ExecutionOptions};
use serde_json::{Value, json};
use std::path::Path;

fn call(input: Value) -> ToolCall {
    ToolCall {
        id: "command".into(),
        name: "execute_command".into(),
        input,
    }
}

/// Run with a booth that confines nothing because it cannot start.
fn run(root: &Path, input: Value, approved: bool) -> ToolOutput {
    let options = ExecutionOptions {
        booth: Booth::Required,
        launcher: None,
        outside_sandbox_approved: approved,
        ..ExecutionOptions::default()
    };
    recode_tools::prepare(&call(input), root)
        .unwrap()
        .run_with(root, &options)
}

#[test]
fn the_request_is_reported_to_the_gate_as_a_fact() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let asked = recode_tools::prepare(
        &call(json!({"command": "gh repo list", "outside_sandbox": true})),
        &root,
    )
    .unwrap();
    let plain = recode_tools::prepare(&call(json!({"command": "gh repo list"})), &root).unwrap();
    let declined = recode_tools::prepare(
        &call(json!({"command": "gh repo list", "outside_sandbox": false})),
        &root,
    )
    .unwrap();

    assert!(asked.facts().outside_sandbox);
    assert!(!plain.facts().outside_sandbox);
    assert!(!declined.facts().outside_sandbox);
}

#[test]
fn the_request_must_be_a_boolean() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let error = recode_tools::prepare(
        &call(json!({"command": "gh repo list", "outside_sandbox": "yes"})),
        &root,
    )
    .err()
    .unwrap();

    assert!(
        error.contains("`outside_sandbox` must be true or false"),
        "{error}"
    );
}

#[test]
fn only_the_command_tool_takes_the_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let write = ToolCall {
        id: "write".into(),
        name: "write_file".into(),
        input: json!({"path": "a.txt", "content": "x", "outside_sandbox": true}),
    };

    let error = recode_tools::prepare(&write, &root).err().unwrap();

    assert!(
        error.contains("unexpected input field `outside_sandbox`"),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn asking_alone_does_not_leave_the_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let out = run(
        &root,
        json!({"command": "printf changed > marker", "outside_sandbox": true}),
        false,
    );

    assert!(out.is_error, "{}", out.text());
    assert!(!root.join("marker").exists());
}

#[cfg(unix)]
#[test]
fn an_approved_request_runs_unconfined_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let out = run(
        &root,
        json!({"command": "printf changed > marker", "outside_sandbox": true}),
        true,
    );

    assert!(!out.is_error, "{}", out.text());
    assert!(root.join("marker").exists());
    assert!(
        out.text().starts_with(
            "unconfined (the person approved this command to run outside the sandbox)\n"
        ),
        "{}",
        out.text()
    );
    assert_eq!(out.data["booth"], "off");
    assert_eq!(out.data["outside_sandbox"], true);
}

#[cfg(unix)]
#[test]
fn an_approval_does_not_carry_over_to_a_command_that_did_not_ask() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let out = run(&root, json!({"command": "printf changed > marker"}), true);

    assert!(out.is_error, "{}", out.text());
    assert!(!root.join("marker").exists());
}

#[test]
fn the_tool_tells_the_model_when_to_ask() {
    let spec = recode_tools::specs()
        .into_iter()
        .find(|spec| spec.name == "execute_command")
        .unwrap();

    let input = &spec.input_schema["properties"]["outside_sandbox"];
    assert_eq!(input["type"], "boolean");
    let described = input["description"].as_str().unwrap();
    assert!(described.contains("person is asked"), "{described}");
    assert!(described.contains("blocked"), "{described}");
}
