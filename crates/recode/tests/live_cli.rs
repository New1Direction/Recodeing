use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

fn start(home: &Path, script: &Path) -> (Child, Receiver<String>, JoinHandle<()>) {
    start_mode(home, script, false)
}

fn start_mode(
    home: &Path,
    script: &Path,
    saved: bool,
) -> (Child, Receiver<String>, JoinHandle<()>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
    command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--live-input", "--stream-json", "--mock"])
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if !saved {
        command.arg("--no-save");
    }
    let mut child = command.spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if sender.send(line.unwrap()).is_err() {
                return;
            }
        }
    });
    (child, receiver, reader)
}

fn send(child: &mut Child, text: &str) {
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(text.as_bytes()).unwrap();
    stdin.flush().unwrap();
}

fn first(receiver: &Receiver<String>) -> Value {
    let line = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("no initial line");
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["subtype"], "init");
    value
}

fn wait_for_user(receiver: &Receiver<String>) {
    loop {
        let line = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("no user message");
        let value: Value = serde_json::from_str(&line).unwrap();
        if value["type"] == "user" {
            return;
        }
    }
}

fn finish(
    mut child: Child,
    receiver: Receiver<String>,
    reader: JoinHandle<()>,
) -> (ExitStatus, Vec<Value>) {
    let mut lines = Vec::new();
    loop {
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(line) => lines.push(serde_json::from_str(&line).unwrap()),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                reader.join().unwrap();
                panic!("live run did not finish while stdin remained open");
            }
        }
    }
    let status = child.wait().unwrap();
    drop(child.stdin.take());
    reader.join().unwrap();
    (status, lines)
}

#[test]
fn live_turn_finishes_without_waiting_for_input_eof() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Finished.","delay_ms":100}]})
            .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Inspect\"}}\n",
    );
    first(&receiver);
    let (status, values) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(values.last().unwrap()["result"], "Finished.");
}

#[test]
fn live_cut_stops_the_turn_without_waiting_for_eof_or_running_its_tool() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"delay_ms":10000, "tool_calls":[{"name":"write_file","input":{"path":"new.txt","content":"new"}}]}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Inspect\"}}\n",
    );
    first(&receiver);
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, values) = finish(child, receiver, reader);
    assert!(!status.success());
    assert_eq!(values.last().unwrap()["subtype"], "error_cancelled");
    assert!(values.last().unwrap()["usage"].is_null());
    assert!(!temp.path().join("new.txt").exists());
}

#[test]
fn live_cut_stops_an_already_running_command_without_retrying() {
    use std::time::Instant;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"execute_command", "input":{"command":"printf started > marker; sleep 2; printf done >> marker"}}]},
        {"text":"Must not run."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Run the check\"}}\n",
    );
    first(&receiver);
    let marker = temp.path().join("marker");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !marker.exists() {
        let _ = child.kill();
        let _ = child.wait();
        reader.join().unwrap();
        panic!("the scripted command did not start");
    }
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, values) = finish(child, receiver, reader);
    assert!(!status.success());
    assert_eq!(values.last().unwrap()["subtype"], "error_cancelled");
    assert_eq!(values.last().unwrap()["num_turns"], 1);
    std::thread::sleep(Duration::from_millis(2200));
    assert_eq!(fs::read_to_string(&marker).unwrap(), "started");
    assert!(
        !serde_json::to_string(&values)
            .unwrap()
            .contains("Must not run.")
    );
}

#[test]
fn a_cut_saved_turn_is_not_resumed_automatically() {
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Too late.","delay_ms":10000}]})
            .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start_mode(temp.path(), &script, true);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Inspect\"}}\n",
    );
    let init = first(&receiver);
    let id = init["session_id"].as_str().unwrap().to_owned();
    wait_for_user(&receiver);
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, values) = finish(child, receiver, reader);
    assert!(!status.success());
    assert_eq!(values.last().unwrap()["subtype"], "error_cancelled");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Must not run."}]}).to_string(),
    )
    .unwrap();
    let resumed = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--stream-json", "--resume", &id, "--mock"])
        .arg(&script)
        .args(["-x", "Continue"])
        .output()
        .unwrap();
    assert!(!resumed.status.success());
    assert!(resumed.stdout.is_empty());
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    assert_eq!(store.runs(&take.id).unwrap().len(), 1);
}

#[test]
fn unsupported_live_messages_are_reported_without_echoing_them() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Finished.","delay_ms":1500}]})
            .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n",
    );
    first(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"PRIVATE_FIXTURE\"}}\n{\"type\":\"PRIVATE_FIXTURE\"}\n{\"type\":\"cut\",\"type\":\"user\",\"message\":{\"content\":\"ignored\"}}\n",
    );
    let (status, values) = finish(child, receiver, reader);
    assert!(status.success());
    let codes: Vec<_> = values
        .iter()
        .filter(|value| value["subtype"] == "input_error")
        .map(|value| value["error_code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["bad_field", "unknown_type", "bad_json"]);
    assert_eq!(values.last().unwrap()["num_turns"], 1);
    assert!(
        !serde_json::to_string(&values)
            .unwrap()
            .contains("PRIVATE_FIXTURE")
    );
}

#[test]
fn input_eof_does_not_cancel_the_active_turn() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Finished.","delay_ms":100}]})
            .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Inspect\"}}\n",
    );
    drop(child.stdin.take());
    first(&receiver);
    let (status, values) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(values.last().unwrap()["result"], "Finished.");
}

#[test]
fn first_live_command_must_be_a_user_message_before_opening_a_take() {
    let temp = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .args(["--live-input", "--stream-json", "--mock"])
        .arg(temp.path().join("missing.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"type\":\"cut\"}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("user message first"));
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
fn live_input_requires_json_output_and_excludes_other_prompt_sources() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        vec!["--live-input"],
        vec!["--live-input", "--stream-json", "-x", "Other"],
        vec!["--live-input", "--stream-json", "--stream-input"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_recode"))
            .current_dir(temp.path())
            .env_clear()
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn exceeding_live_input_limit_reports_error_and_cancels() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[{"text":"Too late.","delay_ms":10000}]})
            .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Inspect\"}}\n",
    );
    first(&receiver);
    if let Err(error) = child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&vec![b'x'; 256 * 1024])
    {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let (status, values) = finish(child, receiver, reader);
    assert!(!status.success());
    assert!(values.iter().any(|value| value["subtype"] == "input_error"));
    assert_eq!(values.last().unwrap()["subtype"], "error_cancelled");
}
