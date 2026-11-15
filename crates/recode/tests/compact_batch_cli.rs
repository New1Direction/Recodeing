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

fn script(home: &Path, value: Value) -> PathBuf {
    let path = home.join("paged-mock.json");
    fs::write(&path, value.to_string()).unwrap();
    path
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
fn paged_draft_covers_a_large_context_and_remains_review_only() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let mut messages: Vec<_> = (0..520)
        .map(|number| Message::user(format!("work item {number:03}")))
        .collect();
    messages[300] = Message::user(format!("Private fixture {secret}"));
    store.append_messages(&id, &messages).unwrap();
    let before = store.messages(&id).unwrap();
    let page = command(
        home.path(),
        &project,
        &["compact", "page", &take, "--limit", "1"],
    )
    .output()
    .unwrap();
    let revision = report(&page)["context_revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let plan_output = command(
        home.path(),
        &project,
        &[
            "compact",
            "plan-paged",
            &take,
            "--context-revision-id",
            &revision,
        ],
    )
    .output()
    .unwrap();
    let plan = report(&plan_output);
    assert_eq!(plan["format"], "recode-compaction-paged-plan@v1");
    assert_eq!(plan["planned_requests"], 18);
    assert_eq!(plan["requested_output_tokens"], 17 * 1024 + 4096);
    assert!(plan["chunk_system"].as_str().unwrap().contains("untrusted"));
    assert!(plan["merge_system"].as_str().unwrap().contains("untrusted"));
    assert!(plan_output.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&plan_output.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&plan_output.stdout).contains("work item"));
    let plan_id = plan["plan_id"].as_str().unwrap().to_owned();
    let mock = script(
        home.path(),
        json!({"format":"recode-mock@v1", "rules":[
            {"user_contains":secret,"reply":{"text":"SECRET_ESCAPED"}},
            {"user_contains":"MERGE_PAGED_SUMMARIES","reply":{"text":format!("Final reviewed draft. {secret}"),"usage":{"input":5,"output":1}}},
            {"user_contains":"SUMMARIZE_CONTEXT_PAGE","reply":{"text":"Page evidence.","usage":{"input":2,"output":1}}}
        ]}),
    );
    let output = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--max-requests",
            "18",
            "--context-revision-id",
            &revision,
            "--plan-id",
            &plan_id,
        ],
    )
    .output()
    .unwrap();
    let result = report(&output);
    assert_eq!(result["format"], "recode-compaction-paged-draft@v1");
    assert_eq!(result["requests_used"], 18);
    assert_eq!(result["requested_output_tokens"], 17 * 1024 + 4096);
    assert_eq!(result["context_revision_id"], revision);
    assert_eq!(result["context_revision_id_supplied"], true);
    assert_eq!(result["plan_id"], plan_id);
    assert_eq!(result["plan_id_supplied"], true);
    assert_eq!(result["source_redacted"], true);
    assert_eq!(result["model_output_redacted"], true);
    assert_eq!(result["usage"]["input"], 39);
    assert_eq!(result["usage"]["output"], 18);
    assert!(result["usage"]["cache_read"].is_null());
    assert_eq!(result["actual_cost"], "unknown");
    let pages = result["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 17);
    let mut scanned = 0u64;
    for page in pages {
        assert_eq!(page["offset"], scanned);
        scanned += page["scanned_messages"].as_u64().unwrap();
    }
    assert_eq!(scanned, before.len() as u64);
    assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("SECRET_ESCAPED"));
    assert_eq!(store.messages(&id).unwrap(), before);
    assert!(store.bounces(&id).unwrap().is_empty());

    fs::write(
        project.join("summary.md"),
        result["review"]["summary"].as_str().unwrap(),
    )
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
            result["review"]["review_id"].as_str().unwrap(),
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
}

#[test]
fn page_summary_credentials_are_redacted_before_the_merge_request() {
    let (home, project, take) = setup();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let mock = script(
        home.path(),
        json!({"format":"recode-mock@v1",
            "rules":[{"user_contains":secret,"reply":{"text":"SECRET_ESCAPED"}}],
            "steps":[{"text":format!("Page data {secret}")},{"text":"Merged draft."}]
        }),
    );
    let output = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--max-requests",
            "2",
        ],
    )
    .output()
    .unwrap();
    let result = report(&output);
    assert_eq!(result["review"]["summary"], "Merged draft.");
    assert_eq!(result["model_output_redacted"], true);
    assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("SECRET_ESCAPED"));
    assert!(
        result["pages"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("[REDACTED:")
    );
}

#[test]
fn pages_without_model_visible_content_do_not_consume_requests() {
    let (home, project, take) = setup();
    let plan = report(
        &command(
            home.path(),
            &project,
            &["compact", "plan-paged", &take, "--page-size", "1"],
        )
        .output()
        .unwrap(),
    );
    assert_eq!(plan["planned_requests"], 3);
    assert_eq!(plan["pages"][1]["will_request"], false);
    assert!(plan["pages"][1]["encoded_prompt_bytes"].is_null());
    let mock = script(
        home.path(),
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First page."}, {"text":"Third page."}, {"text":"Merged draft."}
        ]}),
    );
    let output = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--page-size",
            "1",
            "--max-requests",
            "3",
        ],
    )
    .output()
    .unwrap();
    let result = report(&output);
    assert_eq!(result["requests_used"], 3);
    assert_eq!(result["pages"].as_array().unwrap().len(), 3);
    assert!(result["pages"][1]["summary"].is_null());
    assert_eq!(result["pages"][1]["omitted_messages"], 1);
    assert_eq!(result["review"]["summary"], "Merged draft.");
}

#[test]
fn request_limits_and_stale_revision_fail_before_provider_setup() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let page = command(
        home.path(),
        &project,
        &["compact", "page", &take, "--limit", "1"],
    )
    .output()
    .unwrap();
    let revision = report(&page)["context_revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let missing = home.path().join("must-not-be-opened.json");
    let invalid_plan = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--max-requests",
            "33",
            "--plan-id",
            "pd1_invalid",
        ],
    )
    .output()
    .unwrap();
    assert!(!invalid_plan.status.success());
    assert!(String::from_utf8_lossy(&invalid_plan.stderr).contains("plan ID is invalid"));
    assert!(!String::from_utf8_lossy(&invalid_plan.stderr).contains("mock script"));
    let plan = report(
        &command(
            home.path(),
            &project,
            &["compact", "plan-paged", &take, "--page-size", "1"],
        )
        .output()
        .unwrap(),
    );
    let plan_id = plan["plan_id"].as_str().unwrap().to_owned();
    let changed_layout = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--page-size",
            "2",
            "--max-requests",
            "33",
            "--plan-id",
            &plan_id,
        ],
    )
    .output()
    .unwrap();
    assert!(!changed_layout.status.success());
    assert!(String::from_utf8_lossy(&changed_layout.stderr).contains("plan no longer matches"));
    assert!(!String::from_utf8_lossy(&changed_layout.stderr).contains("mock script"));
    let no_limit = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
        ],
    )
    .output()
    .unwrap();
    assert!(!no_limit.status.success());
    assert!(String::from_utf8_lossy(&no_limit.stderr).contains("--max-requests"));
    assert!(!String::from_utf8_lossy(&no_limit.stderr).contains("mock script"));
    let limited = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--page-size",
            "1",
            "--max-requests",
            "2",
        ],
    )
    .output()
    .unwrap();
    assert!(!limited.status.success());
    assert!(String::from_utf8_lossy(&limited.stderr).contains("exceeding the supplied limit"));
    assert!(!String::from_utf8_lossy(&limited.stderr).contains("mock script"));

    store
        .append_message(&id, &Message::user("New work."))
        .unwrap();
    let stale_plan = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--page-size",
            "1",
            "--max-requests",
            "33",
            "--plan-id",
            &plan_id,
        ],
    )
    .output()
    .unwrap();
    assert!(!stale_plan.status.success());
    assert!(String::from_utf8_lossy(&stale_plan.stderr).contains("plan no longer matches"));
    assert!(!String::from_utf8_lossy(&stale_plan.stderr).contains("mock script"));
    let stale = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--max-requests",
            "33",
            "--context-revision-id",
            &revision,
        ],
    )
    .output()
    .unwrap();
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("revision no longer matches"));
    assert!(!String::from_utf8_lossy(&stale.stderr).contains("mock script"));
    assert!(store.bounces(&id).unwrap().is_empty());
}

#[test]
fn too_many_source_pages_are_rejected_before_provider_setup() {
    let (home, project, take) = setup();
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    let messages: Vec<_> = (0..1025)
        .map(|number| Message::user(format!("work item {number}")))
        .collect();
    store.append_messages(&id, &messages).unwrap();
    let missing = home.path().join("must-not-be-opened.json");
    let output = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            missing.to_str().unwrap(),
            "--max-requests",
            "33",
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("32-page"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("mock script"));
    assert!(store.bounces(&id).unwrap().is_empty());
}

#[test]
fn oversized_page_summary_stops_without_truncation_or_more_requests() {
    let (home, project, take) = setup();
    let mock = script(
        home.path(),
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"x".repeat(8 * 1024)}, {"text":"Must not continue."}
        ]}),
    );
    let output = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--page-size",
            "1",
            "--max-requests",
            "5",
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("8 KiB"));
    assert!(!stderr.contains("request 2 of"));
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    assert!(
        store
            .bounces(&store.resolve_take(&take).unwrap().id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn unsupported_model_tool_call_stops_without_applying_or_running_it() {
    let (home, project, take) = setup();
    let mock = script(
        home.path(),
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First page."},
            {"tool_calls":[{"name":"write_file", "input":{"path":"must-not-exist", "content":"bad"}}]}
        ]}),
    );
    let output = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--page-size",
            "1",
            "--max-requests",
            "5",
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!project.join("must-not-exist").exists());
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    assert!(
        store
            .bounces(&store.resolve_take(&take).unwrap().id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn change_during_a_page_request_stops_before_the_next_request() {
    let (home, project, take) = setup();
    let mock = script(
        home.path(),
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First page.", "delay_ms":1000}, {"text":"Must not continue."}
        ]}),
    );
    let mut child = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--page-size",
            "1",
            "--max-requests",
            "5",
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut first = String::new();
    stderr.read_line(&mut first).unwrap();
    assert!(first.contains("request 1 of"));
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    store
        .append_message(&id, &Message::user("Concurrent work."))
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(rest.contains("changed"));
    assert!(!rest.contains("request 2 of"));
    assert!(store.bounces(&id).unwrap().is_empty());
}

#[test]
fn change_during_final_merge_discards_the_draft() {
    let (home, project, take) = setup();
    let mock = script(
        home.path(),
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"Page."}, {"text":"Stale merge.", "delay_ms":1000}
        ]}),
    );
    let mut child = command(
        home.path(),
        &project,
        &[
            "compact",
            "draft-paged",
            &take,
            "--model",
            "fixture",
            "--mock",
            mock.to_str().unwrap(),
            "--max-requests",
            "2",
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut first = String::new();
    let mut second = String::new();
    stderr.read_line(&mut first).unwrap();
    stderr.read_line(&mut second).unwrap();
    assert!(first.contains("request 1 of"));
    assert!(second.contains("merging page summaries"));
    let store = Store::open(home.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(&take).unwrap().id;
    store
        .append_message(&id, &Message::user("Concurrent work."))
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(rest.contains("changed"));
    assert!(store.bounces(&id).unwrap().is_empty());
}
