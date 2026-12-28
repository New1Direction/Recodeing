//! The programs of other makers that Recodeing starts for a model, `claude` and `gemini`. Each can start itself again as
//! another process, which goes on asking its model when only the first one is stopped.
#![cfg(unix)]

use recode_llm::claude_agent::process::ClaudeProcess;
use recode_llm::claude_agent::protocol::SystemPromptMode;
use recode_llm::claude_agent::{self, ClaudeAgentConfig};
use recode_llm::gemini_agent::process::{GeminiProcess, SpawnOptions};
use recode_llm::gemini_agent::{self, GeminiAgentConfig};
use std::future::Future;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Starts another process, which would write `late` after six seconds, and says nothing.
const STARTS_ANOTHER: &str = "#!/bin/sh\nsh -c 'touch begun; sleep 6; touch late' ; :\n";
/// Enough for the program to start the other process on a busy computer, and less than that one takes.
const LIMIT: Duration = Duration::from_secs(4);

fn program(folder: &Path) -> PathBuf {
    let file = folder.join("program");
    std::fs::write(&file, STARTS_ANOTHER).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    file
}

async fn nothing_comes_late(folder: &Path) {
    assert!(folder.join("begun").exists());
    tokio::time::sleep(Duration::from_millis(6500)).await;
    assert!(!folder.join("late").exists(), "what it had started went on");
}

/// Gives up `work` once the program has started the other process.
async fn give_up<T: Send + 'static>(folder: &Path, work: impl Future<Output = T> + Send + 'static) {
    let work = tokio::spawn(async move {
        let _held = work.await;
        std::future::pending::<()>().await;
    });
    for _ in 0..500 {
        if folder.join("begun").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    work.abort();
    assert!(work.await.unwrap_err().is_cancelled());
    nothing_comes_late(folder).await;
}

#[tokio::test]
async fn a_claude_that_nobody_waits_for_is_stopped_with_what_it_started() {
    let folder = tempfile::tempdir().unwrap();
    let (program, place) = (program(folder.path()), folder.path().to_owned());
    let work = async move {
        let how = SystemPromptMode::Probe;
        ClaudeProcess::spawn(&program, Some(&place), None, "m", None, how, &[]).await
    };
    give_up(folder.path(), work).await;
}

#[tokio::test]
async fn a_gemini_that_nobody_waits_for_is_stopped_with_what_it_started() {
    let folder = tempfile::tempdir().unwrap();
    let (program, place) = (program(folder.path()), folder.path().to_owned());
    let work = async move {
        let options = SpawnOptions {
            executable: &program,
            cwd: Some(&place),
            gemini_home: Some(&place),
            work_dir: None,
            model: None,
            resume_session_id: None,
            system_prompt: "",
            tools: &[],
            prompt_text: "go",
        };
        GeminiProcess::spawn(options).await
    };
    give_up(folder.path(), work).await;
}

#[tokio::test]
async fn a_look_at_claude_that_takes_too_long_leaves_nothing_of_it() {
    let folder = tempfile::tempdir().unwrap();
    let config = ClaudeAgentConfig {
        executable: Some(program(folder.path())),
        cwd: Some(folder.path().to_owned()),
        probe_timeout: LIMIT,
    };
    assert!(claude_agent::probe(&config).await.is_err());
    nothing_comes_late(folder.path()).await;
}

#[tokio::test]
async fn a_look_at_gemini_that_takes_too_long_leaves_nothing_of_it() {
    let folder = tempfile::tempdir().unwrap();
    let config = GeminiAgentConfig {
        executable: Some(program(folder.path())),
        cwd: Some(folder.path().to_owned()),
        gemini_home: Some(folder.path().to_owned()),
        work_dir: None,
        probe_timeout: LIMIT,
    };
    assert!(gemini_agent::probe(&config).await.is_err());
    nothing_comes_late(folder.path()).await;
}
