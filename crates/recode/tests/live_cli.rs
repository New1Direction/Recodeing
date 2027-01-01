use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

mod common;

fn start(home: &Path, script: &Path) -> (Child, Receiver<String>, JoinHandle<()>) {
    start_mode(home, script, false)
}

fn start_mode(
    home: &Path,
    script: &Path,
    saved: bool,
) -> (Child, Receiver<String>, JoinHandle<()>) {
    start_extra(home, script, saved, &[])
}

fn start_extra(
    home: &Path,
    script: &Path,
    saved: bool,
    extra: &[&str],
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
        .args(common::pinned_modes(extra))
        .args(extra)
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

#[test]
fn live_response_progress_has_no_unchecked_model_content() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":secret, "chunks":4, "chunk_delay_ms":250}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Respond\"}}\n",
    );
    first(&receiver);
    let mut events = until_matching(&mut child, &receiver, |event| {
        event["subtype"] == "notice" && event["text"] == "Model response for step 1 is arriving."
    });
    assert!(!events.iter().any(|event| event["type"] == "assistant"));
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(!status.success());
    assert!(!serde_json::to_string(&events).unwrap().contains(&secret));
    assert!(!events.iter().any(|event| event["type"] == "assistant"));
}

#[test]
fn live_choice_rejects_wrong_answers_and_continues_after_a_valid_reply() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"ask_choice", "input":{
                "question":"Which database?", "options":["SQLite", "Postgres"], "allow_other":false
            }}]},
            {"text":"Chosen."}, {"text":"Queued completed."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    first(&receiver);
    let mut events = until(&mut child, &receiver, "ask");
    let ask = events.last().unwrap();
    assert_eq!(ask["question"]["kind"], "choice");
    assert_eq!(ask["question"]["options"], json!(["SQLite", "Postgres"]));
    let id = ask["id"].as_str().unwrap().to_string();
    let invalid_secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":"wrong", "value":"SQLite"})
        ),
    );
    events.extend(until(&mut child, &receiver, "input_error"));
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":id, "value":invalid_secret})
        ),
    );
    events.extend(until(&mut child, &receiver, "input_error"));
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":id, "value":"x".repeat(2049)})
        ),
    );
    events.extend(until(&mut child, &receiver, "input_error"));
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Queued\"}}\n",
    );
    events.extend(until_pending(&mut child, &receiver, 1));
    send(
        &mut child,
        &format!("{}\n", json!({"type":"answer", "id":id, "value":"SQLite"})),
    );
    events.extend(until(&mut child, &receiver, "ask_closed"));
    events.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    assert!(
        events
            .iter()
            .any(|event| event["tool"]["name"] == "ask_choice"
                && event.to_string().contains("SQLite"))
    );
    assert_eq!(events.last().unwrap()["result"], "Queued completed.");
    assert_eq!(events.last().unwrap()["num_turns"], 3);
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains(&invalid_secret)
    );
}

#[test]
fn live_choice_eof_closes_the_question_and_stops_without_guessing() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"ask_choice", "input":{"question":"Choose", "options":["A", "B"]}}]},
        {"text":"Must not run."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    drop(child.stdin.take());
    let mut events = until(&mut child, &receiver, "ask_closed");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(!status.success());
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "ask_closed" && event["id"] == ask["id"])
    );
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Must not run.")
    );
}

#[test]
fn dismissing_a_live_question_ends_the_turn_and_keeps_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"ask_choice", "input":{"question":"Which part?", "options":["A", "B"]}}]},
        {"text":"Testing part C."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Add tests\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":ask["id"], "dismissed":true})
        ),
    );
    // The question closes and the turn ends without the model guessing; the session waits for
    // the next message.
    let mut events = until(&mut child, &receiver, "idle");
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "ask_closed" && event["id"] == ask["id"])
    );
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Testing part C."),
        "the model must not go on before the person says what they want"
    );
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Part C\"}}\n",
    );
    events.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    let all = serde_json::to_string(&events).unwrap();
    assert!(status.success(), "{all}");
    assert!(
        all.contains("closed the question"),
        "the model is told: {all}"
    );
    assert!(all.contains("Testing part C."));
    assert!(
        !events.iter().any(|event| event["is_error"] == true),
        "{all}"
    );
}

#[test]
fn live_cut_closes_a_waiting_choice() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"ask_choice", "input":{"question":"Choose", "options":["A", "B"]}}]},
        {"text":"Must not run."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, events) = finish(child, receiver, reader);
    assert!(!status.success());
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "ask_closed" && event["id"] == ask["id"])
    );
    assert_eq!(events.last().unwrap()["subtype"], "error_cancelled");
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Must not run.")
    );
}

#[test]
fn denying_a_live_permission_blocks_the_call() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"write_file", "input":{"path":"blocked.txt", "content":"no"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Write\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    assert!(
        ask["question"]["detail"]
            .as_str()
            .unwrap()
            .contains("blocked.txt")
    );
    let id = ask["id"].as_str().unwrap();
    send(
        &mut child,
        &format!("{}\n", json!({"type":"answer", "id":id, "value":"Deny"})),
    );
    let mut events = until(&mut child, &receiver, "ask_closed");
    events.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    assert!(!temp.path().join("blocked.txt").exists());
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "gate" && event["verdict"] == "blocked")
    );
}

#[test]
fn live_permission_requires_an_explicit_allow_once_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"write_file", "input":{"path":"approved.txt", "content":"approved"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Write\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    assert_eq!(
        ask["question"]["kind"].as_str().unwrap_or("permission"),
        "permission"
    );
    assert_eq!(ask["question"]["options"], json!(["Allow once", "Deny"]));
    assert_eq!(ask["question"]["allow_other"], false);
    let detail = ask["question"]["detail"].as_str().unwrap();
    assert!(detail.contains("approved.txt"));
    assert!(detail.contains("approved"));
    assert!(!temp.path().join("approved.txt").exists());
    let id = ask["id"].as_str().unwrap();
    send(
        &mut child,
        &format!("{}\n", json!({"type":"answer", "id":id, "value":"yes"})),
    );
    until(&mut child, &receiver, "input_error");
    assert!(!temp.path().join("approved.txt").exists());
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":id, "value":"Allow once"})
        ),
    );
    until(&mut child, &receiver, "ask_closed");
    until(&mut child, &receiver, "idle");
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, _) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("approved.txt")).unwrap(),
        "approved"
    );
}

#[test]
fn cutting_a_live_permission_does_not_run_the_proposed_call() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"write_file", "input":{"path":"blocked.txt", "content":"no"}}]},
            {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Write\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, events) = finish(child, receiver, reader);
    assert!(!status.success());
    assert!(!temp.path().join("blocked.txt").exists());
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "ask_closed" && event["id"] == ask["id"])
    );
    assert_eq!(events.last().unwrap()["subtype"], "error_cancelled");
}

#[test]
fn eof_at_a_live_permission_refuses_the_proposed_call() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"write_file", "input":{"path":"blocked.txt", "content":"no"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Write\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    drop(child.stdin.take());
    let (status, events) = finish(child, receiver, reader);
    assert!(status.success());
    assert!(!temp.path().join("blocked.txt").exists());
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "ask_closed" && event["id"] == ask["id"])
    );
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "gate" && event["verdict"] == "blocked")
    );
}

#[test]
fn an_oversized_permission_review_is_blocked_without_a_prompt() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"write_file", "input":{"path":"blocked.txt", "content":"x".repeat(20 * 1024)}}]},
        {"text":"Done."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Write\"}}\n",
    );
    first(&receiver);
    let mut events = until(&mut child, &receiver, "idle");
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    assert!(!temp.path().join("blocked.txt").exists());
    assert!(!events.iter().any(|event| event["subtype"] == "ask"));
    assert!(events.iter().any(|event| event["subtype"] == "gate"
        && event["verdict"] == "blocked"
        && event["by"] == "ask.review_unavailable"));
}

#[test]
fn an_answer_to_a_choice_cannot_approve_a_later_permission() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"tool_calls":[{"name":"ask_choice", "input":{
                "question":"Choose a label", "options":["Allow once", "Other"], "allow_other":false
            }}]},
            {"tool_calls":[{"name":"write_file", "input":{"path":"blocked.txt", "content":"no"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    first(&receiver);
    let choice = until(&mut child, &receiver, "ask").pop().unwrap();
    let choice_id = choice["id"].as_str().unwrap();
    assert_eq!(choice["question"]["kind"], "choice");
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":choice_id, "value":"Allow once"})
        ),
    );
    until(&mut child, &receiver, "ask_closed");
    let approval = until(&mut child, &receiver, "ask").pop().unwrap();
    let approval_id = approval["id"].as_str().unwrap();
    assert_ne!(approval_id, choice_id);
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":choice_id, "value":"Allow once"})
        ),
    );
    until(&mut child, &receiver, "input_error");
    assert!(!temp.path().join("blocked.txt").exists());
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":approval_id, "value":"Deny"})
        ),
    );
    until(&mut child, &receiver, "ask_closed");
    until(&mut child, &receiver, "idle");
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, _) = finish(child, receiver, reader);
    assert!(status.success());
    assert!(!temp.path().join("blocked.txt").exists());
}

#[test]
fn stale_choice_ids_cannot_answer_a_later_question() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"ask_choice", "input":{"question":"First?", "options":["A", "B"], "allow_other":false}}]},
        {"tool_calls":[{"name":"ask_choice", "input":{"question":"Second?", "options":["C", "D"], "allow_other":false}}]},
        {"text":"Done."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    first(&receiver);
    let first_ask = until(&mut child, &receiver, "ask").pop().unwrap();
    let first_id = first_ask["id"].as_str().unwrap();
    send(
        &mut child,
        &format!("{}\n", json!({"type":"answer", "id":first_id, "value":"A"})),
    );
    until(&mut child, &receiver, "ask_closed");
    let second_ask = until(&mut child, &receiver, "ask").pop().unwrap();
    let second_id = second_ask["id"].as_str().unwrap();
    assert_ne!(first_id, second_id);
    send(
        &mut child,
        &format!("{}\n", json!({"type":"answer", "id":first_id, "value":"C"})),
    );
    until(&mut child, &receiver, "input_error");
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":second_id, "value":"C"})
        ),
    );
    until(&mut child, &receiver, "ask_closed");
    until(&mut child, &receiver, "idle");
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, events) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(events.last().unwrap()["result"], "Done.");
}

#[test]
fn live_choice_answers_redact_recognized_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"ask_choice", "input":{"question":"Choose", "options":["A", "B"]}}]},
        {"text":"Done."}
    ]}).to_string()).unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    first(&receiver);
    let mut events = until(&mut child, &receiver, "ask");
    let id = events.last().unwrap()["id"].as_str().unwrap().to_string();
    send(
        &mut child,
        &format!("{}\n", json!({"type":"answer", "id":id, "value":secret})),
    );
    events.extend(until(&mut child, &receiver, "ask_closed"));
    events.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    let output = serde_json::to_string(&events).unwrap();
    assert!(!output.contains(&secret));
    assert!(output.contains("[REDACTED:"));
}

#[test]
fn live_eof_before_a_choice_does_not_hang_or_guess() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"delay_ms":100, "tool_calls":[{"name":"ask_choice", "input":{"question":"Choose", "options":["A", "B"]}}]},
        {"text":"Must not run."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    drop(child.stdin.take());
    first(&receiver);
    let (status, events) = finish(child, receiver, reader);
    assert!(!status.success());
    assert!(!events.iter().any(|event| event["subtype"] == "ask"));
    assert!(
        events
            .iter()
            .any(|event| event["tool"]["data"]["answer_required"] == true)
    );
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Must not run.")
    );
}

#[test]
fn exceeding_the_live_input_limit_closes_a_waiting_choice() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1", "steps":[
        {"tool_calls":[{"name":"ask_choice", "input":{"question":"Choose", "options":["A", "B"]}}]},
        {"text":"Must not run."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Choose\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    if let Err(error) = child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&vec![b'x'; 256 * 1024])
    {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let (status, events) = finish(child, receiver, reader);
    assert!(!status.success());
    assert!(events.iter().any(|event| event["subtype"] == "input_error"));
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "ask_closed" && event["id"] == ask["id"])
    );
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Must not run.")
    );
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

fn until(child: &mut Child, receiver: &Receiver<String>, subtype: &str) -> Vec<Value> {
    until_matching(child, receiver, |value| value["subtype"] == subtype)
}

fn until_pending(child: &mut Child, receiver: &Receiver<String>, count: u32) -> Vec<Value> {
    until_matching(child, receiver, |value| {
        value["subtype"] == "pending" && value["count"] == count
    })
}

fn until_matching(
    child: &mut Child,
    receiver: &Receiver<String>,
    matches: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let mut values = Vec::new();
    loop {
        let line = match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(line) => line,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("live stream did not reach the expected event");
            }
        };
        let value: Value = serde_json::from_str(&line).unwrap();
        let found = matches(&value);
        values.push(value);
        if found {
            return values;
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
fn live_turn_reports_idle_and_shuts_down_without_input_eof() {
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
    let _values = until(&mut child, &receiver, "idle");
    assert!(child.try_wait().unwrap().is_none());
    send(&mut child, "{\"type\":\"shutdown\"}\n");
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
fn a_cut_saved_turn_goes_on_when_the_person_opens_it_again() {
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
        json!({"format":"recode-mock@v1", "steps":[{"text":"Here again."}]}).to_string(),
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
    assert!(resumed.status.success());
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    let messages = store.messages(&take.id).unwrap();
    assert_eq!(messages.last().unwrap().message.text(), "Here again.");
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
        "{\"type\":\"PRIVATE_FIXTURE\"}\n{\"type\":\"cut\",\"type\":\"user\",\"message\":{\"content\":\"ignored\"}}\n",
    );
    let mut values = until(&mut child, &receiver, "idle");
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    values.extend(rest);
    assert!(status.success());
    let codes: Vec<_> = values
        .iter()
        .filter(|value| value["subtype"] == "input_error")
        .map(|value| value["error_code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["unknown_type", "bad_json"]);
    assert_eq!(values.last().unwrap()["num_turns"], 1);
    assert!(
        !serde_json::to_string(&values)
            .unwrap()
            .contains("PRIVATE_FIXTURE")
    );
}

#[test]
fn live_steering_waits_for_tool_results_and_precedes_queued_turns() {
    use recode_store::Store;
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("a.txt"), "a").unwrap();
    fs::write(temp.path().join("b.txt"), "b").unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"delay_ms":800,"tool_calls":[
                {"name":"read_file","input":{"path":"a.txt"}},
                {"name":"read_file","input":{"path":"b.txt"}}
            ]},
            {"text":"Steered reply."}, {"text":"Queued reply."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start_mode(temp.path(), &script, true);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    let init = first(&receiver);
    let id = init["session_id"].as_str().unwrap().to_owned();
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Later\"}}\n{\"type\":\"user\",\"delivery\":\"punch_in\",\"message\":{\"content\":\"Change direction\"}}\n",
    );
    let mut events = until_pending(&mut child, &receiver, 2);
    events.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    let steer = events
        .iter()
        .position(|v| {
            v["type"] == "user"
                && v["delivery"] == "punch_in"
                && v["message"]["content"][0]["text"] == "Change direction"
        })
        .unwrap();
    let results: Vec<_> = events
        .iter()
        .enumerate()
        .filter(|(_, v)| v["type"] == "user" && v["message"]["content"][0]["type"] == "tool_result")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|i| *i < steer));
    let later = events
        .iter()
        .position(|v| v["type"] == "user" && v["message"]["content"][0]["text"] == "Later")
        .unwrap();
    assert!(steer < later);
    assert_eq!(events.last().unwrap()["num_turns"], 3);
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    assert_eq!(store.runs(&take.id).unwrap().len(), 2);
    let messages = store.messages(&take.id).unwrap();
    let steered = messages
        .iter()
        .position(|m| m.message.meta.kind == recode_core::MessageKind::PunchIn)
        .unwrap();
    assert_eq!(messages[steered].message.text(), "Change direction");
    assert_eq!(
        messages[steered - 1].message.meta.kind,
        recode_core::MessageKind::ToolResults
    );
    assert_eq!(messages[steered - 1].message.blocks.len(), 2);
}

#[test]
fn live_steering_after_a_final_reply_stays_in_the_same_turn() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"text":"First reply.","delay_ms":800}, {"text":"Revised reply."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"steer\":true,\"message\":{\"content\":\"Revise\"}}\n",
    );
    let mut events = until_pending(&mut child, &receiver, 1);
    events.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    let texts: Vec<_> = events
        .iter()
        .filter_map(|v| match v["type"].as_str() {
            Some("user" | "assistant") => v["message"]["content"][0]["text"].as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["First reply.", "Revise", "Revised reply."]);
    assert_eq!(events.last().unwrap()["num_turns"], 2);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["subtype"] == "turn_finished")
            .count(),
        1
    );
}

#[test]
fn live_unsend_can_remove_queued_steering() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"text":"Finished.","delay_ms":800}, {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"delivery\":\"punch_in\",\"message\":{\"content\":\"Unsent steering\"}}\n",
    );
    let mut events = until_pending(&mut child, &receiver, 1);
    send(&mut child, "{\"type\":\"unsend\",\"index\":0}\n");
    events.extend(until_pending(&mut child, &receiver, 0));
    events.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Unsent steering")
    );
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Must not run.")
    );
    assert_eq!(events.last().unwrap()["num_turns"], 1);
}

#[test]
fn cut_discards_queued_steering_without_delivering_it() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"text":"Too late.","delay_ms":10000}, {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"delivery\":\"punch_in\",\"message\":{\"content\":\"Must remain pending\"}}\n",
    );
    let mut events = until_pending(&mut child, &receiver, 1);
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(!status.success());
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Must remain pending")
    );
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Must not run.")
    );
    assert_eq!(events.last().unwrap()["subtype"], "error_cancelled");
}

#[test]
fn input_eof_preserves_queued_steering_for_the_active_turn() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"text":"First.","delay_ms":800}, {"text":"Revised."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"delivery\":\"punch_in\",\"message\":{\"content\":\"Revise\"}}\n",
    );
    let mut events = until_pending(&mut child, &receiver, 1);
    drop(child.stdin.take());
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    assert!(
        events
            .iter()
            .any(|v| v["delivery"] == "punch_in" && v["message"]["content"][0]["text"] == "Revise")
    );
    assert_eq!(events.last().unwrap()["result"], "Revised.");
    assert_eq!(events.last().unwrap()["num_turns"], 2);
}

#[test]
fn live_line_up_messages_are_run_in_order_before_idle_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First reply.","delay_ms":800}, {"text":"Second reply."}
        ]})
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
        "{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n",
    );
    let mut values = until_pending(&mut child, &receiver, 1);
    values.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    values.extend(rest);
    assert!(status.success());
    let texts: Vec<_> = values
        .iter()
        .filter_map(|v| match v["type"].as_str() {
            Some("user" | "assistant") => v["message"]["content"][0]["text"].as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["First", "First reply.", "Second", "Second reply."]);
    assert!(
        values
            .iter()
            .any(|v| v["subtype"] == "pending" && v["count"] == 1)
    );
    assert_eq!(values.last().unwrap()["num_turns"], 2);
}

#[test]
fn live_unsend_removes_a_queued_message() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First reply.","delay_ms":800}, {"text":"Must not run."}
        ]})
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
        "{\"type\":\"user\",\"message\":{\"content\":\"Queued\"}}\n",
    );
    let mut values = until_pending(&mut child, &receiver, 1);
    send(&mut child, "{\"type\":\"unsend\",\"index\":0}\n");
    values.extend(until_pending(&mut child, &receiver, 0));
    values.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    values.extend(rest);
    assert!(status.success());
    assert!(
        values
            .iter()
            .any(|v| v["subtype"] == "pending" && v["count"] == 1)
    );
    assert!(!serde_json::to_string(&values).unwrap().contains("Queued"));
    assert_eq!(values.last().unwrap()["num_turns"], 1);
}

#[test]
fn live_eof_drains_queued_messages() {
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"First reply.","delay_ms":800}, {"text":"Second reply."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start_mode(temp.path(), &script, true);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n",
    );
    let init = first(&receiver);
    let id = init["session_id"].as_str().unwrap().to_owned();
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Second\"}}\n",
    );
    until_pending(&mut child, &receiver, 1);
    drop(child.stdin.take());
    let (status, values) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(values.last().unwrap()["result"], "Second reply.");
    assert_eq!(values.last().unwrap()["num_turns"], 2);
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store.resolve_take(&id).unwrap();
    assert_eq!(store.runs(&take.id).unwrap().len(), 2);
    let messages = store.messages(&take.id).unwrap();
    let prompts: Vec<_> = messages
        .iter()
        .filter(|entry| {
            entry.message.meta.kind == recode_core::MessageKind::Normal
                && entry.message.role == recode_core::Role::User
        })
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(prompts, ["First", "Second"]);
}

#[test]
fn live_cut_discards_queued_messages_and_reports_cancellation() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"text":"Too late.","delay_ms":10000}, {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Queued\"}}\n",
    );
    until_pending(&mut child, &receiver, 1);
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, values) = finish(child, receiver, reader);
    assert!(!status.success());
    assert_eq!(values.last().unwrap()["subtype"], "error_cancelled");
    assert!(values.iter().any(|v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .unwrap()
                .contains("1 queued message was not run")
    }));
    assert!(!serde_json::to_string(&values).unwrap().contains("Queued"));
    assert_eq!(values.last().unwrap()["num_turns"], 1);
}

#[test]
fn live_queue_rejects_the_seventeenth_pending_message() {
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
        "{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    for _ in 0..16 {
        send(
            &mut child,
            "{\"type\":\"user\",\"message\":{\"content\":\"Queued\"}}\n",
        );
    }
    until_pending(&mut child, &receiver, 16);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Rejected\"}}\n",
    );
    let mut values = until(&mut child, &receiver, "input_error");
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    values.extend(rest);
    assert!(!status.success());
    assert_eq!(values[0]["error_code"], "bad_field");
    assert!(values.iter().any(|value| {
        value["subtype"] == "notice"
            && value["text"]
                .as_str()
                .unwrap()
                .contains("16 queued messages")
    }));
    assert_eq!(values.last().unwrap()["subtype"], "error_cancelled");
    assert_eq!(values.last().unwrap()["num_turns"], 1);
    assert!(!serde_json::to_string(&values).unwrap().contains("Rejected"));
}

#[test]
fn live_shutdown_and_invalid_unsend_are_rejected_during_a_turn() {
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
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"shutdown\"}\n{\"type\":\"unsend\",\"index\":0}\n",
    );
    let mut values = until(&mut child, &receiver, "input_error");
    values.extend(until(&mut child, &receiver, "input_error"));
    values.extend(until(&mut child, &receiver, "idle"));
    send(&mut child, "{\"type\":\"shutdown\"}\n");
    let (status, rest) = finish(child, receiver, reader);
    values.extend(rest);
    assert!(status.success());
    assert_eq!(
        values
            .iter()
            .filter(|value| value["subtype"] == "input_error")
            .count(),
        2
    );
    assert_eq!(values.last().unwrap()["result"], "Finished.");
    assert_eq!(values.last().unwrap()["num_turns"], 1);
}

#[test]
fn shutdown_after_turn_discards_queued_messages_and_finishes_without_eof() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"text":"Finished.","delay_ms":1200}, {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Queued\"}}\n{\"type\":\"user\",\"delivery\":\"punch_in\",\"message\":{\"content\":\"Steer\"}}\n",
    );
    let mut events = until_pending(&mut child, &receiver, 2);
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    events.extend(until_matching(&mut child, &receiver, |v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .is_some_and(|text| text.contains("2 queued messages were not run"))
    }));
    send(
        &mut child,
        "{\"type\":\"shutdown_after_turn\"}\n{\"type\":\"user\",\"message\":{\"content\":\"PRIVATE_REJECTED\"}}\n",
    );
    events.extend(until(&mut child, &receiver, "input_error"));
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    let output = serde_json::to_string(&events).unwrap();
    for text in ["Queued", "Steer", "PRIVATE_REJECTED", "Must not run."] {
        assert!(!output.contains(text));
    }
    assert_eq!(events.last().unwrap()["result"], "Finished.");
    assert_eq!(events.last().unwrap()["num_turns"], 1);
    assert!(!events.iter().any(|v| v["subtype"] == "idle"));
}

#[test]
fn shutdown_after_turn_still_accepts_a_pending_choice_answer() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1","steps":[
        {"tool_calls":[{"name":"ask_choice","input":{"question":"Choose", "options":["A","B"]}}]},
        {"text":"Answered."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    let mut events = until_matching(&mut child, &receiver, |v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .is_some_and(|text| text.contains("Shutdown requested"))
    });
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer", "id":ask["id"], "value":"A"})
        ),
    );
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    assert!(
        events
            .iter()
            .any(|event| event["subtype"] == "ask_closed" && event["id"] == ask["id"])
    );
    assert_eq!(events.last().unwrap()["result"], "Answered.");
}

#[test]
fn shutdown_after_turn_does_not_approve_a_pending_permission() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"tool_calls":[{"name":"write_file","input":{"path":"blocked.txt","content":"no"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    let mut events = until_matching(&mut child, &receiver, |v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .is_some_and(|text| text.contains("Shutdown requested"))
    });
    assert!(!temp.path().join("blocked.txt").exists());
    drop(child.stdin.take());
    let (status, rest) = finish(child, receiver, reader);
    events.extend(rest);
    assert!(status.success());
    assert!(!temp.path().join("blocked.txt").exists());
    assert!(
        events
            .iter()
            .any(|v| v["subtype"] == "ask_closed" && v["id"] == ask["id"])
    );
    assert!(
        events
            .iter()
            .any(|v| v["subtype"] == "gate" && v["verdict"] == "blocked")
    );
}

#[test]
fn shutdown_after_turn_accepts_an_explicit_permission_answer() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"tool_calls":[{"name":"write_file","input":{"path":"allowed.txt","content":"yes"}}]},
            {"text":"Done."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) =
        start_extra(temp.path(), &script, false, &["--gate", "ask"]);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    let ask = until(&mut child, &receiver, "ask").pop().unwrap();
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    until_matching(&mut child, &receiver, |v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .is_some_and(|text| text.contains("Shutdown requested"))
    });
    assert!(!temp.path().join("allowed.txt").exists());
    send(
        &mut child,
        &format!(
            "{}\n",
            json!({"type":"answer","id":ask["id"],"value":"Allow once"})
        ),
    );
    let (status, events) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("allowed.txt")).unwrap(),
        "yes"
    );
    assert_eq!(events.last().unwrap()["result"], "Done.");
}

#[test]
fn shutdown_after_turn_reports_a_failed_model_request() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[
            {"error":{"code":"outcome_unknown"},"delay_ms":800}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    until_matching(&mut child, &receiver, |v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .is_some_and(|text| text.contains("Shutdown requested"))
    });
    let (status, events) = finish(child, receiver, reader);
    assert!(!status.success());
    assert_eq!(events.last().unwrap()["subtype"], "error_during_execution");
    assert_eq!(events.last().unwrap()["error_code"], "outcome_unknown");
}

#[test]
fn shutdown_after_turn_can_still_be_cut() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[{"text":"Too late.","delay_ms":10000}]})
            .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    until_matching(&mut child, &receiver, |v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .is_some_and(|text| text.contains("Shutdown requested"))
    });
    send(&mut child, "{\"type\":\"cut\"}\n");
    let (status, events) = finish(child, receiver, reader);
    assert!(!status.success());
    assert_eq!(events.last().unwrap()["subtype"], "error_cancelled");
}

#[test]
fn shutdown_after_turn_while_idle_closes_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1","steps":[{"text":"Finished."}]}).to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    until(&mut child, &receiver, "idle");
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    let (status, events) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(events.last().unwrap()["result"], "Finished.");
}

#[test]
fn shutdown_after_turn_allows_the_active_turn_to_complete_its_tool_calls() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, json!({"format":"recode-mock@v1","steps":[
        {"delay_ms":800,"tool_calls":[{"name":"write_file","input":{"path":"created.txt","content":"done"}}]},
        {"text":"Done."}
    ]}).to_string()).unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Start\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(&mut child, "{\"type\":\"shutdown_after_turn\"}\n");
    until_matching(&mut child, &receiver, |v| {
        v["subtype"] == "notice"
            && v["text"]
                .as_str()
                .is_some_and(|text| text.contains("Shutdown requested"))
    });
    let (status, events) = finish(child, receiver, reader);
    assert!(status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("created.txt")).unwrap(),
        "done"
    );
    assert_eq!(events.last().unwrap()["result"], "Done.");
    assert_eq!(events.last().unwrap()["num_turns"], 2);
}

#[test]
fn a_failed_live_turn_discards_queued_messages_without_retrying() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        json!({"format":"recode-mock@v1", "steps":[
            {"error":{"code":"outcome_unknown"},"delay_ms":800},
            {"text":"Must not run."}
        ]})
        .to_string(),
    )
    .unwrap();
    let (mut child, receiver, reader) = start(temp.path(), &script);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"First\"}}\n",
    );
    first(&receiver);
    wait_for_user(&receiver);
    send(
        &mut child,
        "{\"type\":\"user\",\"message\":{\"content\":\"Queued\"}}\n",
    );
    until_pending(&mut child, &receiver, 1);
    let (status, values) = finish(child, receiver, reader);
    assert!(!status.success());
    assert!(values.iter().any(|value| {
        value["subtype"] == "notice"
            && value["text"]
                .as_str()
                .unwrap()
                .contains("1 queued message was not run")
    }));
    assert_eq!(values.last().unwrap()["subtype"], "error_during_execution");
    assert_eq!(values.last().unwrap()["num_turns"], 1);
    assert!(!serde_json::to_string(&values).unwrap().contains("Queued"));
    assert!(
        !serde_json::to_string(&values)
            .unwrap()
            .contains("Must not run.")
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
