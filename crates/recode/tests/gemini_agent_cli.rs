//! `--provider gemini-agent` from the command line, against `FakeGemini`. Nothing here
//! runs the real `gemini` CLI, touches the network, or reads the real `~/.gemini` directory.

mod common;

use recode_llm::gemini_agent::testkit::{FakeGemini, FakeScenario};
use serde_json::json;
use std::fs;
use std::path::Path;
use tokio::process::Command;

fn command(home: &Path, project: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .current_dir(project)
        .env_clear()
        .envs(common::home(home))
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin");
    command
}

#[tokio::test]
async fn text_turn_runs_through_fake_gemini_and_prints_reply() {
    let fake = FakeGemini::new(FakeScenario {
        reply_text: "Gemini plan says hello.".into(),
        reported_model: "gemini-4-neon".into(),
        ..FakeScenario::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();

    let output = command(dir.path(), &project)
        .env("RECODE_GEMINI_PATH", fake.path())
        .env("GEMINI_CLI_HOME", fake.gemini_home())
        .args(["--provider", "gemini-agent", "--no-save", "-x", "Say hello"])
        .output()
        .await
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(
        stdout.contains("Gemini plan says hello."),
        "stdout: {stdout}"
    );

    let runs = fake.recorded_runs();
    assert_eq!(runs.len(), 1);
    // They say what `gemini` starts, so they are not among the temporary files, where a command could change them.
    for name in ["GEMINI_CLI_SYSTEM_SETTINGS_PATH", "GEMINI_SYSTEM_MD"] {
        let file = Path::new(runs[0].env[name].as_str().unwrap());
        assert!(
            file.starts_with(dir.path().join("recode-home/data")),
            "{file:?}"
        );
        assert!(!file.exists(), "{file:?}");
    }
    assert!(
        runs[0]
            .args
            .windows(2)
            .any(|w| w == ["--model", "gemini-4-neon"])
    );
    assert_eq!(
        runs[0]
            .system_settings
            .as_ref()
            .and_then(|s| s.get("tools"))
            .and_then(|t| t.get("core")),
        Some(&json!([]))
    );
}

#[tokio::test]
async fn tool_roundtrip_executes_recode_read_file_and_returns_result_to_gemini() {
    let fake = FakeGemini::new(FakeScenario {
        tool_calls: vec![("read_file".into(), json!({"path": "marker.txt"}))],
        reply_text: "READ_OK".into(),
        reported_model: "gemini-4-neon".into(),
        ..FakeScenario::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("marker.txt"), "SILVER-PINE\n").unwrap();

    let output = command(dir.path(), &project)
        .env("RECODE_GEMINI_PATH", fake.path())
        .env("GEMINI_CLI_HOME", fake.gemini_home())
        .args([
            "--provider",
            "gemini-agent",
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
async fn missing_gemini_binary_fails_without_using_gemini_api_key() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();

    let output = command(dir.path(), &project)
        .env("RECODE_GEMINI_PATH", "/nonexistent/gemini")
        .env("GEMINI_API_KEY", "AIza-must-not-be-used")
        .args(["--provider", "gemini-agent", "--no-save", "-x", "Say hello"])
        .output()
        .await
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("never uses GEMINI_API_KEY") || stderr.contains("not found"),
        "stderr: {stderr}"
    );
}
