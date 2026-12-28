//! What a page check starts. It runs outside the command sandbox.
//!
//! On Linux only: a Mac has its browsers in `/Applications`, and those come first.

#![cfg(target_os = "linux")]

use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// A folder of the project can be on the `PATH`, as that of an active Python environment is.
#[test]
fn a_page_check_starts_no_browser_of_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let top = temp.path().canonicalize().unwrap();
    let project = top.join("project");
    let programs = project.join(".venv/bin");
    let started = top.join("started");
    fs::create_dir_all(&programs).unwrap();
    fs::write(project.join("index.html"), "<title>One</title><h1>One</h1>").unwrap();
    for name in ["chromium", "google-chrome"] {
        let program = programs.join(name);
        let lines = format!("#!/bin/sh\necho {name} >> '{}'\n", started.display());
        fs::write(&program, lines).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let steps = json!([
        {"tool_calls": [{"name": "verify_ui", "input": {"target": "index.html"}}]},
        {"text": "Done."}
    ]);
    let script = json!({"format": "recode-mock@v1", "steps": steps});
    fs::write(top.join("script.json"), script.to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .arg("--mock")
        .arg(top.join("script.json"))
        .args(["--full-auto", "-x", "Check the page."])
        .current_dir(&project)
        .env_clear()
        .env("HOME", &top)
        .env("RECODE_HOME", top.join("state"))
        .env("PATH", &programs)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("verify_ui"), "{said}");
    assert!(!started.exists(), "{said}");
}
