use serde_json::json;
use std::fs;
use std::path::Path;
use tokio::process::Command;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

fn command(home: &Path, project: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin");
    command
}

#[tokio::test]
async fn local_chat_runs_a_tool_turn_against_a_scripted_loopback_server() {
    let first = json!({"model":"fixture-model", "choices":[{"index":0,"finish_reason":"tool_calls",
    "message":{"role":"assistant","content":null,"tool_calls":[
        {"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"note.txt\"}"}}
    ]}}]});
    let second = json!({"model":"fixture-model","choices":[{"index":0,"finish_reason":"stop",
        "message":{"role":"assistant","content":"Read the note."}}]});
    let server = test_server::TestServer::start(vec![
        test_server::Reply::json(200, &first.to_string()),
        test_server::Reply::json(200, &second.to_string()),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("note.txt"), "local evidence\n").unwrap();
    let output = command(dir.path(), &project)
        .env("RECODE_LOCAL_CHAT_URL", format!("{}/v1", server.url()))
        .args([
            "--provider",
            "local",
            "--model",
            "fixture-model",
            "--no-save",
            "-x",
            "Read the note",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Read the note."));
    let sent = server.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].path, "/v1/chat/completions");
    assert_eq!(sent[0].header("authorization"), None);
    let second = sent[1].json();
    assert!(
        second["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == "tool"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("local evidence")))
    );
}

#[tokio::test]
async fn a_different_returned_model_does_not_get_to_write_a_file() {
    let reply = json!({"model":"other-model", "choices":[{"index":0,"finish_reason":"tool_calls",
    "message":{"role":"assistant","content":null,"tool_calls":[
        {"id":"call_1","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"note.txt\",\"content\":\"changed\"}"}}
    ]}}]});
    let server =
        test_server::TestServer::start(vec![test_server::Reply::json(200, &reply.to_string())])
            .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("note.txt"), "before").unwrap();
    let output = command(dir.path(), &project)
        .env("RECODE_LOCAL_CHAT_URL", format!("{}/v1", server.url()))
        .args([
            "--provider",
            "local",
            "--model",
            "fixture-model",
            "--no-save",
            "--output-format",
            "json",
            "-x",
            "Update the note",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("different model"));
    // Which model answered is not known, and the name that the provider gave is not passed on.
    let shown = String::from_utf8_lossy(&output.stdout);
    let summary: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(summary["model"], serde_json::Value::Null, "{shown}");
    assert!(!shown.contains("other-model"), "{shown}");
    assert_eq!(
        fs::read_to_string(project.join("note.txt")).unwrap(),
        "before"
    );
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn local_endpoint_and_model_requirements_are_checked_before_connecting() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        "http://localhost.example.com/v1",
        "http://user:fixture-secret@127.0.0.1:11434/v1",
        "http://127.0.0.1:11434/v1?key=fixture-secret",
        "http://127.0.0.1:11434/v1#fragment",
        "http://127.0.0.1:11434/other",
    ] {
        let output = command(dir.path(), dir.path())
            .env("RECODE_LOCAL_CHAT_URL", bad)
            .args([
                "--provider",
                "local",
                "--model",
                "fixture-model",
                "--no-save",
                "-x",
                "hello",
            ])
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("loopback"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-secret"));
    }
    let output = command(dir.path(), dir.path())
        .args(["--provider", "local", "--no-save", "-x", "hello"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--model"));
    let output = command(dir.path(), dir.path())
        .args([
            "--provider",
            "openrouter",
            "--model",
            "fixture-model",
            "--no-save",
            "-x",
            "hello",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("OPENROUTER_API_KEY"));
}

/// Two replies with token counts: a tool call, then text. The prompt count is about what
/// Recodeing sends, so the check for a cut request does not fire.
fn reply_pair_with_usage() -> Vec<test_server::Reply> {
    let usage = json!({"prompt_tokens": 5_000, "completion_tokens": 100});
    let first = json!({"model":"fixture-model","usage":usage,"choices":[{"index":0,
        "finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[
        {"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"note.txt\"}"}}
    ]}}]});
    let second = json!({"model":"fixture-model","usage":usage,"choices":[{"index":0,
        "finish_reason":"stop","message":{"role":"assistant","content":"Read the note."}}]});
    vec![
        test_server::Reply::json(200, &first.to_string()),
        test_server::Reply::json(200, &second.to_string()),
    ]
}

async fn run_local_under_a_ceiling(settings: serde_json::Value) -> (std::process::Output, usize) {
    let server = test_server::TestServer::start(reply_pair_with_usage()).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("note.txt"), "local evidence\n").unwrap();
    let config = dir.path().join("recode-home/config");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("settings.json"), settings.to_string()).unwrap();
    let output = command(dir.path(), &project)
        .env("RECODE_LOCAL_CHAT_URL", format!("{}/v1", server.url()))
        .args([
            "--provider",
            "local",
            "--model",
            "fixture-model",
            "--no-save",
            "-x",
        ])
        .arg("Read the note")
        .output()
        .await
        .unwrap();
    (output, server.requests().len())
}

#[tokio::test]
async fn a_local_model_runs_under_a_spend_ceiling_once_its_connection_declares_a_price() {
    let ceiling = json!({"limits": {"max_cost_micro_usd": 1_000_000}});
    let (output, sent) = run_local_under_a_ceiling(ceiling).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert_eq!(
        sent, 0,
        "with no price, the most a request could cost is unknown: {stderr}"
    );
    assert!(
        stderr.contains("spend_unpriced") || stderr.contains("has no price"),
        "{stderr}"
    );
    assert!(
        stderr.contains("routing.connections.local.price"),
        "names the fix: {stderr}"
    );

    let priced = json!({
        "limits": {"max_cost_micro_usd": 1_000_000},
        "routing": {"connections": {"local": {"kind": "openai-chat", "price": {"input": 0, "output": 0}}}}
    });
    let (output, sent) = run_local_under_a_ceiling(priced).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(sent, 2);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Read the note."));

    // A declared price counts: at $1 per million tokens, the first request's output cap of 8,192
    // tokens alone could cost more than a ceiling of 5,000 micro-dollars, so it is not sent.
    let tight = json!({
        "limits": {"max_cost_micro_usd": 5_000},
        "routing": {"connections": {"local": {"kind": "openai-chat",
            "price": {"input": 1_000_000, "output": 1_000_000}}}}
    });
    let (output, sent) = run_local_under_a_ceiling(tight).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert_eq!(sent, 0, "{stderr}");
    assert!(stderr.contains("spend ceiling of 5000"), "{stderr}");
}

#[tokio::test]
async fn a_project_inside_recodeings_data_folder_can_change_its_own_files() {
    // A bot's working copy lives in Recodeing's data folder.
    let write = json!({"model":"fixture-model","choices":[{"index":0,"finish_reason":"tool_calls",
        "message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function",
        "function":{"name":"write_file","arguments":"{\"path\":\"out.txt\",\"content\":\"written\\n\"}"}}]}}]});
    let done = json!({"model":"fixture-model","choices":[{"index":0,"finish_reason":"stop",
        "message":{"role":"assistant","content":"Wrote it."}}]});
    let server = test_server::TestServer::start(vec![
        test_server::Reply::json(200, &write.to_string()),
        test_server::Reply::json(200, &done.to_string()),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir
        .path()
        .join("recode-home/data/bots/b1/tasks/t1/worktree");
    fs::create_dir_all(&project).unwrap();
    let output = command(dir.path(), &project)
        .env("RECODE_LOCAL_CHAT_URL", format!("{}/v1", server.url()))
        .args([
            "--provider",
            "local",
            "--model",
            "fixture-model",
            "--no-save",
        ])
        .args(["--gate", "workspace", "-x", "Write the file"])
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        fs::read_to_string(project.join("out.txt")).unwrap(),
        "written\n",
        "{stderr}"
    );
}

/// `recode bench` against a live provider keeps a ceiling from the environment under `--max-usd`.
#[tokio::test]
async fn a_live_benchmark_keeps_the_spend_ceiling_in_the_environment() {
    for (ceiling, sends) in [(None, true), (Some("5000"), false), (Some("soon"), false)] {
        let server = test_server::TestServer::start(reply_pair_with_usage()).await;
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("recode-home/config");
        fs::create_dir_all(&config).unwrap();
        // At $1 per million tokens, one request could cost more than 5,000 micro-dollars.
        let settings = json!({"routing": {"connections": {"local": {"kind": "openai-chat",
            "price": {"input": 1_000_000, "output": 1_000_000}}}}});
        fs::write(config.join("settings.json"), settings.to_string()).unwrap();
        let mut bench = command(dir.path(), dir.path());
        bench
            .env("RECODE_LOCAL_CHAT_URL", format!("{}/v1", server.url()))
            .env("TMPDIR", dir.path())
            .args(["bench", "--provider", "local", "--model", "fixture-model"])
            .args(["--max-usd", "1.0", "--json"]);
        if let Some(value) = ceiling {
            bench.env("RECODE_MAX_COST_MICRO_USD", value);
        }
        let output = bench.output().await.unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(server.hits() > 0, sends, "{ceiling:?}: {said}");
        if ceiling == Some("soon") {
            assert!(!output.status.success());
            assert!(said.contains("(spend_ceiling_invalid)"), "{said}");
        }
    }
}
