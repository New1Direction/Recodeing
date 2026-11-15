#![cfg(unix)]

use recode_core::{Block, Gain, Message, MessageKind, ModelRef};
use recode_store::{NewTake, Store};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn command(home: &Path, project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .output()
        .unwrap()
}

fn setup() -> (tempfile::TempDir, PathBuf, String) {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = home.path().join("initial.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Earlier reply."}]}).to_string(),
    )
    .unwrap();
    let result = command(
        home.path(),
        &project,
        &[
            "--model",
            "fixture",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Earlier request",
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stderr = String::from_utf8(result.stderr).unwrap();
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

fn page(home: &Path, project: &Path, take: &str, cursor: Option<&str>, limit: &str) -> Output {
    let mut args = vec!["compact", "page", take, "--limit", limit];
    if let Some(cursor) = cursor {
        args.extend(["--cursor", cursor]);
    }
    command(home, project, &args)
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
fn pages_cover_context_larger_than_the_single_draft_limit() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let messages: Vec<_> = (0..520)
        .map(|number| Message::user(format!("work item {number:03}")))
        .collect();
    store.append_messages(&id, &messages).unwrap();
    let before = store.messages(&id).unwrap();
    let source = command(home.path(), &project, &["compact", "source", &take]);
    assert!(!source.status.success());
    assert!(String::from_utf8_lossy(&source.stderr).contains("draft limits"));

    let mut cursor = None;
    let mut scanned = 0u64;
    let mut pages = 0;
    let mut saw_last = false;
    let mut revision_id: Option<String> = None;
    loop {
        let output = page(home.path(), &project, &take, cursor.as_deref(), "32");
        let result = report(&output);
        assert_eq!(result["format"], "recode-compaction-page@v1");
        assert!(result["source"].is_string());
        let current_revision_id = result["context_revision_id"].as_str().unwrap();
        if let Some(expected) = &revision_id {
            assert_eq!(current_revision_id, expected.as_str());
        } else {
            revision_id = Some(current_revision_id.to_owned());
        }
        assert!(output.stderr.is_empty());
        assert_eq!(result["offset"], scanned);
        assert_eq!(result["context_messages"], before.len());
        let count = result["scanned_messages"].as_u64().unwrap();
        assert!((1..=32).contains(&count));
        scanned += count;
        pages += 1;
        saw_last |= result["source"].to_string().contains("work item 519");
        cursor = result["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
        assert!(pages <= 20);
    }
    assert_eq!(scanned, before.len() as u64);
    assert!(pages > 1);
    assert!(saw_last);
    assert_eq!(store.messages(&id).unwrap(), before);
    assert!(store.bounces(&id).unwrap().is_empty());
    fs::write(
        project.join("summary.md"),
        "A reviewed summary of the pages.",
    )
    .unwrap();
    let revision_id = revision_id.unwrap();
    let inspect = command(
        home.path(),
        &project,
        &[
            "compact",
            "inspect",
            &take,
            "--summary-file",
            "summary.md",
            "--context-revision-id",
            &revision_id,
        ],
    );
    report(&inspect);
    store
        .append_message(&id, &Message::user("Work after reviewing pages."))
        .unwrap();
    let stale = command(
        home.path(),
        &project,
        &[
            "compact",
            "inspect",
            &take,
            "--summary-file",
            "summary.md",
            "--context-revision-id",
            &revision_id,
        ],
    );
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("revision no longer matches"));
    assert!(store.bounces(&id).unwrap().is_empty());
}

#[test]
fn pages_redact_tool_evidence_and_reject_changed_or_wrong_cursors() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let secret_key_one = "sk-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let secret_key_two = "sk-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let tool = Message::assistant(vec![
        Block::Thinking {
            text: "PRIVATE_THOUGHT".into(),
        },
        Block::ToolCall {
            id: "call-1".into(),
            name: "read_file".into(),
            input: json!({"path":"safe.txt", "api_key":secret, (secret_key_one):"FIRST_EVIDENCE", (secret_key_two):"SECOND_EVIDENCE"}),
        },
    ]);
    store.append_message(&id, &tool).unwrap();
    store
        .append_message(
            &id,
            &Message::user_blocks(vec![Block::tool_result_text(
                "call-1",
                format!("Tool result {secret}"),
                false,
            )])
            .with_kind(MessageKind::ToolResults),
        )
        .unwrap();
    let mut cursor = None;
    let mut rendered = String::new();
    loop {
        let output = page(home.path(), &project, &take, cursor.as_deref(), "2");
        let result = report(&output);
        rendered.push_str(&String::from_utf8_lossy(&output.stdout));
        cursor = result["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert!(rendered.contains("safe.txt"));
    assert!(rendered.contains("Tool result"));
    assert!(rendered.contains("FIRST_EVIDENCE"));
    assert!(rendered.contains("SECOND_EVIDENCE"));
    assert!(!rendered.contains(secret));
    assert!(!rendered.contains(secret_key_one));
    assert!(!rendered.contains(secret_key_two));
    assert!(!rendered.contains("PRIVATE_THOUGHT"));

    let first = report(&page(home.path(), &project, &take, None, "1"));
    let cursor = first["next_cursor"].as_str().unwrap();
    let root = project.canonicalize().unwrap().to_str().unwrap().to_owned();
    let other = store
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "fixture"),
        ))
        .unwrap()
        .id;
    let wrong = page(home.path(), &project, other.as_str(), Some(cursor), "1");
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("different conversation"));
    store
        .append_message(&id, &Message::user("Concurrent work."))
        .unwrap();
    let stale = page(home.path(), &project, &take, Some(cursor), "1");
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("changed"));
    let invalid = page(home.path(), &project, &take, Some("cp1_bad"), "1");
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid source page cursor"));
    assert!(store.bounces(&id).unwrap().is_empty());
}

#[test]
fn an_oversized_next_message_is_never_silently_skipped() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    store
        .append_message(&id, &Message::user("x".repeat(256 * 1024)))
        .unwrap();
    let first = report(&page(home.path(), &project, &take, None, "32"));
    let cursor = first["next_cursor"].as_str().unwrap();
    let next = page(home.path(), &project, &take, Some(cursor), "32");
    assert!(!next.status.success());
    assert!(next.stdout.is_empty());
    assert!(String::from_utf8_lossy(&next.stderr).contains("page"));
    assert!(store.bounces(&id).unwrap().is_empty());
}
