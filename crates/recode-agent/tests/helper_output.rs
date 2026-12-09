//! Every helper's output leaves through one path: redacted, then cut to that helper's limit.

use recode_agent::{Agent, Update};
use recode_core::ToolOutput;
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

/// A project with `src/engine.rs`, and a home folder.
fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("src/engine.rs"), "fn target_entry() {}\n").unwrap();
    (temp, root, home)
}

/// Run one lead turn and keep every tool result the lead got.
async fn lead_turn(agent: &mut Agent, prompt: &str) -> Vec<ToolOutput> {
    let mut results = Vec::new();
    agent
        .turn(prompt, |update| {
            if let Update::ToolResult(output) = update {
                results.push(output.clone());
            }
        })
        .await
        .unwrap();
    results
}

#[tokio::test]
async fn a_search_helper_out_of_steps_is_cut_at_8_kib_like_every_other_exit() {
    let (_temp, root, home) = project();
    let lead = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "search_subagent",
                json!({"question": "Where is target_entry?", "path": "src", "max_steps": 1}),
            ),
            MockStep::text("Lead done."),
        ],
    ));
    let long = format!("target_entry is in src/engine.rs:1. {}", "x".repeat(20_000));
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text(long).tool_call("read_file", json!({"path": "src/engine.rs"}))],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 1);
    assert_eq!(results.len(), 1);
    let out = &results[0];
    assert!(!out.is_error, "{}", out.text());
    let text = out.text();
    assert!(text.len() <= 8 * 1024, "{} bytes", text.len());
    assert!(text.ends_with("[conclusion truncated at 8 KiB]"), "{text}");
    assert_eq!(out.data["truncated"], true);
    assert_eq!(out.data["stopped_at_step_limit"], true);
}
