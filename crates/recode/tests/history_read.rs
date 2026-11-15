use recode_core::{Block, Gain, Message, ModelRef};
use recode_store::{NewTake, Store};
use serde_json::{Value, json};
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
        .args(["-x", "Read the earlier work"])
        .output()
        .unwrap()
}

#[test]
fn reading_a_prior_take_needs_separate_opt_in_and_omits_private_tool_traffic() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let root = project
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let take = store
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "model"),
        ))
        .unwrap()
        .id;
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    store
        .append_message(&take, &Message::user(format!("Earlier plan {secret}")))
        .unwrap();
    store
        .append_message(&take, &Message::harness("PRIVATE_GUIDANCE"))
        .unwrap();
    store
        .append_message(
            &take,
            &Message::assistant(vec![
                Block::text("Earlier result"),
                Block::Thinking {
                    text: "PRIVATE_THINKING".into(),
                },
                Block::ToolCall {
                    id: "call-1".into(),
                    name: "execute_command".into(),
                    input: json!({"command":"PRIVATE_TOOL_INPUT"}),
                },
            ]),
        )
        .unwrap();
    store
        .append_message(
            &take,
            &Message::tool_results(vec![Block::tool_result_text(
                "call-1",
                "PRIVATE_TOOL_RESULT",
                false,
            )]),
        )
        .unwrap();
    drop(store);
    let script = home.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"playback_take", "input":{"take":take.as_str()}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let search_only = run(home.path(), &project, &script, &["--allow-history-search"]);
    assert!(!String::from_utf8_lossy(&search_only.stdout).contains("Earlier plan"));

    let enabled = run(
        home.path(),
        &project,
        &script,
        &[
            "--allow-history-search",
            "--allow-history-read",
            "--gate",
            "ask",
        ],
    );
    assert!(
        enabled.status.success(),
        "{}",
        String::from_utf8_lossy(&enabled.stderr)
    );
    let events: Vec<Value> = std::str::from_utf8(&enabled.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let event = events
        .iter()
        .find(|event| event["tool"]["name"] == "playback_take")
        .unwrap();
    let raw = event["message"]["content"][0]["content"].as_str().unwrap();
    let page: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(page["format"], "recode-take-playback@v1");
    assert_eq!(page["take"], take.as_str());
    assert_eq!(page["messages"].as_array().unwrap().len(), 2);
    assert!(raw.contains("Earlier plan"));
    assert!(raw.contains("Earlier result"));
    assert!(raw.contains("[REDACTED:provider_api_key]"));
    assert!(!raw.contains(secret));
    assert!(!raw.contains("PRIVATE_GUIDANCE"));
    assert!(!raw.contains("PRIVATE_THINKING"));
    assert!(!raw.contains("PRIVATE_TOOL_INPUT"));
    assert!(!raw.contains("PRIVATE_TOOL_RESULT"));
    assert_eq!(
        Store::open(home.path().join("recode-home/data/recode.db"))
            .unwrap()
            .messages(&take)
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn history_read_requires_explicit_search_opt_in() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = home.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Must not run."}]}).to_string(),
    )
    .unwrap();
    let output = run(home.path(), &project, &script, &["--allow-history-read"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--allow-history-search"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Must not run."));
    assert!(!home.path().join("recode-home").exists());
}

#[test]
fn resumed_conversation_can_enable_project_history_reading() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let root = project
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let prior = store
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "fixture"),
        ))
        .unwrap()
        .id;
    store
        .append_message(&prior, &Message::user("Earlier work to read."))
        .unwrap();
    drop(store);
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
        .args(["-x", "Start current work"])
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
            {"tool_calls":[{"name":"playback_take", "input":{"take":prior.as_str()}}]},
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
        .args(["--allow-history-search", "--allow-history-read", "--mock"])
        .arg(&next_script)
        .args(["-x", "Read earlier work"])
        .output()
        .unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let events: Vec<Value> = std::str::from_utf8(&resumed.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let result = events
        .iter()
        .find(|event| event["tool"]["name"] == "playback_take")
        .unwrap()["message"]["content"][0]["content"]
        .as_str()
        .unwrap();
    assert!(result.contains(prior.as_str()));
    assert!(result.contains("Earlier work to read."));
}
