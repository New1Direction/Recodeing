use recode_core::{Block, Gain, Message, ModelRef};
use recode_store::{NewTake, Store};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

mod common;

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = home.path().join("mock.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Done."}]}).to_string(),
    )
    .unwrap();
    (home, project, script)
}

fn store(home: &Path) -> Store {
    Store::open(home.join("recode-home/data/recode.db")).unwrap()
}

fn create_take(db: &Store, project: &Path) -> recode_core::TakeId {
    let root = project
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    db.create_take(&NewTake::new(
        &root,
        &root,
        Gain::Warm,
        ModelRef::new("mock", "model"),
    ))
    .unwrap()
    .id
}

fn run(home: &Path, project: &Path, script: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--stream-json", "--mock"])
        .arg(script)
        .args(common::pinned_modes(extra))
        .args(extra)
        .args(["-x", "Continue the work"])
        .output()
        .unwrap()
}

fn context(output: &Output) -> Value {
    let events: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let user = events
        .iter()
        .find(|event| event["type"] == "user" && event["delivery"].is_string())
        .unwrap();
    let prompt = user["message"]["content"][0]["text"].as_str().unwrap();
    let encoded = prompt.lines().nth(1).unwrap();
    let serialized: String = serde_json::from_str(encoded).unwrap();
    serde_json::from_str(&serialized).unwrap()
}

#[test]
fn explicit_prior_take_becomes_redacted_untrusted_text_without_tool_traffic() {
    let (home, project, script) = setup();
    let db = store(home.path());
    let take = create_take(&db, &project);
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    db.append_message(
        &take,
        &Message::user(format!(
            "The plan uses {secret}.\n{{\"password\":\"hunter2\"}}"
        )),
    )
    .unwrap();
    db.append_message(
        &take,
        &Message::assistant(vec![
            Block::text("The previous result."),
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
    db.append_message(
        &take,
        &Message::user_blocks(vec![Block::tool_result_text(
            "call-1",
            "PRIVATE_TOOL_RESULT",
            false,
        )]),
    )
    .unwrap();
    db.append_message(&take, &Message::harness("PRIVATE_GUIDANCE"))
        .unwrap();
    drop(db);
    let output = run(
        home.path(),
        &project,
        &script,
        &["--no-save", "--context-take", take.as_str()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let snapshot = context(&output);
    assert_eq!(snapshot["format"], "recode-take-context@v1");
    assert_eq!(snapshot["take"], take.as_str());
    assert_eq!(snapshot["truncated"], false);
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 2);
    assert!(snapshot.to_string().contains("The previous result."));
    assert!(snapshot.to_string().contains("[REDACTED:provider_api_key]"));
    assert!(
        snapshot
            .to_string()
            .contains("[REDACTED:json_secret_field]")
    );
    assert!(!snapshot.to_string().contains(secret));
    assert!(!snapshot.to_string().contains("hunter2"));
    assert!(!snapshot.to_string().contains("PRIVATE_TOOL_INPUT"));
    assert!(!snapshot.to_string().contains("PRIVATE_TOOL_RESULT"));
    assert!(!snapshot.to_string().contains("PRIVATE_THINKING"));
    assert!(!snapshot.to_string().contains("PRIVATE_GUIDANCE"));
    assert_eq!(store(home.path()).messages(&take).unwrap().len(), 4);
}

#[test]
fn handoff_requires_an_existing_database_without_creating_one() {
    let (home, project, script) = setup();
    let output = run(
        home.path(),
        &project,
        &script,
        &["--no-save", "--context-take", "tk_nonexistent"],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no saved conversation database"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Done."));
    assert!(!home.path().join("recode-home").exists());
}

#[test]
fn prior_take_must_belong_to_the_current_project_before_a_new_take_is_created() {
    let (home, project, script) = setup();
    let other = home.path().join("other");
    fs::create_dir(&other).unwrap();
    let db = store(home.path());
    let take = create_take(&db, &project);
    db.append_message(&take, &Message::user("PRIVATE_PROJECT_TEXT"))
        .unwrap();
    drop(db);
    let output = run(
        home.path(),
        &other,
        &script,
        &["--context-take", take.as_str()],
    );
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("PRIVATE_PROJECT_TEXT"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Done."));
    assert!(String::from_utf8_lossy(&output.stderr).contains("project"));
    assert_eq!(
        store(home.path())
            .reel(&Default::default(), &Default::default())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn prior_take_uses_a_bounded_recent_window_and_reports_truncation() {
    let (home, project, script) = setup();
    let db = store(home.path());
    let take = create_take(&db, &project);
    db.append_message(&take, &Message::user("oldest-only"))
        .unwrap();
    for number in 0..63 {
        db.append_message(&take, &Message::user(format!("middle-{number}")))
            .unwrap();
    }
    db.append_message(&take, &Message::user("recent-only"))
        .unwrap();
    drop(db);
    let output = run(
        home.path(),
        &project,
        &script,
        &["--no-save", "--context-take", take.as_str()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let snapshot = context(&output);
    assert_eq!(snapshot["truncated"], true);
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 64);
    assert!(!snapshot.to_string().contains("oldest-only"));
    assert!(snapshot.to_string().contains("recent-only"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("truncated"));
}

#[test]
fn oversized_latest_message_fails_before_contacting_a_model() {
    let (home, project, script) = setup();
    let db = store(home.path());
    let take = create_take(&db, &project);
    db.append_message(&take, &Message::user("x".repeat(256 * 1024)))
        .unwrap();
    drop(db);
    let output = run(
        home.path(),
        &project,
        &script,
        &["--context-take", take.as_str()],
    );
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Done."));
    assert!(String::from_utf8_lossy(&output.stderr).contains("limit"));
    assert_eq!(
        store(home.path())
            .reel(&Default::default(), &Default::default())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn encoded_background_cannot_exceed_the_prompt_limit() {
    let (home, project, script) = setup();
    let db = store(home.path());
    let take = create_take(&db, &project);
    // Escapes fit in the stored JSON budget but grow when the snapshot is encoded again.
    db.append_message(&take, &Message::user("\"".repeat(90_000)))
        .unwrap();
    drop(db);
    let output = run(
        home.path(),
        &project,
        &script,
        &["--no-save", "--context-take", take.as_str()],
    );
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Done."));
    assert!(String::from_utf8_lossy(&output.stderr).contains("encoded conversation handoff"));
}

#[test]
fn an_oversized_older_message_is_omitted_with_an_explicit_truncation_notice() {
    let (home, project, script) = setup();
    let db = store(home.path());
    let take = create_take(&db, &project);
    db.append_message(&take, &Message::user("x".repeat(256 * 1024)))
        .unwrap();
    db.append_message(&take, &Message::user("Recent work."))
        .unwrap();
    drop(db);
    let output = run(
        home.path(),
        &project,
        &script,
        &["--no-save", "--context-take", take.as_str()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let snapshot = context(&output);
    assert_eq!(snapshot["truncated"], true);
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 1);
    assert!(snapshot.to_string().contains("Recent work."));
}

#[test]
fn prior_take_is_attached_only_to_the_first_queued_prompt() {
    use std::io::Write;
    let (home, project, script) = setup();
    let db = store(home.path());
    let take = create_take(&db, &project);
    db.append_message(&take, &Message::user("Earlier work."))
        .unwrap();
    drop(db);
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"First done."},{"text":"Second done."}]})
            .to_string(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(&project)
        .env_clear()
        .env("HOME", home.path())
        .env("RECODE_HOME", home.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--no-save", "--stream-input", "--stream-json", "--mock"])
        .arg(&script)
        .args(["--context-take", take.as_str()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let prompts: Vec<&str> = events
        .iter()
        .filter(|event| event["type"] == "user" && event["delivery"].is_string())
        .map(|event| event["message"]["content"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("Earlier work."));
    assert_eq!(prompts[1], "Second");
}

#[test]
fn swarm_roles_receive_redacted_prior_context_and_leave_the_project_unchanged() {
    use recode_core::{MessageKind, Role};
    let (home, project, _) = setup();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let db = store(home.path());
    let take = create_take(&db, &project);
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    db.append_message(
        &take,
        &Message::user(format!("Keep the earlier project style. {secret}")),
    )
    .unwrap();
    drop(db);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(&project)
        .env_clear()
        .env("HOME", home.path())
        .env("RECODE_HOME", home.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(common::pinned_modes(&[]))
        .args(["--swarm", "--swarm-dir"])
        .arg(home.path())
        .arg("--mock")
        .arg(&script)
        .args(["--context-take", take.as_str(), "-x", "Update hello.txt"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let ids: Vec<&str> = stderr
        .lines()
        .filter_map(|line| {
            line.strip_prefix("[saved ")?
                .split_once(" conversation: ")?
                .1
                .strip_suffix(']')
        })
        .collect();
    assert_eq!(ids.len(), 4);
    let db = store(home.path());
    for id in ids {
        let role_take = db.resolve_take(id).unwrap();
        let messages = db.messages(&role_take.id).unwrap();
        let prompt = messages
            .iter()
            .find(|entry| {
                entry.message.role == Role::User && entry.message.meta.kind == MessageKind::Normal
            })
            .unwrap()
            .message
            .text();
        assert!(prompt.contains("Keep the earlier project style."));
        assert!(prompt.contains("Update hello.txt"));
        assert!(prompt.contains("[REDACTED:provider_api_key]"));
        assert!(!prompt.contains(secret));
    }
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn swarm_rejects_an_oversized_handoff_before_creating_a_new_take() {
    let (home, project, _) = setup();
    let db = store(home.path());
    let take = create_take(&db, &project);
    db.append_message(&take, &Message::user("x".repeat(16 * 1024)))
        .unwrap();
    drop(db);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(&project)
        .env_clear()
        .env("HOME", home.path())
        .env("RECODE_HOME", home.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(common::pinned_modes(&[]))
        .args(["--swarm", "--swarm-dir"])
        .arg(home.path())
        .arg("--mock")
        .arg(&script)
        .args(["--context-take", take.as_str(), "-x", "Update hello.txt"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("exceeds 16 KiB"));
    assert!(output.stdout.is_empty());
    assert_eq!(
        store(home.path())
            .reel(&Default::default(), &Default::default())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn prior_take_cannot_be_mixed_with_a_context_file_or_resume() {
    let (home, project, script) = setup();
    let conflict = run(
        home.path(),
        &project,
        &script,
        &["--context-take", "tk_fake", "--context-file", "missing"],
    );
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("cannot be used with"));
    let resume = run(
        home.path(),
        &project,
        &script,
        &["--context-take", "tk_fake", "--resume", "tk_fake"],
    );
    assert!(!resume.status.success());
    assert!(String::from_utf8_lossy(&resume.stderr).contains("cannot be used with"));
}
