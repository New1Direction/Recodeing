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
            "-x",
            "Update the note",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("different model"));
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
