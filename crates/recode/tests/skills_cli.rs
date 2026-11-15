#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(project: &Path, script: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("HOME", project)
        .env("RECODE_HOME", project.join("state"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--no-save", "--stream-json", "--mock"])
        .arg(script)
        .args(extra)
        .args(["-x", "Inspect the change"])
        .output()
        .unwrap()
}

#[test]
fn selected_skill_is_visible_to_a_scripted_model_without_running_a_program() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join("skills/review");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: review\ndescription: Review changes\n---\nInspect the diff.",
    )
    .unwrap();
    let script = temp.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"list_riffs", "input":{}}]},
            {"tool_calls":[{"name":"load_riff", "input":{"name":"review"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = run(temp.path(), &script, &["--skill", "skills/review/SKILL.md"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let loaded = values
        .iter()
        .find(|value| value["tool"]["name"] == "load_riff")
        .unwrap();
    assert!(loaded.to_string().contains("Inspect the diff."));
    assert_eq!(values.last().unwrap()["result"], "Done.");
    assert!(!temp.path().join("SHOULD-NOT-EXIST").exists());
}

#[test]
fn a_selected_symlink_is_rejected_before_any_model_reply() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        outside.path().join("SKILL.md"),
        "---\nname: outside\ndescription: private\n---\nOutside.",
    )
    .unwrap();
    fs::create_dir_all(temp.path().join("skills")).unwrap();
    symlink(outside.path(), temp.path().join("skills/link")).unwrap();
    let script = temp.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Must not run."}]}).to_string(),
    )
    .unwrap();
    let output = run(temp.path(), &script, &["--skill", "skills/link/SKILL.md"]);
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Must not run."));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot select skills"));
}
