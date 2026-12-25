//! Hooks from the settings files, run by the real program.
#![cfg(unix)]

mod common;

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn recode(home: &Path, steps: Value, prompt: &str) -> Output {
    let (project, script) = (home.join("project"), home.join("script.json"));
    fs::create_dir_all(&project).unwrap();
    fs::write(
        &script,
        json!({"format": "recode-mock@v1", "steps": steps}).to_string(),
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(common::pinned_modes(&[]))
        .arg("--mock")
        .arg(&script)
        .args(["-x", prompt])
        .current_dir(&project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Hooks for every event that each add its name to `ran`.
fn every_event(ran: &Path, prompt_script: &str) -> Value {
    let hook = |event: &str, then: &str| {
        let command = format!(
            "cat > /dev/null; echo {event} >> '{}'; {then}",
            ran.display()
        );
        json!({"event": event, "command": command})
    };
    json!({"gate": {"hooks": [
        hook("UserPromptSubmit", prompt_script),
        hook("PreToolUse", "true"),
        hook("PostToolUse", "true"),
        hook("Stop", "true")
    ]}})
}

fn steps() -> Value {
    json!([
        {"tool_calls": [{"name": "write_file", "input": {"path": "a.txt", "content": "a"}}]},
        {"text": "All done."}
    ])
}

#[test]
fn hooks_from_your_settings_run_at_all_four_points() {
    let temp = tempfile::tempdir().unwrap();
    let ran = temp.path().join("ran");
    let config = temp.path().join("recode-home/config");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("settings.json"),
        every_event(&ran, "true").to_string(),
    )
    .unwrap();
    let output = recode(temp.path(), steps(), "go");
    assert!(output.status.success(), "{output:?}");
    let ran_events = fs::read_to_string(&ran).unwrap();
    assert_eq!(
        ran_events,
        "UserPromptSubmit\nPreToolUse\nPostToolUse\nStop\n"
    );

    // One that objects to the message ends the run with its reason, and nothing else happens.
    fs::remove_file(&ran).unwrap();
    fs::remove_file(temp.path().join("project/a.txt")).unwrap();
    let objects = every_event(&ran, "echo 'not on Fridays' >&2; exit 2");
    fs::write(config.join("settings.json"), objects.to_string()).unwrap();
    let output = recode(temp.path(), steps(), "go");
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        said.contains("was not sent") && said.contains("not on Fridays"),
        "{said}"
    );
    assert_eq!(fs::read_to_string(&ran).unwrap(), "UserPromptSubmit\n");
    assert!(!temp.path().join("project/a.txt").exists());
}

/// A project's hooks are programs that someone else chose. They wait for your trust at all points.
#[test]
fn hooks_of_a_project_you_have_not_trusted_do_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let ran = temp.path().join("ran");
    let settings = temp.path().join("project/.recode");
    fs::create_dir_all(&settings).unwrap();
    fs::write(
        settings.join("settings.json"),
        every_event(&ran, "true").to_string(),
    )
    .unwrap();
    let output = recode(temp.path(), steps(), "go");
    assert!(output.status.success(), "{output:?}");
    assert!(!ran.exists(), "{}", fs::read_to_string(&ran).unwrap());
}
