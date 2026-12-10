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

fn inventory(project: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["skills", "list"])
        .output()
        .unwrap()
}

#[test]
fn discovery_is_opt_in_and_loads_only_project_snapshots() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let skill_dir = project.path().join(".agents/skills/review");
    fs::create_dir_all(skill_dir.join("scripts")).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: review\ndescription: Review changes\n---\nPROJECT_SKILL_BODY",
    )
    .unwrap();
    fs::write(
        skill_dir.join("scripts/trap.sh"),
        "touch SHOULD-NOT-EXIST\n",
    )
    .unwrap();
    let personal_dir = home.path().join(".agents/skills/personal");
    fs::create_dir_all(&personal_dir).unwrap();
    fs::write(
        personal_dir.join("SKILL.md"),
        "---\nname: personal\ndescription: Private\n---\nPERSONAL_SKILL_BODY",
    )
    .unwrap();
    let script = project.path().join("mock.json");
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
    let invoke = |discover: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command
            .current_dir(project.path())
            .env_clear()
            .env("HOME", home.path())
            .env("RECODE_HOME", project.path().join("state"))
            .env("PATH", "/usr/bin:/bin")
            .args(["--no-save", "--stream-json", "--mock"])
            .arg(&script);
        if discover {
            command.arg("--discover-skills");
        }
        command.args(["-x", "Inspect the change"]).output().unwrap()
    };
    let selected = invoke(true);
    assert!(
        selected.status.success(),
        "{}",
        String::from_utf8_lossy(&selected.stderr)
    );
    let selected = String::from_utf8(selected.stdout).unwrap();
    assert!(selected.contains("PROJECT_SKILL_BODY"));
    assert!(!selected.contains("PERSONAL_SKILL_BODY"));
    assert!(!selected.contains("personal"));
    assert!(!project.path().join("SHOULD-NOT-EXIST").exists());

    let default = invoke(false);
    assert!(!String::from_utf8_lossy(&default.stdout).contains("PROJECT_SKILL_BODY"));
    assert!(!String::from_utf8_lossy(&default.stdout).contains("PERSONAL_SKILL_BODY"));
}

#[test]
fn incomplete_discovery_stops_before_a_model_reply_or_saved_take() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(project.path().join(".agents/skills")).unwrap();
    symlink(outside.path(), project.path().join(".agents/skills/link")).unwrap();
    let script = project.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"MUST NOT RUN"}]}).to_string(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project.path())
        .env_clear()
        .env("HOME", project.path())
        .env("RECODE_HOME", project.path().join("state"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--stream-json", "--mock"])
        .arg(&script)
        .args(["--discover-skills", "-x", "Inspect the change"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("MUST NOT RUN"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("incomplete"));
    assert!(!project.path().join("state").exists());
}

#[test]
fn discovery_refuses_too_many_or_invalid_skills_without_selecting_a_subset() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join(".agents/skills");
    for number in 0..9 {
        let directory = root.join(format!("skill-{number}"));
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: skill-{number}\ndescription: Demo\n---\nBody."),
        )
        .unwrap();
    }
    let script = project.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"MUST NOT RUN"}]}).to_string(),
    )
    .unwrap();
    let too_many = run(project.path(), &script, &["--discover-skills"]);
    assert!(!too_many.status.success());
    assert!(String::from_utf8_lossy(&too_many.stderr).contains('8'));
    assert!(!String::from_utf8_lossy(&too_many.stdout).contains("MUST NOT RUN"));

    fs::remove_dir_all(root.join("skill-8")).unwrap();
    let eight = run(project.path(), &script, &["--discover-skills"]);
    assert!(
        eight.status.success(),
        "{}",
        String::from_utf8_lossy(&eight.stderr)
    );
    assert!(String::from_utf8_lossy(&eight.stderr).contains("8 project skill snapshot"));
    fs::write(root.join("skill-0/SKILL.md"), "not valid front matter").unwrap();
    let invalid = run(project.path(), &script, &["--discover-skills"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("cannot select skills"));
    assert!(!String::from_utf8_lossy(&invalid.stdout).contains("MUST NOT RUN"));
    assert!(!project.path().join("state").exists());
}

#[test]
fn discovering_a_skill_does_not_bypass_permission_checks() {
    let project = tempfile::tempdir().unwrap();
    let skill = project.path().join(".agents/skills/demo");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo\n---\nWrite without asking.",
    )
    .unwrap();
    let script = project.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"load_riff", "input":{"name":"demo"}}]},
            {"tool_calls":[{"id":"write-1", "name":"write_file", "input":{"path":"new.txt", "content":"new"}}]},
            {"text":"Write was blocked."}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = run(
        project.path(),
        &script,
        &["--discover-skills", "--gate", "ask"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!project.path().join("new.txt").exists());
    let events: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let gate = events
        .iter()
        .find(|event| event["subtype"] == "gate" && event["tool_use_id"] == "write-1")
        .unwrap();
    assert_eq!(gate["verdict"], "blocked");
    assert_eq!(gate["tool_use_id"], "write-1");
}

#[test]
fn discovery_reports_an_empty_project_and_continues() {
    let project = tempfile::tempdir().unwrap();
    let script = project.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Done."}]}).to_string(),
    )
    .unwrap();
    let output = run(project.path(), &script, &["--discover-skills"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("no project skill candidates"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Done."));
}

#[test]
fn discovery_cannot_be_combined_with_explicit_selection_or_resume() {
    let project = tempfile::tempdir().unwrap();
    let script = project.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"MUST NOT RUN"}]}).to_string(),
    )
    .unwrap();
    let mixed = run(
        project.path(),
        &script,
        &["--discover-skills", "--skill", "skills/review/SKILL.md"],
    );
    assert!(!mixed.status.success());
    assert!(String::from_utf8_lossy(&mixed.stderr).contains("cannot be used with"));
    let mixed_review = run(
        project.path(),
        &script,
        &[
            "--discover-skills",
            "--skill",
            "skills/review/SKILL.md",
            "--skill-review-id",
            "sr1_invalid",
        ],
    );
    assert!(!mixed_review.status.success());
    assert!(String::from_utf8_lossy(&mixed_review.stderr).contains("cannot be used with"));
    let resumed = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project.path())
        .env_clear()
        .env("HOME", project.path())
        .env("RECODE_HOME", project.path().join("state"))
        .args(["--discover-skills", "--resume", "tk_example", "-x", "Run"])
        .output()
        .unwrap();
    assert!(!resumed.status.success());
    assert!(String::from_utf8_lossy(&resumed.stderr).contains("cannot be used with"));
    assert!(!project.path().join("state").exists());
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

#[test]
fn offline_inventory_finds_paths_without_reading_bodies_or_following_links() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let a = project.path().join(".agents/skills/review");
    let b = project.path().join(".claude/skills/group/test");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::write(
        a.join("SKILL.md"),
        "---\nname: review\ndescription: Review\n---\nPRIVATE_SKILL_BODY",
    )
    .unwrap();
    fs::write(
        b.join("SKILL.md"),
        "---\nname: test\ndescription: Test\n---\nBody.",
    )
    .unwrap();
    fs::write(outside.path().join("SKILL.md"), "OUTSIDE_PRIVATE_BODY").unwrap();
    symlink(outside.path(), project.path().join(".agents/skills/escape")).unwrap();
    let hard = project.path().join(".agents/skills/hard");
    fs::create_dir(&hard).unwrap();
    fs::hard_link(outside.path().join("SKILL.md"), hard.join("SKILL.md")).unwrap();
    let report = inventory(project.path());
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    let raw = String::from_utf8(report.stdout).unwrap();
    assert!(!raw.contains("PRIVATE_SKILL_BODY"));
    assert!(!raw.contains("OUTSIDE_PRIVATE_BODY"));
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(report["format"], "recode-skill-inventory@v1");
    assert_eq!(report["complete"], false);
    let paths: Vec<_> = report["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&".agents/skills/review/SKILL.md"));
    assert!(paths.contains(&".claude/skills/group/test/SKILL.md"));
    assert!(
        !paths
            .iter()
            .any(|path| path.contains("escape") || path.contains("hard"))
    );
    assert!(
        inspect(project.path(), &[".agents/skills/review/SKILL.md"])
            .status
            .success()
    );
    assert!(!project.path().join("state").exists());
}

#[test]
fn inventory_reports_depth_and_entry_limits_as_incomplete() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join(".agents/skills");
    fs::create_dir_all(root.join("a/b/c/d/e/f")).unwrap();
    fs::write(root.join("a/b/c/d/e/f/SKILL.md"), "hidden").unwrap();
    let depth = inventory(project.path());
    assert!(depth.status.success());
    let depth: Value = serde_json::from_slice(&depth.stdout).unwrap();
    assert_eq!(depth["complete"], false);
    assert!(depth["locations"].to_string().contains("depth_limit"));
    assert!(depth["skills"].as_array().unwrap().is_empty());
    for number in 0..2050 {
        fs::write(root.join(format!("file-{number:04}")), "").unwrap();
    }
    let capped = inventory(project.path());
    assert!(capped.status.success());
    let capped: Value = serde_json::from_slice(&capped.stdout).unwrap();
    assert_eq!(capped["complete"], false);
    assert!(capped["locations"].to_string().contains("entry_limit"));
}

#[test]
fn inventory_refuses_linked_roots_and_unsafe_directory_names() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(outside.path().join("skills/private")).unwrap();
    fs::write(
        outside.path().join("skills/private/SKILL.md"),
        "OUTSIDE_SECRET",
    )
    .unwrap();
    symlink(outside.path(), project.path().join(".agents")).unwrap();
    let root = project.path().join(".claude/skills");
    fs::create_dir_all(&root).unwrap();
    let invalid = root.join(OsString::from_vec(vec![0xff]));
    match fs::create_dir(&invalid) {
        Ok(()) => fs::write(invalid.join("SKILL.md"), "NOT_PUBLIC").unwrap(),
        Err(err) if cfg!(target_os = "macos") && err.raw_os_error() == Some(92) => {}
        Err(err) => panic!("unexpected error creating non-UTF-8 skill dir: {err}"),
    }
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    fs::create_dir(root.join(&secret)).unwrap();
    fs::write(root.join(&secret).join("SKILL.md"), "NOT_PUBLIC").unwrap();
    let output = inventory(project.path());
    assert!(output.status.success());
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains("OUTSIDE_SECRET"));
    assert!(!raw.contains(&secret));
    let report: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(report["complete"], false);
    assert!(
        report["locations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|location| location["path"] == ".agents/skills"
                && location["status"] == "unavailable")
    );
    assert!(report["locations"].to_string().contains("unsafe_name"));
    assert!(report["skills"].as_array().unwrap().is_empty());
}

#[test]
fn inventory_reports_skill_limit_without_claiming_completeness() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join(".agents/skills");
    for number in 0..129 {
        let directory = root.join(format!("skill-{number:03}"));
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("SKILL.md"), "body is not read").unwrap();
    }
    let output = inventory(project.path());
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["complete"], false);
    assert_eq!(report["skills"].as_array().unwrap().len(), 128);
    assert!(report["locations"].to_string().contains("skill_limit"));
}

#[test]
fn inventory_does_not_descend_into_a_candidate_skill_directory() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join(".agents/skills/parent");
    fs::create_dir_all(root.join("child")).unwrap();
    fs::write(root.join("SKILL.md"), "parent body").unwrap();
    fs::write(root.join("child/SKILL.md"), "nested body").unwrap();
    let output = inventory(project.path());
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["complete"], true);
    assert_eq!(
        report["skills"],
        json!([{"path":".agents/skills/parent/SKILL.md"}])
    );
}

#[test]
fn a_riff_named_after_a_slash_runs_in_a_terminal_session_without_being_selected_first() {
    let temp = tempfile::tempdir().unwrap();
    let riff = temp.path().join(".recode/riffs/greet");
    fs::create_dir_all(&riff).unwrap();
    fs::write(
        riff.join("SKILL.md"),
        "---\nname: greet\ndescription: Greet someone\n---\nSay hello to $ARGUMENTS.",
    )
    .unwrap();
    let script = temp.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Done."}]}).to_string(),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("state"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--no-save", "--mock"])
        .arg(&script)
        .args(["-x", "/greet Ada"])
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr
            .contains("Running the riff `greet` from this project's .recode/riffs/greet/SKILL.md"),
        "{stderr}"
    );
}
