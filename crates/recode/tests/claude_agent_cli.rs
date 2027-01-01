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
    assert!(
        !runs[0].stdin_messages[0]["request"]["appendSystemPrompt"]
            .as_str()
            .unwrap()
            .contains("one short line")
    );
}

/// What the app does: the program ends with the answer that broke off, and is started again with the next message.
#[tokio::test]
async fn a_chat_goes_on_after_claude_broke_off_an_answer() {
    let fake = FakeClaude::new(FakeScenario {
        error_mode: Some("overloaded_after_text".into()),
        ..FakeScenario::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let say = |more: &[&str], text: &str| {
        let mut recode = command(dir.path(), &project);
        recode.env("RECODE_CLAUDE_PATH", fake.path());
        recode.args(["--provider", "claude-agent", "--model", "sonnet"]);
        recode.args(["--stream-json", "--partial-messages"]);
        recode.args(more).args(["-x", text]).output()
    };

    let broken = say(&[], "Explain the limiter").await.unwrap();
    assert!(!broken.status.success());
    let lines = String::from_utf8(broken.stdout).unwrap();
    let mut lines = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    let take =
        lines.find_map(|line: serde_json::Value| Some(line["session_id"].as_str()?.to_owned()));
    fake.set_scenario(FakeScenario {
        reply_text: "Here again.".into(),
        ..FakeScenario::default()
    });
    let next = say(&["--resume", &take.unwrap()], "Go on").await.unwrap();

    let stderr = String::from_utf8_lossy(&next.stderr);
    assert!(next.status.success(), "{stderr}");
    assert!(String::from_utf8_lossy(&next.stdout).contains("Here again."));
    let runs = fake.recorded_runs();
    let given = runs
        .iter()
        .map(|run| serde_json::to_string(&run.stdin_messages).unwrap());
    let given: Vec<String> = given.filter(|given| given.contains("Go on")).collect();
    assert_eq!(given.len(), 1, "sent once: {given:?}");
    for known in ["Explain the limiter", "PARTIAL-REPLY"] {
        assert!(given[0].contains(known), "{known}: {}", given[0]);
    }
}

#[tokio::test]
async fn full_auto_uses_one_prefix_and_prices_both_write_lifetimes_across_a_tool_call() {
    let fake = FakeClaude::new(FakeScenario {
        tool_calls: vec![(
            format!("{TOOL_PREFIX}read_file"),
            "read_marker".into(),
            json!({"path": "marker.txt"}),
        )],
        reported_model: "claude-fable-5-2".into(),
        start_usage: Some(json!({
            "cache_read_input_tokens": 1000,
            "cache_creation_input_tokens": 300,
            "cache_creation": {"ephemeral_5m_input_tokens":100, "ephemeral_1h_input_tokens":200}
        })),
        ..FakeScenario::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("marker.txt"), "VERIFIED").unwrap();
    let output = command(dir.path(), &project)
        .env("RECODE_CLAUDE_PATH", fake.path())
        .args([
            "--full-auto",
            "--provider",
            "claude-agent",
            "--model",
            "claude-fable-5-2",
            "--no-save",
            "--output-format",
            "stream-json",
            "-x",
            "Check marker.txt",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let sessions = fake.recorded_runs();
    assert_eq!(sessions.len(), 1, "the follow-up must reuse the session");
    let prompt = sessions[0].stdin_messages[0]["request"]["appendSystemPrompt"]
        .as_str()
        .unwrap();
    assert!(prompt.contains("one short line"));
    let lines: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let meters: Vec<_> = lines.iter().filter(|l| l["subtype"] == "meter").collect();
    assert_eq!(meters.len(), 2);
    for meter in meters {
        assert_eq!(
            meter["usage"]["cache_creation"],
            json!({
                "ephemeral_5m_input_tokens":100, "ephemeral_1h_input_tokens":200
            })
        );
    }
    let result = lines.last().unwrap();
    assert_eq!(result["usage"]["cache_creation_input_tokens"], 600);
    assert_eq!(
        result["usage"]["cache_creation"],
        json!({
            "ephemeral_5m_input_tokens":200, "ephemeral_1h_input_tokens":400
        })
    );
    // 22 input, 15 output, 2,000 reads, 200 five-minute and 400 one-hour writes.
    assert_eq!(result["total_cost_micro_usd"], 9576);
    assert!(result["result"].as_str().unwrap().contains("VERIFIED"));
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
