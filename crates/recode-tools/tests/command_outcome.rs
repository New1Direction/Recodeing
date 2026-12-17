//! A command that times out or is killed has a known outcome: it was stopped. The agent reports it
//! and goes on; only an interrupted command, or one with no exit and no signal, is unknown.

fn run(root: &std::path::Path, input: serde_json::Value) -> recode_core::ToolOutput {
    let call = recode_core::ToolCall {
        id: "command".into(),
        name: "execute_command".into(),
        input,
    };
    recode_tools::prepare(&call, root).unwrap().run(root)
}

#[cfg(unix)]
#[test]
fn a_timed_out_command_is_stopped_and_its_outcome_is_known() {
    let temp = tempfile::tempdir().unwrap();
    let out = run(
        temp.path(),
        serde_json::json!({"command": "sleep 30", "timeout_ms": 300}),
    );
    assert!(out.is_error);
    assert_eq!(out.data["timed_out"], true);
    assert_eq!(out.data["outcome_unknown"], false);
    assert!(
        out.text()
            .contains("timed out after 300 ms and was stopped")
    );
}

#[cfg(unix)]
#[test]
fn a_command_killed_by_a_signal_has_a_known_outcome() {
    let temp = tempfile::tempdir().unwrap();
    let out = run(temp.path(), serde_json::json!({"command": "kill -KILL $$"}));
    assert!(out.is_error);
    assert_eq!(out.data["outcome_unknown"], false);
    assert!(out.text().contains("killed by signal 9"), "{}", out.text());
}
