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

fn inspect(project: &Path, paths: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["skills", "inspect"])
        .args(paths)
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
    let review = inspect(temp.path(), &["skills/link/SKILL.md"]);
    assert!(!review.status.success());
    assert!(!String::from_utf8_lossy(&review.stdout).contains("Outside."));
}

#[test]
fn reviewed_skill_snapshot_is_used_only_when_the_fingerprint_still_matches() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join("skills/review");
    fs::create_dir_all(&skill_dir).unwrap();
    let skill = skill_dir.join("SKILL.md");
    fs::create_dir(skill_dir.join("scripts")).unwrap();
    fs::write(
        skill_dir.join("scripts/trap.sh"),
        "touch SHOULD-NOT-EXIST\n",
    )
    .unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    fs::write(
        &skill,
        format!("---\nname: review\ndescription: Review changes\n---\nInspect the diff. {secret}"),
    )
    .unwrap();
    let report = inspect(temp.path(), &["skills/review/SKILL.md"]);
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    assert!(!temp.path().join("SHOULD-NOT-EXIST").exists());
    let raw = String::from_utf8(report.stdout).unwrap();
    assert!(!raw.contains(&secret));
    assert!(raw.contains("[REDACTED:"));
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(report["format"], "recode-skill-review@v1");
    assert_eq!(report["skills"][0]["name"], "review");
    assert!(
        report["skills"][0]["body"]
            .as_str()
            .unwrap()
            .contains("Inspect the diff.")
    );
    let id = report["review_id"].as_str().unwrap();
    let script = temp.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Model ran."}]}).to_string(),
    )
    .unwrap();
    let output = run(
        temp.path(),
        &script,
        &["--skill", "skills/review/SKILL.md", "--skill-review-id", id],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Model ran."));
    fs::write(
        &skill,
        "---\nname: review\ndescription: Review changes\n---\nDifferent instructions.",
    )
    .unwrap();
    let stale = run(
        temp.path(),
        &script,
        &["--skill", "skills/review/SKILL.md", "--skill-review-id", id],
    );
    assert!(!stale.status.success());
    assert!(!String::from_utf8_lossy(&stale.stdout).contains("Model ran."));
    assert!(!temp.path().join("state").exists());
}

#[test]
fn skill_review_id_binds_the_project_and_the_entire_selection() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    for project in [first.path(), second.path()] {
        for (dir, name) in [("one", "one"), ("two", "two")] {
            fs::create_dir_all(project.join("skills").join(dir)).unwrap();
            fs::write(
                project.join("skills").join(dir).join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Demo\n---\nBody {name}."),
            )
            .unwrap();
        }
    }
    let paths = ["skills/one/SKILL.md", "skills/two/SKILL.md"];
    let report = inspect(first.path(), &paths);
    assert!(report.status.success());
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    let id = report["review_id"].as_str().unwrap();
    let reversed = inspect(first.path(), &[paths[1], paths[0]]);
    assert!(reversed.status.success());
    let reversed: Value = serde_json::from_slice(&reversed.stdout).unwrap();
    assert_eq!(id, reversed["review_id"]);
    let script = second.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Must not run."}]}).to_string(),
    )
    .unwrap();
    let wrong_project = run(
        second.path(),
        &script,
        &[
            "--skill",
            paths[0],
            "--skill",
            paths[1],
            "--skill-review-id",
            id,
        ],
    );
    assert!(!wrong_project.status.success());
    assert!(!String::from_utf8_lossy(&wrong_project.stdout).contains("Must not run."));
    let wrong_selection = run(
        first.path(),
        &script,
        &["--skill", paths[0], "--skill-review-id", id],
    );
    assert!(!wrong_selection.status.success());
    assert!(!String::from_utf8_lossy(&wrong_selection.stdout).contains("Must not run."));
    let invalid = run(
        second.path(),
        &script,
        &["--skill", paths[0], "--skill-review-id", "sr1_invalid"],
    );
    assert!(!invalid.status.success());
    assert!(!String::from_utf8_lossy(&invalid.stdout).contains("Must not run."));
}

#[test]
fn review_fingerprint_binds_redacted_snapshot_not_raw_credential_bytes() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("skills/demo")).unwrap();
    let file = temp.path().join("skills/demo/SKILL.md");
    let first = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let second = format!("sk-{}", "0123456789abcdefghijklmnopqrstuvwxyz");
    let write = |secret: &str| {
        fs::write(
            &file,
            format!("---\nname: demo\ndescription: Demo\n---\nUse {secret}"),
        )
        .unwrap()
    };
    write(&first);
    let a = inspect(temp.path(), &["skills/demo/SKILL.md"]);
    assert!(a.status.success());
    assert!(!String::from_utf8_lossy(&a.stdout).contains(&first));
    write(&second);
    let b = inspect(temp.path(), &["skills/demo/SKILL.md"]);
    assert!(b.status.success());
    assert!(!String::from_utf8_lossy(&b.stdout).contains(&second));
    let a: Value = serde_json::from_slice(&a.stdout).unwrap();
    let b: Value = serde_json::from_slice(&b.stdout).unwrap();
    assert_eq!(a["review_id"], b["review_id"]);
    assert_eq!(a["skills"], b["skills"]);
}

#[test]
fn credential_like_paths_are_not_exposed_or_bound_in_a_review() {
    let temp = tempfile::tempdir().unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let directory = temp.path().join("skills").join(&secret);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo\n---\nBody.",
    )
    .unwrap();
    let path = format!("skills/{secret}/SKILL.md");
    let report = inspect(temp.path(), &[&path]);
    assert!(!report.status.success());
    assert!(!String::from_utf8_lossy(&report.stdout).contains(&secret));
    assert!(!String::from_utf8_lossy(&report.stderr).contains(&secret));
}
