use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

mod common;

fn execute(home: &Path, project: &Path, script: &Path, prompt: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args([
            "--no-save",
            "--stream-json",
            "--model",
            "fixture-model",
            "--mock",
        ])
        .arg(script)
        .args(common::pinned_modes(&[]))
        .args(["-x", prompt])
        .output()
        .unwrap()
}

fn lines(output: &Output) -> Vec<Value> {
    std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn unattended_choice_stops_the_json_turn_without_guessing() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"ask_choice", "input":{
                "question":"Which database?", "options":["SQLite", "Postgres"]
            }}]},
            {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Help choose");
    assert!(!output.status.success());
    let values = lines(&output);
    let result = values
        .iter()
        .find(|value| value["tool"]["name"] == "ask_choice")
        .unwrap();
    assert_eq!(result["tool"]["data"]["answer_required"], true);
    assert!(result.to_string().contains("Which database?"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Must not run."));
    assert_eq!(values.last().unwrap()["is_error"], true);
}

fn execute_input(home: &Path, script: &Path, input: &[u8], extra: &[&str]) -> Output {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--stream-input", "--stream-json", "--mock"])
        .arg(script)
        .args(common::pinned_modes(extra))
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(error) = child.stdin.take().unwrap().write_all(input) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    child.wait_with_output().unwrap()
}

#[test]
fn one_text_input_preserves_delivery_and_redacts_the_prompt() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Done."}]}).to_string(),
    )
    .unwrap();
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let input = format!(
        "{}\r\n",
        json!({"type":"user", "message":{"content":format!("Inspect {fake_key}")}, "delivery":"line_up"})
    );
    let output = execute_input(temp.path(), &script, input.as_bytes(), &["--no-save"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&fake_key));
    let first_lines = lines(&output);
    let user = first_lines
        .iter()
        .find(|line| line["type"] == "user")
        .unwrap();
    assert_eq!(user["delivery"], "line_up");
    assert!(
        user["message"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("[REDACTED:")
    );
    assert_eq!(first_lines.last().unwrap()["result"], "Done.");
    let input =
        json!({"type":"user", "message":{"content":"Again"}, "delivery":"punch_in"}).to_string();
    let second = execute_input(temp.path(), &script, input.as_bytes(), &["--no-save"]);
    assert!(second.status.success());
    let second_lines = lines(&second);
    let user = second_lines
        .iter()
        .find(|line| line["type"] == "user")
        .unwrap();
    assert_eq!(user["delivery"], "punch_in");
}

#[test]
fn invalid_json_input_cannot_create_a_take_or_contact_a_provider() {
    let cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"not json\n".to_vec(),
        format!("{{\"type\":\"invalid\",\"secret\":\"sk-{}\"}}\n", "abcdefghijklmnopqrstuvwxyz0123456789").into_bytes(),
        b"\xff\n".to_vec(),
        b"{\"type\":\"cut\"}\n".to_vec(),
        b"{\"type\":\"user\",\"type\":\"cut\",\"message\":{\"content\":\"first\"}}\n".to_vec(),
        b"{\"type\":\"user\",\"message\":{\"content\":\"first\",\"content\":\"second\"}}\n".to_vec(),
        b"{\"type\":\"user\",\"message\":{\"content\":\"first\"}}\n{\"type\":\"cut\"}\n".to_vec(),
        b"{\"type\":\"user\",\"message\":{\"content\":\"first\"},\"delivery\":\"punch_in\"}\n{\"type\":\"user\",\"message\":{\"content\":\"second\"}}\n".to_vec(),
        b"{\"type\":\"user\",\"message\":{\"content\":\"a\"}}\n".repeat(17),
        b"{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"a\"},{\"type\":\"text\",\"text\":\"b\"}]}}\n".to_vec(),
        b"{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"image\",\"source\":{\"type\":\"url\",\"url\":\"https://example.invalid/image.png\"}}]}}\n".to_vec(),
        vec![b'x'; 256 * 1024 + 1],
    ];
    for input in cases {
        let temp = tempfile::tempdir().unwrap();
        let output = execute_input(
            temp.path(),
            &temp.path().join("missing-script.json"),
            &input,
            &[],
        );
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("mock script"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("sk-"));
        assert!(!temp.path().join("recode-home/data/recode.db").exists());
    }
}

#[test]
fn queued_json_messages_run_in_order_in_one_stream() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First reply.", "usage":{"input":2,"output":1}},
            {"text":"Second reply.", "usage":{"input":3,"output":2}}
        ]})
        .to_string(),
    )
    .unwrap();
    let input = b"\n{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\r\n{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n";
    let output = execute_input(temp.path(), &script, input, &["--no-save"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values = lines(&output);
    assert_eq!(values.iter().filter(|v| v["subtype"] == "init").count(), 1);
    assert_eq!(values.iter().filter(|v| v["type"] == "result").count(), 1);
    let sequence: Vec<_> = values
        .iter()
        .filter_map(|value| match value["type"].as_str() {
            Some("user" | "assistant") => value["message"]["content"][0]["text"].as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(
        sequence,
        ["First", "First reply.", "Second", "Second reply."]
    );
    assert_eq!(values.last().unwrap()["result"], "Second reply.");
    assert_eq!(values.last().unwrap()["num_turns"], 2);
    assert_eq!(values.last().unwrap()["usage"]["input_tokens"], 5);
    assert_eq!(values.last().unwrap()["usage"]["output_tokens"], 3);
}

#[test]
fn context_file_is_attached_only_to_the_first_queued_prompt() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    let context = temp.path().join("context.txt");
    fs::write(&context, "unique context fixture").unwrap();
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First reply."}, {"text":"Second reply."}
        ]})
        .to_string(),
    )
    .unwrap();
    let input = b"{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n";
    let output = execute_input(
        temp.path(),
        &script,
        input,
        &["--no-save", "--context-file", context.to_str().unwrap()],
    );
    assert!(output.status.success());
    let values = lines(&output);
    let prompts: Vec<_> = values
        .iter()
        .filter(|value| value["type"] == "user" && value["delivery"].is_string())
        .map(|value| value["message"]["content"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("unique context fixture"));
    assert_eq!(prompts[1], "Second");
}

#[test]
fn queued_json_messages_stop_after_the_first_failed_turn() {
    use recode_store::Store;
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"error":{"code":"outcome_unknown"}}, {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let input = b"{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n";
    let output = execute_input(temp.path(), &script, input, &[]);
    assert!(!output.status.success());
    let values = lines(&output);
    assert_eq!(values.last().unwrap()["error_code"], "outcome_unknown");
    assert_eq!(values.iter().filter(|v| v["type"] == "user").count(), 1);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Second"));
    let id = values[0]["session_id"].as_str().unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(id).unwrap();
    assert_eq!(store.runs(&take.id).unwrap().len(), 1);
}

#[test]
fn a_later_failure_keeps_earlier_edits_and_skips_remaining_prompts() {
    use recode_store::Store;
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"write_file","input":{"path":"earlier.txt","content":"kept"}}]},
            {"text":"First done."},
            {"error":{"code":"outcome_unknown"}},
            {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let input = b"{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n{\"type\":\"user\",\"message\":{\"content\":\"Third\"}}\n";
    let output = execute_input(temp.path(), &script, input, &[]);
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("earlier.txt")).unwrap(),
        "kept"
    );
    let values = lines(&output);
    assert_eq!(values.last().unwrap()["error_code"], "outcome_unknown");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Third"));
    let id = values[0]["session_id"].as_str().unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(id).unwrap();
    assert_eq!(store.runs(&take.id).unwrap().len(), 2);
}

#[test]
fn queued_json_messages_can_use_normal_text_output() {
    use std::io::Write;
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First reply."}, {"text":"Second reply."}
        ]})
        .to_string(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--no-save", "--stream-input", "--mock"])
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "First reply.\nSecond reply.\n"
    );
}

#[test]
fn structured_input_can_use_normal_text_output() {
    use std::io::Write;
    use std::process::Stdio;
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Plain reply."}]}).to_string(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--no-save", "--stream-input", "--mock"])
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"type\":\"user\",\"message\":{\"content\":\"Hello\"}}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Plain reply."));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("recode-line@v1"));
}

#[test]
fn structured_input_and_command_line_prompt_are_mutually_exclusive() {
    let temp = tempfile::tempdir().unwrap();
    let output = execute_input(
        temp.path(),
        &temp.path().join("missing.json"),
        b"",
        &["-x", "Other"],
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn json_input_accepts_the_exact_size_limit() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Done."}]}).to_string(),
    )
    .unwrap();
    let prefix = b"{\"type\":\"user\",\"message\":{\"content\":\"";
    let suffix = b"\"}}\n";
    let payload_len = 256 * 1024 - prefix.len() - suffix.len();
    let mut input = Vec::new();
    input.extend_from_slice(prefix);
    input.extend(std::iter::repeat_n(b'x', payload_len));
    input.extend_from_slice(suffix);
    assert_eq!(input.len(), 256 * 1024);
    let output = execute_input(temp.path(), &script, &input, &["--no-save"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values = lines(&output);
    let user = values.iter().find(|line| line["type"] == "user").unwrap();
    assert_eq!(
        user["message"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .len(),
        payload_len
    );
}

#[test]
fn structured_input_can_resume_a_saved_take() {
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Done."}]}).to_string(),
    )
    .unwrap();
    let first = execute_input(
        temp.path(),
        &script,
        b"{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n",
        &[],
    );
    assert!(first.status.success());
    let first_lines = lines(&first);
    let id = first_lines[0]["session_id"].as_str().unwrap().to_owned();
    let resumed = execute_input(
        temp.path(),
        &script,
        b"{\"type\":\"user\",\"message\":{\"content\":\"Next\"}}\n",
        &["--resume", &id],
    );
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let resumed_lines = lines(&resumed);
    assert_eq!(resumed_lines[0]["session_id"], id);
    assert_eq!(resumed_lines[0]["resumed"], true);
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    let messages = store.messages(&take.id).unwrap();
    let prompts: Vec<_> = messages
        .iter()
        .filter(|entry| {
            entry.message.meta.kind == recode_core::MessageKind::Normal
                && entry.message.role == recode_core::Role::User
        })
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(prompts, ["First", "Next"]);
}

#[test]
fn stream_orders_tool_results_and_keeps_user_text_redacted() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("visible.txt"), "evidence\n").unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"read_file", "input":{"path":"visible.txt"}}]},
            {"text":"Finished."}
        ]})
        .to_string(),
    )
    .unwrap();
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let output = execute(
        temp.path(),
        &project,
        &script,
        &format!("Inspect {fake_key}"),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&fake_key));
    let lines = lines(&output);
    assert_eq!(lines[0]["subtype"], "init");
    assert_eq!(lines[0]["protocol"], "recode-line@v1");
    assert!(lines[0]["session_id"].is_null());
    assert_eq!(lines[0]["model"], "mock/fixture-model");
    assert!(
        lines[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "read_file")
    );
    let assistant = lines.iter().position(|v| v["type"] == "assistant").unwrap();
    let call = &lines[assistant]["message"]["content"][0];
    assert_eq!(call["type"], "tool_use");
    let id = call["id"].as_str().unwrap();
    let tool = lines
        .iter()
        .position(|v| v["tool"]["name"] == "read_file")
        .unwrap();
    assert!(assistant < tool);
    assert_eq!(lines[tool]["message"]["content"][0]["tool_use_id"], id);
    assert!(
        lines[tool]["message"]["content"][0]["content"]
            .as_str()
            .unwrap()
            .contains("evidence")
    );
    let result = lines.last().unwrap();
    assert_eq!(result["type"], "result");
    assert_eq!(result["subtype"], "success");
    assert_eq!(result["result"], "Finished.");
    assert_eq!(result["num_turns"], 2);
}

#[test]
fn provider_failure_ends_with_a_failure_result_and_nonzero_exit() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"error":{"code":"outcome_unknown"}}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(!output.status.success());
    let lines = lines(&output);
    assert_eq!(lines[0]["subtype"], "init");
    assert_eq!(lines.last().unwrap()["type"], "result");
    assert_eq!(lines.last().unwrap()["is_error"], true);
    assert_eq!(lines.last().unwrap()["error_code"], "outcome_unknown");
}

#[test]
fn multiple_tool_results_keep_their_own_call_ids() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("alpha.txt"), "alpha\n").unwrap();
    fs::write(temp.path().join("beta.txt"), "beta\n").unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[
                {"id":"alpha-call", "name":"read_file", "input":{"path":"alpha.txt"}},
                {"id":"beta-call", "name":"read_file", "input":{"path":"beta.txt"}}
            ]},
            {"text":"Finished."}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines = lines(&output);
    let tool_results: Vec<_> = lines
        .iter()
        .filter(|line| line["tool"]["name"] == "read_file")
        .map(|line| {
            line["message"]["content"][0]["tool_use_id"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert_eq!(tool_results, ["alpha-call", "beta-call"]);
}

#[test]
fn configuration_error_uses_the_protocol_exit_code() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"error":{"code":"auth_failed"}}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert_eq!(output.status.code(), Some(2));
    let lines = lines(&output);
    assert_eq!(lines.last().unwrap()["subtype"], "error_configuration");
    assert_eq!(lines.last().unwrap()["error_code"], "auth_failed");
}

#[test]
fn output_escapes_direction_controls_without_changing_json_values() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    let text = "response \u{202e}visible";
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text": text}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains('\u{202e}'));
    assert_eq!(lines(&output).last().unwrap()["result"], text);
}

#[test]
fn stream_omits_model_thinking_and_does_not_guess_total_usage() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"reasoning":"private reasoning fixture", "text":"Finished."}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private reasoning fixture"));
    assert!(lines(&output).last().unwrap()["usage"].is_null());
}

#[test]
fn stream_reports_each_completed_request_and_known_context_window() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("visible.txt"), "evidence\n").unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1",
        "caps":{"context_window":1000,"vision":false,"tools":true,"efforts":[],"brisk":false},
        "steps":[
            {"tool_calls":[{"name":"read_file","input":{"path":"visible.txt"}}],
             "usage":{"input":50,"cache_read":10,"cache_write":5,"output":3}},
            {"text":"Finished.","usage":{"input":80,"output":4}}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values = lines(&output);
    let meters: Vec<_> = values
        .iter()
        .filter(|line| line["type"] == "system" && line["subtype"] == "meter")
        .collect();
    assert_eq!(meters.len(), 2);
    let first_meter = values
        .iter()
        .position(|line| line["subtype"] == "meter")
        .unwrap();
    let tool_result = values
        .iter()
        .position(|line| line["tool"]["name"] == "read_file")
        .unwrap();
    assert!(
        first_meter < tool_result,
        "the first request's meter should arrive before the tool finishes"
    );
    assert_eq!(meters[0]["usage"]["input_tokens"], 50);
    assert_eq!(meters[0]["context_used"], 65);
    assert_eq!(meters[0]["context_window"], 1000);
    assert_eq!(meters[1]["usage"]["input_tokens"], 80);
    assert!(meters[1]["context_used"].is_null());
    assert_eq!(meters[1]["context_window"], 1000);
    assert_eq!(meters[1]["total_usage"]["input_tokens"], 130);
    assert_eq!(meters[1]["total_usage"]["output_tokens"], 7);
    assert!(meters[1]["total_usage"]["cache_read_input_tokens"].is_null());
    assert_eq!(values.last().unwrap()["usage"]["input_tokens"], 130);
}

#[test]
fn withheld_model_content_still_reports_observed_usage_without_disclosing_it() {
    let temp = tempfile::tempdir().unwrap();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let script = temp.path().join("script.json");
    let step = json!({"text":secret, "usage":{"input":21,"output":2}});
    let text = json!({"format":"recode-mock@v1", "steps":[step, step, step]}).to_string();
    fs::write(&script, text).unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
    let values = lines(&output);
    assert!(!values.iter().any(|line| line["type"] == "assistant"));
    let meter = values
        .iter()
        .find(|line| line["subtype"] == "meter")
        .unwrap();
    assert_eq!(meter["usage"]["input_tokens"], 21);
    // Every reply that was not used is counted.
    let last = values.last().unwrap();
    assert_eq!(last["usage"]["input_tokens"], 63);
    assert_eq!(last["error_code"], "redaction_blocked");
}

#[test]
fn stream_reports_only_complete_observed_usage_fields() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("visible.txt"), "evidence\n").unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"read_file", "input":{"path":"visible.txt"}}], "usage":{"input":10, "output":2}},
        {"text":"Finished.", "usage":{"output":3}}
    ]}).to_string()).unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(output.status.success());
    let lines = lines(&output);
    let usage = &lines.last().unwrap()["usage"];
    assert!(usage["input_tokens"].is_null());
    assert_eq!(usage["output_tokens"], 5);
    assert!(usage["cache_read_input_tokens"].is_null());
    assert!(lines.last().unwrap()["total_cost_micro_usd"].is_null());
}

#[test]
fn explicitly_reported_zero_usage_is_not_treated_as_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"Finished.", "usage":{"input":0,"output":0}}
        ]})
        .to_string(),
    )
    .unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(output.status.success());
    let lines = lines(&output);
    assert_eq!(lines.last().unwrap()["usage"]["input_tokens"], 0);
    assert_eq!(lines.last().unwrap()["usage"]["output_tokens"], 0);
    assert!(lines.last().unwrap()["usage"]["cache_read_input_tokens"].is_null());
}

#[test]
fn delegated_requests_are_included_in_fresh_run_usage() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("public.txt"), "example\n").unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-delegate.json");
    let mut script: Value = serde_json::from_slice(&fs::read(fixture).unwrap()).unwrap();
    for step in script["steps"].as_array_mut().unwrap() {
        step["usage"] = json!({"input":10,"output":1});
    }
    let path = temp.path().join("script.json");
    fs::write(&path, script.to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args([
            "--no-save",
            "--stream-json",
            "--delegate-readonly",
            "--max-requests",
            "8",
            "--mock",
        ])
        .arg(path)
        .args(common::pinned_modes(&[]))
        .args(["-x", "Inspect"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines = lines(&output);
    let usage = &lines.last().unwrap()["usage"];
    assert_eq!(usage["input_tokens"], 40);
    assert_eq!(usage["output_tokens"], 4);
    assert_eq!(lines.last().unwrap()["total_cost_micro_usd"], 120); // At $2 and $10 a million.
}

#[test]
fn an_unknown_provider_outcome_makes_the_run_total_unknown() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("visible.txt"), "evidence\n").unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"read_file", "input":{"path":"visible.txt"}}], "usage":{"input":10, "output":2}},
        {"error":{"code":"outcome_unknown"}}
    ]}).to_string()).unwrap();
    let output = execute(temp.path(), temp.path(), &script, "Inspect");
    assert!(!output.status.success());
    let values = lines(&output);
    assert!(values.last().unwrap()["usage"].is_null());
    let meters: Vec<_> = values
        .iter()
        .filter(|line| line["subtype"] == "meter")
        .collect();
    assert_eq!(meters.len(), 2);
    assert_eq!(meters[0]["total_usage"]["input_tokens"], 10);
    assert!(meters[1]["total_usage"]["input_tokens"].is_null());
}

#[test]
fn init_is_readable_before_a_slow_provider_finishes() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"Finished.", "delay_ms":3000}
        ]})
        .to_string(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--no-save", "--stream-json", "--mock"])
        .arg(&script)
        .args(["-x", "Inspect"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line);
        sender.send((result, line)).unwrap();
    });
    let first = receiver.recv_timeout(Duration::from_secs(2));
    let _ = child.kill();
    let _ = child.wait();
    reader.join().unwrap();
    let (read, line) = first.expect("init was not emitted before the provider finished");
    assert!(read.unwrap() > 0);
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["subtype"], "init");
}

#[test]
fn closed_output_stops_a_pending_request_without_running_its_tool() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"delay_ms":10000, "tool_calls":[{"name":"write_file", "input":{"path":"new.txt", "content":"new"}}]}
    ]}).to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--no-save", "--stream-json", "--mock"])
        .arg(&script)
        .args(["-x", "Write a file"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.is_some(), "run did not stop after stdout closed");
    assert!(!status.unwrap().success());
    assert!(!temp.path().join("new.txt").exists());
}

#[cfg(unix)]
#[test]
fn interruption_returns_a_cancelled_result() {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"Too late.", "delay_ms":10000}
        ]})
        .to_string(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--no-save", "--stream-json", "--mock"])
        .arg(&script)
        .args(["-x", "Inspect"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        sender.send(first).unwrap();
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        sender.send(rest).unwrap();
    });
    let first = receiver.recv_timeout(Duration::from_secs(5));
    if first.is_ok() {
        assert!(
            Command::new("/bin/kill")
                .args(["-INT", &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }
    let rest = receiver.recv_timeout(Duration::from_secs(5));
    if rest.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    reader.join().unwrap();
    let first = first.expect("no initial JSON line");
    let rest = rest.expect("interrupted run did not finish");
    assert!(!status.success());
    let values: Vec<Value> = format!("{first}{rest}")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(values.last().unwrap()["subtype"], "error_cancelled");
    assert_eq!(values.last().unwrap()["error_code"], "cancelled");
}

#[test]
fn stream_mode_requires_one_prompt() {
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .arg("--stream-json")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn saved_stream_can_resume_with_its_real_session_metadata() {
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"First.", "usage":{"input":12,"output":3}}]}).to_string(),
    )
    .unwrap();
    let command = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_recode"))
            .current_dir(&project)
            .env_clear()
            .env("HOME", temp.path())
            .env("RECODE_HOME", temp.path().join("recode-home"))
            .env("PATH", "/usr/bin:/bin")
            .args(["--stream-json", "--mock"])
            .arg(&script)
            .args(extra)
            .output()
            .unwrap()
    };
    let first = command(&["-x", "First prompt"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_lines = lines(&first);
    assert_eq!(first_lines.last().unwrap()["usage"]["input_tokens"], 12);
    let init = &first_lines[0];
    let id = init["session_id"].as_str().unwrap().to_string();
    assert_eq!(init["resumed"], false);
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    assert_eq!(init["gain"], take.gain.as_str());
    assert_eq!(init["model"], take.model.to_string());
    drop(store);

    let rename = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--rename-take", &id, "--title", "Review ticket"])
        .output()
        .unwrap();
    assert!(rename.status.success());
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    store
        .set_title(&take.id, &format!("Review ticket {fake_key} \u{202e}"))
        .unwrap();
    drop(store);
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Second.", "usage":{"input":20,"output":4}}]}).to_string(),
    )
    .unwrap();
    let resumed = command(&["--resume", &id, "-x", "Second prompt"]);
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    let resumed_lines = lines(&resumed);
    assert_eq!(resumed_lines[0]["session_id"], id);
    assert_eq!(resumed_lines[0]["resumed"], true);
    let title = resumed_lines[0]["title"].as_str().unwrap();
    assert!(title.starts_with("Review ticket [REDACTED:"));
    assert!(title.contains('\u{202e}'));
    let raw_output = String::from_utf8_lossy(&resumed.stdout);
    assert!(!raw_output.contains(&fake_key));
    assert!(!raw_output.contains('\u{202e}'));
    assert_eq!(resumed_lines.last().unwrap()["result"], "Second.");
    assert!(resumed_lines.last().unwrap()["usage"].is_null());
    let meter = resumed_lines
        .iter()
        .find(|line| line["subtype"] == "meter")
        .unwrap();
    assert_eq!(meter["usage"]["input_tokens"], 20);
    assert!(meter["total_usage"]["input_tokens"].is_null());
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    let messages = store.messages(&take.id).unwrap();
    let prompts: Vec<_> = messages
        .iter()
        .filter(|entry| {
            entry.message.meta.kind == recode_core::MessageKind::Normal
                && entry.message.role == recode_core::Role::User
        })
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(prompts, ["First prompt", "Second prompt"]);
}

#[test]
fn an_uncertain_saved_turn_is_not_resumed_or_retried() {
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"error":{"code":"outcome_unknown"}}
        ]})
        .to_string(),
    )
    .unwrap();
    let command = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_recode"))
            .current_dir(temp.path())
            .env_clear()
            .env("HOME", temp.path())
            .env("RECODE_HOME", temp.path().join("recode-home"))
            .args(["--stream-json", "--mock"])
            .arg(&script)
            .args(extra)
            .output()
            .unwrap()
    };
    let first = command(&["-x", "Inspect"]);
    assert!(!first.status.success());
    let first_lines = lines(&first);
    let id = first_lines[0]["session_id"].as_str().unwrap().to_owned();
    assert_eq!(first_lines.last().unwrap()["error_code"], "outcome_unknown");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Must not run."}]}).to_string(),
    )
    .unwrap();
    let resumed = command(&["--resume", &id, "-x", "Continue"]);
    assert!(!resumed.status.success());
    assert!(resumed.stdout.is_empty());
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    assert_eq!(store.runs(&take.id).unwrap().len(), 1);
}

#[test]
fn denied_write_is_reported_in_gate_event_and_final_result() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"id":"write-1", "name":"write_file", "input":{"path":"new.txt", "content":"new"}}]},
        {"text":"Write was blocked."}
    ]}).to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--no-save", "--stream-json", "--gate", "ask", "--mock"])
        .arg(&script)
        .args(["-x", "Write a file"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!temp.path().join("new.txt").exists());
    let lines = lines(&output);
    let gate = lines.iter().find(|line| line["subtype"] == "gate").unwrap();
    assert_eq!(gate["verdict"], "blocked");
    assert_eq!(gate["tool_use_id"], "write-1");
    let denials = lines.last().unwrap()["permission_denials"]
        .as_array()
        .unwrap();
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0]["tool_use_id"], "write-1");
    assert_eq!(denials[0]["tool_name"], "write_file");
}

#[test]
fn denied_helper_is_reported_as_a_permission_denial() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"id":"helper-1", "name":"delegate_investigation", "input":{"kind":"code", "task":"Inspect the project"}}]},
        {"text":"Helper was blocked."}
    ]}).to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args([
            "--no-save",
            "--stream-json",
            "--gate",
            "ask",
            "--delegate-readonly",
            "--max-requests",
            "8",
            "--mock",
        ])
        .arg(&script)
        .args(["-x", "Inspect"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines = lines(&output);
    let denials = lines.last().unwrap()["permission_denials"]
        .as_array()
        .unwrap();
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0]["tool_use_id"], "helper-1");
    assert_eq!(denials[0]["tool_name"], "delegate_investigation");
}
