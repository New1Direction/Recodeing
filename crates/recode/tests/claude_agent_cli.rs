//! `--provider claude-agent` from the command line, against `FakeClaude`. Nothing here
//! runs the real `claude` CLI, touches the network, or reads the real home directory.

use recode_llm::claude_agent::TOOL_PREFIX;
use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use serde_json::json;
use std::fs;
use std::path::Path;
use tokio::process::Command;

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
async fn text_turn_runs_through_fake_claude_and_prints_reply() {
    let fake = FakeClaude::new(FakeScenario {
        reply_text: "Claude plan says hello.".into(),
        reported_model: "claude-sonnet-5-5".into(),
        ..FakeScenario::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();

    let output = command(dir.path(), &project)
        .env("RECODE_CLAUDE_PATH", fake.path())
        .args([
            "--provider",
            "claude-agent",
            "--model",
            "sonnet",
            "--no-save",
            "-x",
            "Say hello",
        ])
        .output()
        .await
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(
        stdout.contains("Claude plan says hello."),
        "stdout: {stdout}"
    );

    let runs = fake.recorded_runs();
    assert_eq!(runs.len(), 1);
    assert!(runs[0].args.iter().any(|a| a == "--model=sonnet"));
    assert!(runs[0].args.iter().any(|a| a == "--tools="));
}

#[tokio::test]
async fn tool_roundtrip_executes_recode_read_file_and_returns_result_to_claude() {
    let fake = FakeClaude::new(FakeScenario {
        tool_calls: vec![(
            format!("{TOOL_PREFIX}read_file"),
            "toolu_read_1".into(),
            json!({"path": "marker.txt"}),
        )],
        reply_text: "READ_OK".into(),
        reported_model: "claude-sonnet-5-5".into(),
        ..FakeScenario::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("marker.txt"), "SILVER-PINE\n").unwrap();

    let output = command(dir.path(), &project)
        .env("RECODE_CLAUDE_PATH", fake.path())
        .args([
            "--provider",
            "claude-agent",
            "--model",
            "sonnet",
            "--no-save",
            "-x",
            "Read marker.txt",
        ])
        .output()
        .await
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(stdout.contains("READ_OK"), "stdout: {stdout}");
    assert!(stdout.contains("SILVER-PINE"), "stdout: {stdout}");
    assert_eq!(fake.recorded_runs().len(), 1);
}

#[tokio::test]
async fn missing_claude_binary_fails_without_using_anthropic_api_key() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();

    let output = command(dir.path(), &project)
        .env("RECODE_CLAUDE_PATH", "/nonexistent/claude")
        .env("ANTHROPIC_API_KEY", "sk-ant-must-not-be-used")
        .args([
            "--provider",
            "claude-agent",
            "--model",
            "sonnet",
            "--no-save",
            "-x",
            "Say hello",
        ])
        .output()
        .await
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("never uses ANTHROPIC_API_KEY") || stderr.contains("not found"),
        "stderr: {stderr}"
    );
}
