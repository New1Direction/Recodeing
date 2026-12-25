//! `limits` from the settings file, kept by the real program.

mod common;

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Run a task whose model reads `path` again and again, with these limits in the settings.
fn run(home: &Path, limits: Value, path: &str, extra: &[&str]) -> Output {
    let (project, config) = (home.join("project"), home.join("recode-home/config"));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::write(project.join("a.txt"), "a\n").unwrap();
    fs::write(
        config.join("settings.json"),
        json!({"limits": limits}).to_string(),
    )
    .unwrap();
    let read = json!({"tool_calls": [{"name": "read_file", "input": {"path": path}}]});
    let mut steps = vec![read; 8];
    steps.push(json!({"text": "Finished after eight."}));
    let script = home.join("script.json");
    fs::write(
        &script,
        json!({"format": "recode-mock@v1", "steps": steps}).to_string(),
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(common::pinned_modes(&[]))
        .arg("--mock")
        .arg(&script)
        .args(extra)
        .args(["-x", "go"])
        .current_dir(&project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn limits_in_your_settings_end_the_turn_and_say_which() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let steps = run(home, json!({"max_steps": 3}), "a.txt", &[]);
    assert!(!steps.status.success());
    assert!(
        stderr(&steps).contains("limit of 3 model requests"),
        "{}",
        stderr(&steps)
    );
    // A larger total for the run does not lift the limit of a turn.
    let steps = run(
        home,
        json!({"max_steps": 3}),
        "a.txt",
        &["--max-requests", "200"],
    );
    assert!(
        stderr(&steps).contains("limit of 3 model requests"),
        "{}",
        stderr(&steps)
    );

    let failures = run(
        home,
        json!({"max_identical_failures": 4}),
        "missing.txt",
        &[],
    );
    assert!(!failures.status.success());
    assert!(
        stderr(&failures).contains("`read_file` call failed 4 times"),
        "{}",
        stderr(&failures)
    );

    let none = run(home, json!({}), "missing.txt", &[]);
    assert!(none.status.success(), "{}", stderr(&none));
}

#[test]
fn a_limit_of_zero_is_refused_by_name() {
    for name in ["max_steps", "max_identical_failures"] {
        let temp = tempfile::tempdir().unwrap();
        let output = run(temp.path(), json!({name: 0}), "a.txt", &[]);
        assert!(!output.status.success());
        let said = stderr(&output);
        assert!(said.contains(name) && said.contains("at least 1"), "{said}");
    }
}
