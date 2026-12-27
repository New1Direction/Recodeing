//! What a run was asked for and does not do, and what it cost, are said and not left to be guessed.

use serde_json::{Value, json};
use std::process::{Command, Output};

#[path = "common/project.rs"]
mod project;
#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

use project::{OPEN, Project, said};
use test_server::{Reply, TestServer};

const MODELS_FROM_SETTINGS: [(&str, &str); 2] = [
    ("RECODE_SUBAGENT_PROVIDER", "local"),
    ("RECODE_SUBAGENT_MODEL", "small-model"),
];

/// One request of a model with a price, which is 2 micro-dollars for each token that it writes.
fn priced(project: &Project, usage: Value, more: &[&str]) -> Output {
    let script = json!({
        "format": "recode-mock@v1",
        "caps": {"vision": false, "tools": true, "efforts": [], "brisk": false,
                 "price": {"input": 0, "output": 2_000_000, "cache_read": 0, "cache_write": 0}},
        "steps": [{"text": "Done.", "usage": usage}]
    });
    let file = project.home().join("priced.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let mock = ["--mock", file.to_str().unwrap(), "--model", "offline"];
    let args = [&OPEN[..], &mock, more, &["-x", "go"]].concat();
    project.recode(&args).output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A run with a provider on this computer, off the async threads: the server answers on them.
async fn with_server(project: Project, url: String, args: Vec<String>) -> (Project, Output) {
    tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = project
            .recode(&args)
            .env("RECODE_LOCAL_CHAT_URL", format!("{url}/v1"))
            .env("ANTHROPIC_API_KEY", "a-key-for-this-test")
            .env("ANTHROPIC_BASE_URL", &url)
            .envs(MODELS_FROM_SETTINGS)
            .output()
            .unwrap();
        (project, output)
    })
    .await
    .unwrap()
}

fn git(project: &Project, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(&project.root)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
}

fn words(args: &[&[&str]]) -> Vec<String> {
    args.concat().iter().map(|arg| (*arg).to_owned()).collect()
}

fn chat(model: &str, message: Value, finish: &str) -> Reply {
    let body = json!({"model": model,
        "choices": [{"index": 0, "finish_reason": finish, "message": message}]});
    Reply::json(200, &body.to_string())
}

#[test]
fn the_line_on_what_was_used_says_the_cost_when_it_is_known() {
    let project = Project::new();
    let limit = ["--max-requests", "5"];

    let known = priced(&project, json!({"input": 100, "output": 150}), &limit);
    let unknown = priced(&project, json!({"input": 100}), &limit);

    assert!(
        stderr(&known).contains("; cost: $0.0003]"),
        "{}",
        stderr(&known)
    );
    assert!(
        stderr(&unknown).contains("; cost: unknown]"),
        "{}",
        stderr(&unknown)
    );
}

#[test]
fn the_share_read_from_the_cache_is_unknown_when_the_input_is() {
    let share = |usage: Value| {
        let output = priced(&Project::new(), usage, &["--output-format", "json"]);
        let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
        summary["usage"]["cache_hit_pct"].clone()
    };

    assert_eq!(
        share(json!({"input": 25, "cache_read": 75, "output": 1})),
        75.0
    );
    assert_eq!(share(json!({"cache_read": 75, "output": 1})), Value::Null);
}

#[test]
fn a_review_by_a_second_model_that_nobody_named_is_said_to_be_off() {
    let output = priced(&Project::new(), json!({"output": 1}), &["--second-ear"]);

    let said = stderr(&output);
    assert!(output.status.success(), "{said}");
    let notice = "[second-model review of changes is off: no second model is set";
    assert_eq!(said.matches(notice).count(), 1, "{said}");
}

#[tokio::test]
async fn a_worktree_task_gives_its_helpers_the_model_from_the_settings() {
    let call = json!({"role": "assistant", "content": null, "tool_calls": [{"id": "call_1",
        "type": "function", "function": {"name": "search_subagent",
        "arguments": json!({"question": "Where is a?"}).to_string()}}]});
    let text = |text: &str| json!({"role": "assistant", "content": text});
    let replies = vec![
        chat("lead-model", call, "tool_calls"),
        chat("small-model", text("in a"), "stop"),
        chat("lead-model", text("Done."), "stop"),
    ];
    let server = TestServer::start(replies).await;
    let project = Project::new();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "first"],
    ] {
        git(&project, args);
    }
    let lead = ["--provider", "local", "--model", "lead-model"];
    let args = words(&[&OPEN, &lead, &["--second-ear", "--worktree-task", "go"]]);

    let (_project, output) = with_server(project, server.url(), args).await;

    let models: Vec<Value> = server
        .requests()
        .iter()
        .map(|request| request.json()["model"].clone())
        .collect();
    assert_eq!(
        models,
        ["lead-model", "small-model", "lead-model"],
        "{}",
        said(&output)
    );
    let notice = "[worktree tasks do not use --second-ear]";
    assert!(stderr(&output).contains(notice), "{}", stderr(&output));
}

/// Neither has a role for it, and both would run with the leading model alone.
#[tokio::test]
async fn a_swarm_and_an_evaluation_say_that_the_partner_of_a_pair_has_no_part() {
    for (run, name) in [
        (&["--swarm", "-x", "go"][..], "a swarm run"),
        (&["--eval"][..], "an evaluation"),
    ] {
        let server = TestServer::start(Vec::new()).await;
        let args = words(&[&["--pair", "opus+neon", "--fast-model", "small"], run]);

        let (_project, output) = with_server(Project::new(), server.url(), args).await;

        let notice = format!(
            "[{name} does not use the partner of --pair (gemini/gemini-4-neon) or --fast-model]"
        );
        assert!(stderr(&output).contains(&notice), "{}", stderr(&output));
    }
}
