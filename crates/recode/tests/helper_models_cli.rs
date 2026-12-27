//! The models beside the one that leads, when they cannot be used: one that a flag names stops the run
//! before anything is sent, and one from the settings is left out with a word.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tokio::process::Command;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

struct Scratch {
    top: tempfile::TempDir,
    project: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let project = top.path().join("project");
        fs::create_dir(&project).unwrap();
        Self { top, project }
    }

    /// The lead model answers from a script.
    fn script(&self) -> String {
        let path = self.top.path().join("script.json");
        let script = json!({"format": "recode-mock@v1", "steps": [{"text": "SENT-TO-THE-MODEL"}]});
        fs::write(&path, script.to_string()).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn settings(&self, settings: serde_json::Value) {
        let config = self.top.path().join("recode-home/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("settings.json"), settings.to_string()).unwrap();
    }

    async fn recode(&self, vars: &[(&str, &str)], args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["--gate", "free", "--booth", "off", "--no-save"])
            .args(args)
            .current_dir(&self.project)
            .env_clear()
            .env("HOME", self.top.path())
            .env("RECODE_HOME", self.top.path().join("recode-home"))
            .env("PATH", "/usr/bin:/bin")
            .envs(vars.iter().copied())
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap()
    }
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const NO_KEY: &str = "--fast-model: deepseek/deepseek-flash cannot be used for helpers, so nothing was sent: set DEEPSEEK_API_KEY";

#[tokio::test]
async fn a_fast_model_that_cannot_be_used_stops_the_run() {
    let scratch = Scratch::new();
    let script = scratch.script();
    let fast = [
        "--fast-model",
        "deepseek-flash",
        "--fast-provider",
        "deepseek",
    ];

    let output = scratch
        .recode(
            &[],
            &[&["--mock", &script], &fast[..], &["-x", "go"]].concat(),
        )
        .await;

    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains(NO_KEY), "{}", stderr(&output));
    assert!(output.stdout.is_empty(), "the model was asked");
}

#[tokio::test]
async fn worktree_tasks_do_not_start_without_their_fast_model() {
    let scratch = Scratch::new();
    git(&scratch.project, &["init", "-q", "-b", "main"]);
    git(
        &scratch.project,
        &["commit", "-q", "--allow-empty", "-m", "first"],
    );
    let script = scratch.script();
    let args = [
        "--mock",
        &script,
        "--fast-model",
        "deepseek-flash",
        "--fast-provider",
        "deepseek",
        "--worktree-task",
        "go",
    ];

    let output = scratch.recode(&[], &args).await;

    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains(NO_KEY), "{}", stderr(&output));
    assert!(output.stdout.is_empty(), "a task ran");
    assert_eq!(
        git(&scratch.project, &["worktree", "list"]).lines().count(),
        1
    );
    assert_eq!(
        git(&scratch.project, &["branch", "--list"]).lines().count(),
        1
    );
}

#[tokio::test]
async fn a_pair_without_its_partner_stops_the_run_and_names_the_job() {
    let server = test_server::TestServer::start(Vec::new()).await;
    let url = server.url();
    let lead = [
        ("ANTHROPIC_API_KEY", "a-key-for-this-test"),
        ("ANTHROPIC_BASE_URL", url.as_str()),
    ];
    let scratch = Scratch::new();
    let helper = ["--fast-model", "small", "--fast-provider", "local"];
    for (more, job) in [(&[][..], "helpers"), (&helper[..], "the review of changes")] {
        let args = [&["--pair", "opus+neon"], more, &["-x", "go"]].concat();

        let output = scratch.recode(&lead, &args).await;

        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        let expected = format!(
            "--pair opus+neon: gemini/gemini-4-neon cannot be used for {job}, so nothing was sent: set GEMINI_API_KEY"
        );
        assert!(stderr(&output).contains(&expected), "{}", stderr(&output));
        assert!(!stderr(&output).contains("active"), "{}", stderr(&output));
    }
    assert_eq!(server.hits(), 0);
}

#[tokio::test]
async fn a_model_from_the_settings_that_cannot_be_used_is_left_out_with_a_word() {
    let reply = json!({"model": "fixture-model", "choices": [{"index": 0, "finish_reason": "stop",
        "message": {"role": "assistant", "content": "Done."}}]});
    let server =
        test_server::TestServer::start(vec![test_server::Reply::json(200, &reply.to_string())])
            .await;
    let scratch = Scratch::new();
    scratch.settings(json!({"ui": {
        "subagent_provider": "deepseek", "subagent_model": "deepseek-flash",
        "verify_command": "true",
        "escalation_provider": "nobody", "escalation_model": "big"
    }}));
    let url = format!("{}/v1", server.url());

    let output = scratch
        .recode(
            &[("RECODE_LOCAL_CHAT_URL", &url)],
            &[
                "--provider",
                "local",
                "--model",
                "fixture-model",
                "--second-ear",
                "-x",
                "go",
            ],
        )
        .await;

    let said = stderr(&output);
    assert!(output.status.success(), "{said}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Done."));
    for notice in [
        "[sub-agent model skipped; using main model instead: set DEEPSEEK_API_KEY",
        "[second-model review of changes skipped (deepseek/deepseek-flash): set DEEPSEEK_API_KEY",
        "[escalation model skipped; retrying with primary sub-agent instead: `nobody` is not a provider]",
    ] {
        assert_eq!(said.matches(notice).count(), 1, "{notice}\n{said}");
    }
}
