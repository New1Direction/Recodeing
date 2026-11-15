use recode_core::{Gain, Message, ModelRef};
use recode_store::{NewTake, Store};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(home: &Path, project: &Path, script: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--no-save", "--stream-json", "--mock"])
        .arg(script)
        .args(extra)
        .args(["-x", "Find earlier retry work"])
        .output()
        .unwrap()
}

#[test]
fn search_is_explicit_project_scoped_redacted_and_does_not_create_a_take() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    let other = home.path().join("other/project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&other).unwrap();
    let db = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let create = |root: &Path| {
        let root = root.canonicalize().unwrap().to_string_lossy().into_owned();
        db.create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "model"),
        ))
        .unwrap()
        .id
    };
    let prior = create(&project);
    let foreign = create(&other);
    let hidden = create(&project);
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    db.append_message(&prior, &Message::user(format!("retry plan {secret}")))
        .unwrap();
    db.append_message(&foreign, &Message::user("retry FOREIGN_PRIVATE_TEXT"))
        .unwrap();
    db.append_message(&hidden, &Message::user("retry HIDDEN_PRIVATE_TEXT"))
        .unwrap();
    db.set_shelved(&hidden, true).unwrap();
    drop(db);
    let script = home.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"find_takes", "input":{"query":"retry"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();

    let disabled = run(home.path(), &project, &script, &[]);
    assert!(!String::from_utf8_lossy(&disabled.stdout).contains("retry plan"));

    let enabled = run(
        home.path(),
        &project,
        &script,
        &["--allow-history-search", "--gate", "ask"],
    );
    assert!(
        enabled.status.success(),
        "{}",
        String::from_utf8_lossy(&enabled.stderr)
    );
    let stdout = String::from_utf8(enabled.stdout).unwrap();
    assert!(stdout.contains(prior.as_str()));
    assert!(stdout.contains("retry plan"));
    assert!(stdout.contains("[REDACTED:provider_api_key]"));
    assert!(!stdout.contains(secret));
    assert!(!stdout.contains(foreign.as_str()));
    assert!(!stdout.contains(hidden.as_str()));
    assert!(!stdout.contains("FOREIGN_PRIVATE_TEXT"));
    assert!(!stdout.contains("HIDDEN_PRIVATE_TEXT"));
    let db = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    assert_eq!(db.messages(&prior).unwrap().len(), 1);
    assert_eq!(
        db.reel(&Default::default(), &Default::default())
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn opting_in_without_a_saved_database_stops_before_the_model_or_a_write() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = home.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Must not run."}]}).to_string(),
    )
    .unwrap();
    let output = run(home.path(), &project, &script, &["--allow-history-search"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no saved conversation database"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Must not run."));
    assert!(!home.path().join("recode-home").exists());
}

#[test]
fn saved_conversation_can_resume_with_explicit_history_search() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let db = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let root = project
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let prior = db
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "fixture"),
        ))
        .unwrap()
        .id;
    db.append_message(&prior, &Message::user("retry EARLIER_WORK"))
        .unwrap();
    drop(db);
    let first_script = home.path().join("first.json");
    fs::write(
        &first_script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"First done."}]}).to_string(),
    )
    .unwrap();
    let first = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(&project)
        .env_clear()
        .env("HOME", home.path())
        .env("RECODE_HOME", home.path().join("recode-home"))
        .args(["--model", "fixture", "--mock"])
        .arg(&first_script)
        .args(["-x", "retry current conversation"])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stderr = String::from_utf8_lossy(&first.stderr);
    let current = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")?
                .strip_suffix(']')
        })
        .unwrap();
    let next_script = home.path().join("next.json");
    fs::write(
        &next_script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"find_takes", "input":{"query":"retry"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let resumed = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(&project)
        .env_clear()
        .env("HOME", home.path())
        .env("RECODE_HOME", home.path().join("recode-home"))
        .args(["--model", "fixture", "--stream-json", "--resume", current])
        .args(["--allow-history-search", "--mock"])
        .arg(&next_script)
        .args(["-x", "Find prior retry work"])
        .output()
        .unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let events: Vec<serde_json::Value> = std::str::from_utf8(&resumed.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let result = events
        .iter()
        .find(|event| event["tool"]["name"] == "find_takes")
        .unwrap()["message"]["content"][0]["content"]
        .as_str()
        .unwrap();
    assert!(result.contains(prior.as_str()));
    assert!(result.contains("EARLIER_WORK"));
    assert!(!result.contains(current));
}
