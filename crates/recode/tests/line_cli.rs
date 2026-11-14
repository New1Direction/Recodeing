use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn execute(home: &Path, project: &Path, script: &Path, prompt: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--no-save", "--stream-json", "--mock"])
        .arg(script)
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
fn stream_mode_requires_one_unsaved_prompt() {
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .args(["--stream-json", "-x", "Hi"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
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
