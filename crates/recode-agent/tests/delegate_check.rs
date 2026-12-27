//! The person's check of what an editing helper proposes: where it runs, and what it may see.

use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, DelegateVerificationConfig};
use recode_core::paths::Dirs;
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// One proposal, checked with `command`. Returns what the main model was told of it, or why the turn ended.
async fn proposal(top: &Path, command: &str, use_sandbox: bool) -> String {
    let (root, home) = (top.join("project"), top.join("home"));
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("status.txt"), "before\n").unwrap();
    let lead = Arc::new(MockProvider::with_steps(
        "lead",
        vec![
            MockStep::tool("delegate_edit", json!({"task": "Update status.txt"})),
            MockStep::text("Done."),
        ],
    ));
    let write = json!({"path": "status.txt", "content": "after\n"});
    let helper = Arc::new(MockProvider::with_steps(
        "helper",
        vec![
            MockStep::tool("read_file", json!({"path": "status.txt"}))
                .tool_call("write_file", write),
            MockStep::text("Updated."),
        ],
    ));
    let limits = RunLimits {
        max_requests: 8,
        output_per_request: 1024,
        max_requested_output: None,
    };
    let mut agent = Agent::new(lead.clone(), "lead", &root, &home).unwrap();
    agent.set_budget(Arc::new(RunBudget::new(limits).unwrap()));
    agent.enable_edit_delegation(Dirs {
        home: home.clone(),
        config: home.join("config"),
        data: home.join("data"),
        cache: home.join("cache"),
    });
    agent.set_delegate_backend(helper, "helper");
    agent.set_delegate_verification(DelegateVerificationConfig {
        command: command.into(),
        max_retries: 1,
        escalation_backend: None,
        use_sandbox,
    });
    if let Err(error) = agent.turn("Go", |_| {}).await {
        return error.to_string();
    }
    let last = lead.requests().pop().unwrap();
    serde_json::to_string(&last.messages).unwrap()
}

// The box in the dashboard did nothing: the check ran on the host either way. An agent without a launcher has no
// sandbox to run it in.
#[tokio::test]
async fn a_check_for_the_sandbox_does_not_run_where_there_is_none() {
    let top = tempfile::tempdir().unwrap();
    let mark = top.path().join("ran");

    let told = proposal(top.path(), &format!("touch '{}'", mark.display()), true).await;

    assert!(!mark.exists(), "the check ran outside of the sandbox");
    assert!(told.contains("the check did not run"), "{told}");
}

// It got every variable but a list of keys. Cargo sets this one for tests.
#[tokio::test]
async fn a_check_on_the_host_gets_the_variables_that_commands_get() {
    let top = tempfile::tempdir().unwrap();

    let told = proposal(top.path(), "test -z \"$CARGO_PKG_NAME\"", false).await;

    assert!(told.contains("local-snapshot"), "{told}");
    assert!(told.contains("\\\"passed\\\":true"), "{told}");
}

// The diff is made after the check, against a copy that the check could reach.
#[tokio::test]
async fn a_check_that_changes_what_the_proposal_is_compared_with_ends_it() {
    let top = tempfile::tempdir().unwrap();
    // The baseline is the other folder with this file beside the helper's own.
    let command = "for file in ../*/status.txt ../../*/status.txt; do echo after > \"$file\"; done";

    let told = proposal(top.path(), command, false).await;

    assert!(told.contains("there is no proposal"), "{told}");
}
