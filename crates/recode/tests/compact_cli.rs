#![cfg(unix)]

use recode_agent::Agent;
use recode_core::{Gain, Message, MessageKind, ModelRef, RunId};
use recode_llm::{MockProvider, MockStep};
use recode_store::{NewTake, Store};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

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
    let script = home.path().join("mock.json");
    fs::write(
        &script,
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
            script.to_str().unwrap(),
            "-x",
            "Earlier request",
        ],
    );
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

fn inspect(home: &Path, project: &Path, take: &str, summary: &str) -> Output {
    command(
        home,
        project,
        &["compact", "inspect", take, "--summary-file", summary],
    )
}

fn apply(home: &Path, project: &Path, take: &str, summary: &str, review_id: &str) -> Output {
    command(
        home,
        project,
        &[
            "compact",
            "apply",
            take,
            "--summary-file",
            summary,
            "--review-id",
            review_id,
        ],
    )
}

fn report(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
async fn reviewed_compaction_preserves_history_and_guidance_on_resume() {
    let (home, project, take) = setup();
    let path = home.path().join("recode-home/data/recode.db");
    let store = Store::open(&path).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let before = store.messages(&id).unwrap();
    let original_guidance = before
        .iter()
        .find(|entry| entry.message.meta.kind == MessageKind::Harness)
        .unwrap()
        .message
        .text();
    drop(store);
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    fs::write(
        project.join("summary.md"),
        format!("Earlier work completed. {secret}"),
    )
    .unwrap();
    let inspected = inspect(home.path(), &project, &take, "summary.md");
    let inspection = report(&inspected);
    assert_eq!(inspection["format"], "recode-compaction-review@v1");
    assert_eq!(inspection["take"], take);
    assert!(
        inspection["summary"]
            .as_str()
            .unwrap()
            .contains("[REDACTED:provider_api_key]")
    );
    assert!(!String::from_utf8_lossy(&inspected.stdout).contains(secret));
    let review_id = inspection["review_id"].as_str().unwrap();
    let applied = apply(home.path(), &project, &take, "summary.md", review_id);
    let result = report(&applied);
    assert_eq!(result["format"], "recode-compaction-result@v1");
    assert_eq!(result["guidance_preserved"], 1);
    assert!(result["before_tokens"].is_null());
    assert!(result["after_tokens"].is_null());
    let repeated = apply(home.path(), &project, &take, "summary.md", review_id);
    assert!(!repeated.status.success());
    let store = Arc::new(Store::open(&path).unwrap());
    assert_eq!(store.bounces(&id).unwrap().len(), 1);
    let all = store.messages(&id).unwrap();
    assert_eq!(&all[..before.len()], before.as_slice());
    assert_eq!(all.len(), before.len() + 2);
    let context = store.context(&id).unwrap();
    assert_eq!(context.len(), 2);
    assert_eq!(context[0].message.meta.kind, MessageKind::BounceSummary);
    assert!(
        context[0]
            .message
            .text()
            .contains("Earlier work completed.")
    );
    assert!(!context[0].message.text().contains(secret));
    assert_eq!(context[1].message.text(), original_guidance);

    fs::write(project.join("AGENTS.md"), "NEW_GUIDANCE_MUST_NOT_LOAD").unwrap();
    let resume_script = home.path().join("resume.json");
    fs::write(
        &resume_script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"CLI resumed."}]}).to_string(),
    )
    .unwrap();
    let resumed = command(
        home.path(),
        &project,
        &[
            "--model",
            "fixture",
            "--resume",
            &take,
            "--mock",
            resume_script.to_str().unwrap(),
            "-x",
            "Continue",
        ],
    );
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(!format!("{:?}", store.context(&id).unwrap()).contains("NEW_GUIDANCE_MUST_NOT_LOAD"));

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Continued.")],
    ));
    let mut agent = Agent::new(provider.clone(), "fixture", &project, home.path()).unwrap();
    agent.attach_store(store, Some(take)).await.unwrap();
    agent.turn("Continue", |_| {}).await.unwrap();
    let request = &provider.requests()[0];
    assert_eq!(request.messages[0].meta.kind, MessageKind::BounceSummary);
    assert_eq!(request.messages[1].meta.kind, MessageKind::Harness);
    assert!(format!("{request:?}").contains("Earlier work completed."));
    assert!(!format!("{request:?}").contains(secret));
}

#[test]
fn review_id_rejects_changed_summary_or_conversation_without_mutation() {
    let (home, project, take) = setup();
    fs::write(project.join("summary.md"), "Original summary.").unwrap();
    let inspection = report(&inspect(home.path(), &project, &take, "summary.md"));
    let id = inspection["review_id"].as_str().unwrap().to_owned();
    fs::write(project.join("summary.md"), "Changed summary.").unwrap();
    let changed = apply(home.path(), &project, &take, "summary.md", &id);
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("review"));
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let take_id = store.resolve_take(&take).unwrap().id;
    assert!(store.bounces(&take_id).unwrap().is_empty());
    drop(store);

    let inspection = report(&inspect(home.path(), &project, &take, "summary.md"));
    let id = inspection["review_id"].as_str().unwrap().to_owned();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    store
        .append_message(&take_id, &Message::user("Concurrent work."))
        .unwrap();
    drop(store);
    let stale = apply(home.path(), &project, &take, "summary.md", &id);
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("review"));
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    assert!(store.bounces(&take_id).unwrap().is_empty());
    assert!(
        store
            .messages(&take_id)
            .unwrap()
            .last()
            .unwrap()
            .message
            .text()
            .contains("Concurrent work.")
    );
}

#[tokio::test]
async fn a_session_opened_before_compaction_must_reopen_before_calling_a_model() {
    let (home, project, take) = setup();
    let store = Arc::new(Store::open(home.path().join("recode-home/data/recode.db")).unwrap());
    let stale_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Must not be called.")],
    ));
    let mut stale = Agent::new(stale_provider.clone(), "fixture", &project, home.path()).unwrap();
    stale
        .attach_store(store.clone(), Some(take.clone()))
        .await
        .unwrap();

    fs::write(project.join("summary.md"), "Reviewed work.").unwrap();
    let inspection = report(&inspect(home.path(), &project, &take, "summary.md"));
    report(&apply(
        home.path(),
        &project,
        &take,
        "summary.md",
        inspection["review_id"].as_str().unwrap(),
    ));
    let error = stale.turn("Continue", |_| {}).await.unwrap_err();
    assert!(error.to_string().contains("reopen"));
    assert!(stale_provider.requests().is_empty());

    let fresh_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Continued.")],
    ));
    let mut fresh = Agent::new(fresh_provider.clone(), "fixture", &project, home.path()).unwrap();
    fresh.attach_store(store, Some(take)).await.unwrap();
    fresh.turn("Continue", |_| {}).await.unwrap();
    assert_eq!(
        fresh_provider.requests()[0].messages[0].meta.kind,
        MessageKind::BounceSummary
    );
}

#[test]
fn compaction_rejects_active_work_cross_project_and_missing_guidance() {
    let (home, project, take) = setup();
    fs::write(project.join("summary.md"), "Summary.").unwrap();
    let other = home.path().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("summary.md"), "Summary.").unwrap();
    let foreign = inspect(home.path(), &other, &take, "summary.md");
    assert!(!foreign.status.success());
    assert!(String::from_utf8_lossy(&foreign.stderr).contains("project"));

    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let run = RunId::new();
    store.start_run(&id, &run).unwrap();
    let active = inspect(home.path(), &project, &take, "summary.md");
    assert!(!active.status.success());
    assert!(String::from_utf8_lossy(&active.stderr).contains("active"));
    assert!(store.bounces(&id).unwrap().is_empty());
    let root = project
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let no_guidance = store
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "fixture"),
        ))
        .unwrap()
        .id;
    store
        .append_message(&no_guidance, &Message::user("Some work."))
        .unwrap();
    let missing = inspect(home.path(), &project, no_guidance.as_str(), "summary.md");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("guidance snapshot"));
    assert!(store.bounces(&no_guidance).unwrap().is_empty());
}

#[test]
fn compaction_refuses_credentials_in_preserved_guidance() {
    let (home, project, _) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let root = project.canonicalize().unwrap().to_str().unwrap().to_owned();
    let id = store
        .create_take(&NewTake::new(
            &root,
            &root,
            Gain::Warm,
            ModelRef::new("mock", "fixture"),
        ))
        .unwrap()
        .id;
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    store
        .append_message(
            &id,
            &Message::user(format!("[Recodeing guidance snapshot]\n{secret}"))
                .with_kind(MessageKind::Harness),
        )
        .unwrap();
    fs::write(project.join("summary.md"), "Summary.").unwrap();
    let result = inspect(home.path(), &project, id.as_str(), "summary.md");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("recognized credentials"));
    assert!(!String::from_utf8_lossy(&result.stderr).contains(secret));
    assert!(!String::from_utf8_lossy(&result.stdout).contains(secret));
    assert!(store.bounces(&id).unwrap().is_empty());
    assert_eq!(store.messages(&id).unwrap().len(), 1);
}

#[test]
fn compaction_refuses_invalid_summary_files_without_mutation() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let before = store.messages(&id).unwrap();
    for content in [Vec::new(), vec![b'x'; 64 * 1024 + 1], vec![0xff]] {
        fs::write(project.join("summary.md"), content).unwrap();
        let result = inspect(home.path(), &project, &take, "summary.md");
        assert!(!result.status.success());
        assert_eq!(store.messages(&id).unwrap(), before);
        assert!(store.bounces(&id).unwrap().is_empty());
    }
}

#[test]
fn summary_path_does_not_follow_links_or_escape_the_project() {
    use std::os::unix::fs::symlink;
    let (home, project, take) = setup();
    let outside = home.path().join("outside.md");
    fs::write(&outside, "PRIVATE_OUTSIDE_CONTENT").unwrap();
    symlink(&outside, project.join("link.md")).unwrap();
    fs::hard_link(&outside, project.join("hard.md")).unwrap();
    for path in ["link.md", "hard.md", "../outside.md"] {
        let output = inspect(home.path(), &project, &take, path);
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stdout).contains("PRIVATE_OUTSIDE_CONTENT"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE_OUTSIDE_CONTENT"));
    }
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    assert!(store.bounces(&id).unwrap().is_empty());
}
