//! JSON output keeps up with a reply that comes faster than anyone reads it.

use serde_json::{Value, json};
use std::fs;
use std::process::Command;

mod common;

/// A proxy that held a reply back lets go of all of it at once, while whoever reads the output is busy.
#[test]
fn a_long_reply_that_comes_at_once_is_printed_whole() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("script.json");
    let reply = "word ".repeat(20_000);
    let step = json!({"text": reply, "chunks": 20_000});
    let steps = json!({"format": "recode-mock@v1", "steps": [step]});
    fs::write(&script, steps.to_string()).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .args(["--no-save", "--stream-json", "--partial-messages"])
        .arg("--mock")
        .arg(&script)
        .args(common::pinned_modes(&[]))
        .args(["-x", "Go"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let output = child.wait_with_output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    let values: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let pieces: String = values
        .iter()
        .filter_map(|value| value["event"]["delta"]["text"].as_str())
        .collect();
    assert_eq!(pieces, reply);
    let last = values.last().unwrap();
    assert_eq!(
        (&last["type"], &last["is_error"]),
        (&json!("result"), &json!(false))
    );
}
