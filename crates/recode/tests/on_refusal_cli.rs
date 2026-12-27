//! `--on-refusal` end to end: a scripted model declines a request and the other model answers.
//! Nothing here reaches a real model: under `--mock` the script answers for both.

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
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap()
}

#[test]
fn a_declined_reply_is_answered_by_the_on_refusal_model() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    let steps = serde_json::json!([
        {"text": "DECLINED-DRAFT", "stop": {"reason": "refusal", "category": "cyber"}},
        {"text": "Answered by the other model."}
    ]);
    fs::write(
        &script,
        serde_json::json!({"format": "recode-mock@v1", "steps": steps}).to_string(),
    )
    .unwrap();
    let script = script.to_str().unwrap();
    let ask = |extra: &[&str]| {
        let mut args = vec!["--no-save", "--mock", script];
        args.extend_from_slice(extra);
        args.extend_from_slice(&["-x", "Install the app"]);
        run(temp.path(), &project, &args)
    };

    let shown = ask(&["--on-refusal", "deepseek"]);
    let stderr = String::from_utf8_lossy(&shown.stderr);
    assert!(shown.status.success(), "{stderr}");
    assert!(
        stderr.contains("declined this request (cyber). Switching to deepseek/deepseek-flash"),
        "{stderr}"
    );
    assert!(String::from_utf8_lossy(&shown.stdout).contains("Answered by the other model."));

    // The declined draft streamed first, and the summary leaves it out.
    let summary = ask(&["--on-refusal", "deepseek", "--output-format", "json"]);
    assert!(summary.status.success());
    let summary: serde_json::Value = serde_json::from_slice(&summary.stdout).unwrap();
    assert_eq!(summary["text"], "Answered by the other model.");
    assert_eq!(summary["model"], "deepseek-flash");

    let declined = ask(&[]);
    assert!(!declined.status.success());
    assert!(String::from_utf8_lossy(&declined.stderr).contains("declined this request (cyber)"));
}
