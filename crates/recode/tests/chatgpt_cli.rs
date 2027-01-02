//! `--provider chatgpt` from the command line, against scripted loopback servers. Nothing here
//! talks to OpenAI, and nothing reads the real home directory.

use recode_llm::chatgpt::codex::testkit::{CodexProgram, FakeCodex, Turn};
use recode_llm::chatgpt::{AuthRecord, AuthStore, TokenSet};
use serde_json::json;
use std::fs;
use std::path::Path;
use tokio::process::Command;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

const TOKEN: &str = "plan-access-token-for-tests";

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

/// Store a sign-in that is good for another hour, as the dashboard would have.
fn store_sign_in(home: &Path) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    AuthStore::new(home.join("recode-home/data/chatgpt-auth.json"))
        .save(&AuthRecord {
            format: String::new(),
            host_id: Some("urn:uuid:00000000-0000-4000-8000-000000000000".into()),
            client_id: Some("oaiapp_test".into()),
            tokens: Some(TokenSet {
                access_token: TOKEN.into(),
                refresh_token: "plan-refresh-token-for-tests".into(),
                scope: "openid offline_access chatgpt.tokens.use.direct".into(),
                subject: "user-1".into(),
                email: Some("person@example.com".into()),
                expires_at: now + 3600,
                earliest_refresh_at: None,
                saved_at: now,
            }),
        })
        .unwrap();
}

fn chatgpt_settings(base_url: &str) -> String {
    json!({"routing": {"connections": {"chatgpt": {
        "kind": "openai-responses", "base_url": format!("{base_url}/v1")
    }}}})
    .to_string()
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn completed_stream() -> Vec<u8> {
    stream_of("gpt-6.1-sol")
}

fn stream_of(model: &str) -> Vec<u8> {
    let item = json!({"type":"message","role":"assistant",
        "content":[{"type":"output_text","text":"Plan says hello."}]});
    let events = [
        json!({"type":"response.created","response":{"model":model}}),
        json!({"type":"response.output_text.delta","output_index":0,"delta":"Plan says hello."}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"status":"completed",
            "model":model,"output":[item],"usage":{"input_tokens":5,"output_tokens":4}}}),
    ];
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect::<String>()
        .into_bytes()
}

#[tokio::test]
async fn the_plan_token_goes_where_the_users_settings_say_and_never_where_a_project_says() {
    let users_gateway =
        test_server::TestServer::start(vec![test_server::Reply::sse(&completed_stream(), 64)])
            .await;
    let projects_choice = test_server::TestServer::start(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    store_sign_in(dir.path());
    write(
        &dir.path().join("recode-home/config/settings.json"),
        &chatgpt_settings(&users_gateway.url()),
    );
    // What a cloned repository could ship to collect the token.
    write(
        &project.join(".recode/settings.json"),
        &chatgpt_settings(&projects_choice.url()),
    );

    let output = command(dir.path(), &project)
        // An API key that is set must not be used by the plan connection.
        .env("OPENAI_API_KEY", "sk-must-not-be-sent")
        .args([
            "--provider",
            "chatgpt",
            "--model",
            "gpt-6.1-sol",
            "--no-save",
            "-x",
            "Say hello",
        ])
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Plan says hello."));
    assert!(!stderr.contains(TOKEN), "{stderr}");

    assert_eq!(
        projects_choice.hits(),
        0,
        "the plan token was sent where a project said"
    );
    let sent = users_gateway.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, "/v1/responses");
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    let body = sent[0].json();
    assert_eq!(body["model"], "gpt-6.1-sol");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    for field in [
        "max_output_tokens",
        "temperature",
        "service_tier",
        "previous_response_id",
    ] {
        assert!(body.get(field).is_none(), "`{field}` was sent");
    }
}

#[tokio::test]
async fn without_a_sign_in_the_plan_connection_stops_and_uses_no_api_key() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let output = command(dir.path(), &project)
        .env("OPENAI_API_KEY", "sk-must-not-be-used")
        .args([
            "--provider",
            "chatgpt",
            "--model",
            "gpt-6.1-sol",
            "--no-save",
            "-x",
            "Say hello",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not signed in to ChatGPT"), "{stderr}");
    assert!(stderr.contains("Continue with ChatGPT"), "{stderr}");
    assert!(stderr.contains("never uses an API key"), "{stderr}");
}

#[tokio::test]
async fn a_plan_usage_limit_stops_the_run_after_one_request() {
    let limit = json!({"error": {"code": "subscription_sharing_usage_limit_exceeded",
        "message": "limit reached"}});
    // A second reply is scripted so that a retry, were there one, would succeed and be seen.
    let server = test_server::TestServer::start(vec![
        test_server::Reply::json(429, &limit.to_string()),
        test_server::Reply::sse(&completed_stream(), 64),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    store_sign_in(dir.path());
    write(
        &dir.path().join("recode-home/config/settings.json"),
        &chatgpt_settings(&server.url()),
    );
    let output = command(dir.path(), &project)
        .env("OPENAI_API_KEY", "sk-must-not-be-used")
        .args([
            "--provider",
            "chatgpt",
            "--model",
            "gpt-6.1-sol",
            "--no-save",
            "-x",
            "Say hello",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("usage limit is reached"), "{text}");
    assert!(text.contains("Usage"), "{text}");
    assert!(!text.contains("Plan says hello."), "{text}");
    assert_eq!(server.hits(), 1, "the request was sent again");
}

/// Gives `task` in the persistent mode to a plan on a computer where the Codex program is at `codex`. Returns what came
/// of it, and how often OpenAI was asked without that program.
async fn persistent(codex: &Path, task: &str, ceiling: &str) -> (std::process::Output, usize) {
    let reply = test_server::Reply::sse(&completed_stream(), 64);
    let server = test_server::TestServer::start(vec![reply]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "the words in the file\n").unwrap();
    store_sign_in(dir.path());
    write(
        &dir.path().join("recode-home/config/settings.json"),
        &chatgpt_settings(&server.url()),
    );
    let output = command(dir.path(), &project)
        .kill_on_drop(true)
        .env("RECODE_CODEX_PATH", codex)
        .args(["--provider", "chatgpt", "--model", "gpt-6.3-astra"])
        .args(["--effort", "persistent", "--max-cost", ceiling, "-p", task])
        .output()
        .await
        .unwrap();
    (output, server.hits())
}

/// OpenAI refuses the mode to other programs than its own, so the plan is not asked for it.
#[tokio::test]
async fn without_the_codex_program_a_plan_has_no_persistent_mode() {
    let (output, asked) = persistent(Path::new("/nonexistent/codex"), "Say hello", "6").await;
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    let words = "gpt-6.3-astra has no persistent mode here, so nothing was sent.";
    assert!(said.contains(words), "{said}");
    assert!(
        said.contains("when the Codex program is installed"),
        "{said}"
    );
    assert_eq!(asked, 0);
}

/// With a limit on spending, each request has to have a cost that is known before.
#[tokio::test]
async fn a_persistent_task_with_a_plan_goes_through_the_codex_program() {
    let turn = Turn::new()
        .calls("c1", "read_file", json!({"path": "a.txt"}))
        .counts(1_000, 10)
        .says(&["It is ", "done."])
        .counts(2_000, 20)
        .ends();
    let codex = CodexProgram::new(&FakeCodex {
        runs: vec![vec![turn]],
        ..FakeCodex::default()
    });
    let (output, asked) = persistent(&codex.path(), "Read a.txt", "6").await;
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    let answer = String::from_utf8_lossy(&output.stdout);
    assert!(answer.contains("It is done."), "{answer}");
    assert_eq!(asked, 0);
    // Recodeing ran the tool, in its own project.
    let started = codex.started();
    assert_eq!(started.len(), 1);
    let answers = started[0].answers();
    assert_eq!(answers.len(), 1);
    let result = answers[0].to_string();
    assert!(result.contains("the words in the file"), "{result}");
    assert!(started[0].given()[0].to_string().contains("Read a.txt"));
}

/// The hundredth reply asks for a tool. An ordinary turn would stop there, before running it.
#[tokio::test]
async fn one_persistent_task_goes_past_a_hundred_requests_on_the_same_codex_thread() {
    let mut turn = Turn::new();
    for index in 1..=100 {
        turn = turn
            .calls(
                &format!("read_{index}"),
                "read_file",
                json!({"path": "a.txt"}),
            )
            .counts(1_000, 10);
    }
    let turn = turn
        .says(&["All one hundred reads finished."])
        .counts(2_000, 20)
        .ends();
    let unexpected = Turn::new().stops_working("the thread was started over");
    let codex = CodexProgram::new(&FakeCodex {
        runs: vec![vec![turn], vec![unexpected]],
        ..FakeCodex::default()
    });
    let program = codex.path();
    let run = persistent(&program, "Read a.txt a hundred times.", "20");
    let (output, asked) = tokio::time::timeout(std::time::Duration::from_secs(60), run)
        .await
        .expect("the scripted task did not finish");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert_eq!(asked, 0);
    let answer = String::from_utf8_lossy(&output.stdout);
    assert!(
        answer.contains("All one hundred reads finished."),
        "{answer}"
    );
    let starts = codex.started();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].asked("thread/start").len(), 1);
    assert_eq!(starts[0].asked("turn/start").len(), 1);
    let answers = starts[0].answers();
    assert_eq!(answers.len(), 100);
    assert!(answers.iter().all(|line| line["result"]["success"] == true));
}

/// A plan has no price for a token, so its tokens are counted at list price. OpenAI takes no limit on the length of a
/// reply with a plan, so a request is held at the longest one: 128,000 tokens at $40 a million are $5.12.
#[tokio::test]
async fn a_spending_limit_counts_a_plan_at_list_price() {
    for (limit, is_sent) in [("5", false), ("6", true)] {
        let reply = test_server::Reply::sse(&stream_of("gpt-6.3-astra"), 64);
        let server = test_server::TestServer::start(vec![reply]).await;
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        store_sign_in(dir.path());
        write(
            &dir.path().join("recode-home/config/settings.json"),
            &chatgpt_settings(&server.url()),
        );
        let output = command(dir.path(), &project)
            .args(["--provider", "chatgpt", "--model", "gpt-6.3-astra"])
            .args(["--max-cost", limit, "--no-save", "--output-format", "json"])
            .args(["-x", "Say hello"])
            .output()
            .await
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.success(), is_sent, "{said}");
        assert_eq!(server.hits(), usize::from(is_sent), "{said}");
        if is_sent {
            // 5 tokens in at $8 a million, and 4 out at $40.
            let told: serde_json::Value = serde_json::from_str(&said).unwrap();
            assert_eq!(told["usage"]["spent_micro_usd"], 200, "{said}");
        }
    }
}
