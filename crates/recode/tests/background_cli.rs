//! `--delegate-background` from the command line.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

mod common;

fn run(home: &Path, project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(common::pinned_modes(args))
        .args(args)
        .current_dir(project)
        .env_clear()
        .envs(common::home(home))
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap()
}

#[test]
fn the_background_flag_needs_a_helper_flag() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--delegate-background", "--max-requests", "5", "-x", "hi"],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("unexpected argument"), "{stderr}");
    assert!(
        stderr.contains("required arguments were not provided"),
        "{stderr}"
    );
    assert!(stderr.contains("--delegate-readonly"), "{stderr}");
}

/// The parent starts a helper in the background and finishes. The helper answers by rule, so the
/// run is the same whichever finishes first.
const MOCK: &str = r#"{
  "format": "recode-mock@v1",
  "rules": [
    {"user_contains": "Coordinator request", "reply": {"text": "Evidence: public.txt is present."}}
  ],
  "steps": [
    {"tool_calls": [{"name": "delegate_investigation",
      "input": {"kind": "code", "task": "Find public.txt", "background": true}}]},
    {"text": "Done."},
    {"text": "Done, with the report."}
  ]
}"#;

#[test]
fn a_background_helper_is_shown_started_then_finished() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("public.txt"), "visible\n").unwrap();
    let script = temp.path().join("mock.json");
    fs::write(&script, MOCK).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--delegate-readonly",
            "--delegate-background",
            "--max-requests",
            "8",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Investigate",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("[background helper bg1 (code) started]"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "[background helper bg1 finished]\n[read-only code helper finished; tool errors: 0]"
        ),
        "{stderr}"
    );
    assert_eq!(stderr.matches("helper finished").count(), 1, "{stderr}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Done"));
}

#[test]
fn line_out_shows_the_report_as_a_helper_report_line() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("public.txt"), "visible\n").unwrap();
    let script = temp.path().join("mock.json");
    fs::write(&script, MOCK).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--stream-json",
            "--delegate-readonly",
            "--delegate-background",
            "--max-requests",
            "8",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Investigate",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reports: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|line| line["subtype"] == "helper_report")
        .collect();
    assert_eq!(reports.len(), 1, "{stdout}");
    assert_eq!(reports[0]["type"], "system");
    assert_eq!(reports[0]["id"], "bg1");
    assert_eq!(reports[0]["tool"], "delegate_investigation");
    assert_eq!(reports[0]["is_error"], false);
    assert_eq!(reports[0]["data"]["helper_kind"], "code");
    let text = reports[0]["text"].as_str().unwrap();
    assert!(text.contains("Evidence: public.txt is present."), "{text}");
    assert!(
        !stdout.contains("A background helper's report was added"),
        "{stdout}"
    );
}
