//! The check of what an editing helper proposes, run by `recode` itself, which can start the sandbox.

use serde_json::{Value, json};
use std::path::Path;
use std::process::Output;

#[path = "common/project.rs"]
mod project;

use project::{Project, said};

/// One proposal in `project`, checked with `command`. `sandbox` is what `RECODE_VERIFY_SANDBOX` is.
fn proposal(project: &Project, command: &str, sandbox: &str) -> Output {
    let write = json!({"path": "a", "content": "1\n"});
    let script = project.script(json!([
        {"tool_calls": [{"name": "delegate_edit", "input": {"task": "Change a"}}]},
        {"tool_calls": [
            {"name": "read_file", "input": {"path": "a"}},
            {"name": "write_file", "input": write},
        ]},
        {"text": "Changed."},
        {"text": "Done."},
    ]));
    project
        .recode(&[
            "--no-save",
            "--stream-json",
            "--delegate-edit",
            "--max-requests",
            "8",
        ])
        .args(["--gate", "free", "--booth", "off", "--mock"])
        .arg(script)
        .args(["-x", "go"])
        .env("RECODE_VERIFY_CMD", command)
        .env("RECODE_VERIFY_MAX_RETRIES", "1")
        .env("RECODE_VERIFY_SANDBOX", sandbox)
        .output()
        .unwrap()
}

/// What the main model was told of the proposal, or why there is none.
fn told(output: &Output) -> String {
    let lines = String::from_utf8_lossy(&output.stdout);
    let events = lines
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let result = events
        .filter(|event| event["type"] == "user" && event["tool"]["name"] == "delegate_edit")
        .map(|event| {
            event["message"]["content"][0]["content"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .next();
    result.unwrap_or_else(|| said(output))
}

/// A check that writes beside the project, which nothing in the sandbox may do.
fn writes(mark: &Path) -> String {
    format!("echo ran > '{}'", mark.display())
}

#[test]
fn the_check_of_a_proposal_runs_where_the_person_asked() {
    let project = Project::new();
    // Not in the temp folder, where a command in the sandbox may write.
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mark = outside.path().join("mark");

    let on_the_host = told(&proposal(&project, &writes(&mark), "0"));
    assert!(on_the_host.contains("local-snapshot"), "{on_the_host}");
    assert!(mark.exists());
    std::fs::remove_file(&mark).unwrap();

    let confined = told(&proposal(&project, &writes(&mark), "1"));
    assert!(!mark.exists(), "the check left the sandbox: {confined}");
    let ran = confined.contains("sandboxed-snapshot");
    // A machine without a sandbox says that nothing ran.
    assert!(
        ran || confined.contains("the check did not run"),
        "{confined}"
    );

    let copy = told(&proposal(&project, "grep -qx 1 a", "1"));
    let passed = copy.contains("sandboxed-snapshot") && copy.contains("\"passed\":true");
    assert!(passed || copy.contains("the check did not run"), "{copy}");
    assert_eq!(project.read("a"), "0\n");
}
