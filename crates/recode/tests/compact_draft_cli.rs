#![cfg(unix)]

use recode_core::Message;
use recode_store::Store;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn command(home: &Path, project: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(args);
    command
}

fn setup() -> (tempfile::TempDir, PathBuf, String) {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let initial = home.path().join("initial.json");
    fs::write(
        &initial,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Earlier reply."}]}).to_string(),
    )
    .unwrap();
    let output = command(
        home.path(),
        &project,
        &[
            "--model",
            "fixture",
            "--mock",
            initial.to_str().unwrap(),
            "-x",
            "Earlier request",
        ],
    )
    .output()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    let take = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")?
                .strip_suffix(']')
        })
        .unwrap()
        .to_owned();
    (home, project, take)
}

fn script(home: &Path, step: Value) -> PathBuf {
    let path = home.join("draft.json");
    fs::write(
        &path,
        json!({"format":"recode-mock@v1", "steps":[step]}).to_string(),
    )
    .unwrap();
    path
}

fn draft(home: &Path, project: &Path, take: &str, script: &Path) -> Output {
    command(
        home,
        project,
        &[
            "compact",
            "draft",
            take,
            "--model",
            "fixture",
            "--mock",
            script.to_str().unwrap(),
        ],
    )
    .output()
    .unwrap()
}

fn report(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn reviewed_model_draft_applies_only_after_explicit_review() {
    let (home, project, take) = setup();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let mock = script(
        home.path(),
        json!({"text":format!("Earlier work is complete. {secret}")}),
    );
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let before = store.messages(&id).unwrap();
    let output = draft(home.path(), &project, &take, &mock);
    let result = report(&output);
    assert_eq!(result["format"], "recode-compaction-draft@v1");
    assert_eq!(result["model_output_redacted"], true);
    assert_eq!(result["source_review_id_supplied"], false);
    assert!(
        result["source_review_id"]
            .as_str()
            .unwrap()
            .starts_with("cs1_")
    );
    assert_eq!(result["actual_cost"], "unknown");
    assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    assert_eq!(store.messages(&id).unwrap(), before);
    assert!(store.bounces(&id).unwrap().is_empty());

    let summary = result["review"]["summary"].as_str().unwrap();
    let review_id = result["review"]["review_id"].as_str().unwrap();
    fs::write(project.join("summary.md"), summary).unwrap();
    let applied = command(
        home.path(),
        &project,
        &[
            "compact",
            "apply",
            &take,
            "--summary-file",
            "summary.md",
            "--review-id",
            review_id,
        ],
    )
    .output()
    .unwrap();
    report(&applied);
    assert_eq!(
        &store.messages(&id).unwrap()[..before.len()],
        before.as_slice()
    );
    assert_eq!(store.bounces(&id).unwrap().len(), 1);
    assert!(
        store.context(&id).unwrap()[0]
            .message
            .text()
            .contains("Earlier work is complete.")
    );
}

#[test]
fn offline_source_review_binds_the_draft_to_the_reviewed_redacted_input() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    store
        .append_message(
            &id,
            &Message::user(format!("Review retry behavior. {secret}")),
        )
        .unwrap();
    let before = store.messages(&id).unwrap();

    let source = command(home.path(), &project, &["compact", "source", &take])
        .output()
        .unwrap();
    let review = report(&source);
    assert_eq!(review["format"], "recode-compaction-source@v1");
    assert_eq!(review["source_redacted"], true);
    assert!(
        review["prompt"]
            .as_str()
            .unwrap()
            .contains("Review retry behavior.")
    );
    assert!(!String::from_utf8_lossy(&source.stdout).contains(secret));
    assert!(source.stderr.is_empty());
    assert_eq!(store.messages(&id).unwrap(), before);
    assert!(store.bounces(&id).unwrap().is_empty());

    let mock = script(home.path(), json!({"text":"Reviewed draft."}));
    let source_id = review["source_review_id"].as_str().unwrap();
    let valid = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--source-review-id",
            source_id,
        ],
    )
    .output()
    .unwrap();
    let drafted = report(&valid);
    assert_eq!(drafted["review"]["summary"], "Reviewed draft.");
    assert_eq!(drafted["source_review_id"], source_id);
    assert_eq!(drafted["source_review_id_supplied"], true);

    store
        .append_message(&id, &Message::user("Later work."))
        .unwrap();
    let missing = home.path().join("must-not-be-opened.json");
    let stale = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--source-review-id",
            source_id,
        ],
    )
    .output()
    .unwrap();
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("no longer matches"));
    assert!(!String::from_utf8_lossy(&stale.stderr).contains("draft request"));
    assert!(!String::from_utf8_lossy(&stale.stderr).contains("mock script"));
    assert!(store.bounces(&id).unwrap().is_empty());

    let malformed = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--source-review-id",
            "cs1_invalid",
        ],
    )
    .output()
    .unwrap();
    assert!(!malformed.status.success());
    assert!(String::from_utf8_lossy(&malformed.stderr).contains("source review ID is invalid"));
    assert!(!String::from_utf8_lossy(&malformed.stderr).contains("mock script"));
}

#[test]
fn conversation_changed_during_or_after_draft_cannot_be_compacted() {
    let (home, project, take) = setup();
    let mock = script(home.path(), json!({"text":"Stale draft.", "delay_ms":1000}));
    let mut child = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut notice = String::new();
    stderr.read_line(&mut notice).unwrap();
    assert!(notice.contains("draft request"));
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    store
        .append_message(&id, &Message::user("Concurrent work."))
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let mut tail = String::new();
    stderr.read_to_string(&mut tail).unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(tail.contains("changed"));
    assert!(store.bounces(&id).unwrap().is_empty());

    let mock = script(home.path(), json!({"text":"New draft."}));
    let fresh = report(&draft(home.path(), &project, &take, &mock));
    fs::write(
        project.join("summary.md"),
        fresh["review"]["summary"].as_str().unwrap(),
    )
    .unwrap();
    store
        .append_message(&id, &Message::user("More work."))
        .unwrap();
    let applied = command(
        home.path(),
        &project,
        &[
            "compact",
            "apply",
            &take,
            "--summary-file",
            "summary.md",
            "--review-id",
            fresh["review"]["review_id"].as_str().unwrap(),
        ],
    )
    .output()
    .unwrap();
    assert!(!applied.status.success());
    assert!(store.bounces(&id).unwrap().is_empty());
}

#[test]
fn tool_requests_partial_answers_and_provider_errors_never_apply() {
    let (home, project, take) = setup();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let steps = [
        json!({"tool_calls":[{"name":"write_file", "input":{"path":"must-not-exist", "content":"bad"}}]}),
        json!({"text":"partial", "stop":{"reason":"max_tokens"}}),
        json!({"error":{"code":"provider_error", "message":secret}}),
        json!({"text":"x".repeat(64 * 1024 + 1)}),
    ];
    for step in steps {
        let mock = script(home.path(), step);
        let output = draft(home.path(), &project, &take, &mock);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
        assert!(!project.join("must-not-exist").exists());
    }
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    assert!(
        store
            .bounces(&store.resolve_take(&take).unwrap().id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn oversized_source_is_refused_before_provider_setup() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    store
        .append_message(&id, &Message::user("x".repeat(2 * 1024 * 1024)))
        .unwrap();
    let output = draft(
        home.path(),
        &project,
        &take,
        &home.path().join("missing-script.json"),
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("draft limits"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("draft request"));
    assert!(store.bounces(&id).unwrap().is_empty());
}

/// A draft counts no spend, so under a ceiling from the environment it is refused, not sent.
#[test]
fn a_draft_is_not_sent_under_a_spend_ceiling_from_the_environment() {
    let (home, project, take) = setup();
    let mock = script(home.path(), json!({"text":"Reviewed draft."}));
    for (value, code) in [
        ("5000000", "(spend_unmetered)"),
        ("soon", "(spend_ceiling_invalid)"),
    ] {
        let output = command(
            home.path(),
            &project,
            &[
                "compact",
                "draft",
                &take,
                "--model",
                "fixture",
                "--mock",
                mock.to_str().unwrap(),
            ],
        )
        .env("RECODE_MAX_COST_MICRO_USD", value)
        .output()
        .unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{said}");
        assert!(output.stdout.is_empty());
        assert!(
            said.contains("RECODE_MAX_COST_MICRO_USD") && said.contains(code),
            "{said}"
        );
        assert!(!said.contains("draft request"), "it was sent: {said}");
    }
}
