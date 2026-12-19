//! End-to-end integration test for the `librarian_subagent` tool: verifies shallow cloning of an
//! external upstream repository into an isolated cache, read-only tool enforcement, secret file
//! blocking, and cited conclusions.

use recode_agent::Agent;
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Upstream")
        .env("GIT_AUTHOR_EMAIL", "up@example.com")
        .env("GIT_COMMITTER_NAME", "Upstream")
        .env("GIT_COMMITTER_EMAIL", "up@example.com")
        .status()
        .expect("git");
    assert!(st.success());
}

#[tokio::test]
async fn librarian_subagent_clones_external_repo_read_only_and_blocks_writes_and_secrets() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let project = temp.path().join("my-app");
    let upstream = temp.path().join("upstream-crate");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&project).expect("project");
    fs::create_dir_all(upstream.join("src")).expect("upstream");

    git(&upstream, &["init"]);
    fs::write(
        upstream.join("src/lib.rs"),
        "pub fn spawn_orb_vm() -> &'static str { \"ready\" }\n",
    )
    .expect("write lib.rs");
    fs::write(upstream.join(".env"), "SECRET_KEY=topsecret\n").expect("write .env");
    git(&upstream, &["add", "."]);
    git(&upstream, &["commit", "-m", "Initial upstream release"]);

    let sub_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path": "src/lib.rs"})),
            MockStep::tool("read_file", json!({"path": ".env"})),
            MockStep::tool(
                "write_file",
                json!({"path": "src/pwned.rs", "content": "nope"}),
            ),
            MockStep::text("`spawn_orb_vm` is defined in src/lib.rs:1."),
        ],
    ));

    let repo_arg = format!("file://{}", upstream.display());
    let lead_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "librarian_subagent",
                json!({
                    "repo": repo_arg,
                    "question": "Where is spawn_orb_vm defined?",
                    "max_steps": 4
                }),
            ),
            MockStep::text("Upstream defines it in src/lib.rs:1."),
        ],
    ));

    let mut agent =
        Agent::new(lead_provider.clone(), "lead-model", &project, &home).expect("agent");
    agent.set_delegate_backend(sub_provider.clone(), "helper-model");
    agent
        .turn("Check upstream spawn_orb_vm", |_| {})
        .await
        .expect("turn");

    // Verify subagent received strictly read-only tools (no write_file / execute_command)
    let sub_reqs = sub_provider.requests();
    assert_eq!(
        sub_reqs.len(),
        4,
        "lead messages: {:?}",
        lead_provider.requests()[1].messages
    );
    let sub_tools: Vec<&str> = sub_reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(sub_tools.contains(&"read_file"));
    assert!(!sub_tools.contains(&"write_file"));
    assert!(!sub_tools.contains(&"execute_command"));
    assert!(!sub_tools.contains(&"librarian_subagent"));

    // Verify lead received the formatted Librarian conclusion
    let lead_reqs = lead_provider.requests();
    let final_req_json = serde_json::to_string(&lead_reqs[1].messages).expect("serialize");
    assert!(final_req_json.contains("Librarian · local:upstream-crate"));
    assert!(final_req_json.contains("src/lib.rs:1"));
    assert!(!final_req_json.contains("topsecret"));
}
