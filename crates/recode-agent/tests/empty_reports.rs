//! An empty report, first or corrected, fails that helper's call with code `empty_report` for
//! every kind of helper; the parent's turn always goes on.

use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, Update};
use recode_core::ToolOutput;
use recode_core::paths::Dirs;
use recode_llm::{MockProvider, MockRule, MockScript, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn dirs(home: &Path) -> Dirs {
    Dirs {
        home: home.into(),
        config: home.join("config"),
        data: home.join("data"),
        cache: home.join("cache"),
    }
}

fn budget(max_requests: u32) -> Arc<RunBudget> {
    Arc::new(
        RunBudget::new(RunLimits {
            max_requests,
            output_per_request: 1024,
            max_requested_output: None,
        })
        .unwrap(),
    )
}

fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("src/engine.rs"), "fn target_entry() {}\n").unwrap();
    fs::write(root.join("status.txt"), "initial\n").unwrap();
    (temp, root, home)
}

/// Run one lead turn, which must not stop, and keep every tool result the lead got.
async fn lead_turn(agent: &mut Agent) -> Vec<ToolOutput> {
    let mut results = Vec::new();
    agent
        .turn("Use a helper", |update| {
            if let Update::ToolResult(output) = update {
                results.push(output.clone());
            }
        })
        .await
        .expect("an empty report never stops the turn");
    results
}

fn failed_empty(results: &[ToolOutput]) -> String {
    assert_eq!(results.len(), 1);
    assert!(results[0].is_error, "{}", results[0].text());
    assert_eq!(
        results[0].data["code"],
        "empty_report",
        "{}",
        results[0].text()
    );
    results[0].text()
}

fn lead(call: MockStep) -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![call, MockStep::text("Lead done.")],
    ))
}

#[tokio::test]
async fn an_empty_search_report_fails_the_call() {
    let (_temp, root, home) = project();
    let lead = lead(MockStep::tool(
        "search_subagent",
        json!({"question": "Where is target_entry?", "max_steps": 2}),
    ));
    let helper = Arc::new(MockProvider::with_steps("mock", vec![MockStep::text("")]));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper, "helper-model");

    let results = lead_turn(&mut agent).await;

    let text = failed_empty(&results);
    assert!(text.contains("sent an empty report"), "{text}");
    assert_eq!(lead.request_count(), 2);
}

fn read_only(provider: Arc<MockProvider>, root: &Path, home: &Path) -> Agent {
    let mut agent = Agent::new(provider, "mock", root, home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(home));
    agent
}

#[tokio::test]
async fn an_empty_read_only_report_fails_the_call() {
    let (_temp, root, home) = project();
    let lead = lead(MockStep::tool(
        "delegate_investigation",
        json!({"kind": "code", "task": "Where is the status kept?"}),
    ));
    let helper = Arc::new(MockProvider::with_steps("mock", vec![MockStep::text("")]));
    let mut agent = read_only(lead.clone(), &root, &home);
    agent.set_delegate_backend(helper, "helper-model");

    let results = lead_turn(&mut agent).await;

    let text = failed_empty(&results);
    assert!(text.contains("code helper sent an empty report"), "{text}");
    assert_eq!(lead.request_count(), 2);
}

#[tokio::test]
async fn an_empty_corrected_read_only_report_fails_the_call() {
    let (_temp, root, home) = project();
    let lead = lead(MockStep::tool(
        "delegate_investigation",
        json!({"kind": "code", "task": "Where is the status kept?"}),
    ));
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("It is in status.txt:5."), MockStep::text("")],
    ));
    let mut agent = read_only(lead.clone(), &root, &home);
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent).await;

    assert_eq!(helper.request_count(), 2);
    let text = failed_empty(&results);
    assert!(
        text.contains("when asked to correct its citations"),
        "{text}"
    );
}

#[tokio::test]
async fn an_empty_report_in_a_read_only_batch_is_marked_and_the_others_returned() {
    let (_temp, root, home) = project();
    let task = |id: &str, text: &str| json!({"id": id, "kind": "code", "task": text});
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks": [task("alpha", "task alpha"), task("beta", "task beta")]}),
        ))
        .step(MockStep::text("Lead done."))
        .rule(MockRule::when_user_says("task beta", MockStep::text("")))
        .rule(MockRule::when_user_says(
            "task alpha",
            MockStep::text("Alpha: status.txt:1."),
        ));
    let mut agent = read_only(Arc::new(MockProvider::new("mock", script)), &root, &home);

    let results = lead_turn(&mut agent).await;

    assert!(!results[0].is_error, "{}", results[0].text());
    let batch: Value = serde_json::from_str(&results[0].text()).unwrap();
    assert_eq!(batch["results"][0]["status"], "ok");
    assert_eq!(batch["results"][1]["status"], "failed");
    assert_eq!(batch["results"][1]["code"], "empty_report");
}

#[cfg(unix)]
#[tokio::test]
async fn an_empty_cli_helper_report_fails_the_call() {
    use recode_agent::cli_worker::{ExternalCliKind, ExternalCliWorkerConfig};
    use std::os::unix::fs::PermissionsExt;

    let (temp, root, home) = project();
    let script = temp.path().join("mock-claude");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let lead = lead(MockStep::tool(
        "delegate_investigation",
        json!({"kind": "code", "task": "Where is the status kept?"}),
    ));
    let mut agent = read_only(lead.clone(), &root, &home);
    let mut cli = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
    cli.binary_override = Some(script);
    agent.set_external_cli_worker(cli);

    let results = lead_turn(&mut agent).await;

    failed_empty(&results);
    assert_eq!(lead.request_count(), 2);
}

fn editable(provider: Arc<MockProvider>, root: &Path, home: &Path) -> Agent {
    let mut agent = Agent::new(provider, "mock", root, home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_edit_delegation(dirs(home));
    agent
}

#[tokio::test]
async fn an_empty_editable_helper_summary_fails_the_call() {
    let (_temp, root, home) = project();
    let lead = lead(MockStep::tool(
        "delegate_edit",
        json!({"task": "Update status.txt"}),
    ));
    let helper = Arc::new(MockProvider::with_steps("mock", vec![MockStep::text("")]));
    let mut agent = editable(lead.clone(), &root, &home);
    agent.set_delegate_backend(helper, "helper-model");

    let results = lead_turn(&mut agent).await;

    let text = failed_empty(&results);
    assert!(
        text.contains("editable helper sent an empty report"),
        "{text}"
    );
    assert_eq!(lead.request_count(), 2);
}

#[tokio::test]
async fn an_empty_summary_in_an_editable_batch_fails_the_call() {
    let (_temp, root, home) = project();
    let task = |id: &str, text: &str| json!({"id": id, "task": text});
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_edits",
            json!({"tasks": [task("alpha", "draft alpha"), task("beta", "draft beta")]}),
        ))
        .step(MockStep::text("Lead done."))
        .rule(MockRule::when_user_says("draft beta", MockStep::text("")))
        .rule(MockRule::when_user_says(
            "draft alpha",
            MockStep::text("Alpha drafted nothing."),
        ));
    let provider = Arc::new(MockProvider::new("mock", script));
    let mut agent = editable(provider.clone(), &root, &home);
    agent.enable_parallel_edit_delegation().unwrap();

    let results = lead_turn(&mut agent).await;

    let text = failed_empty(&results);
    assert!(text.contains("beta"), "{text}");
    assert!(!text.contains("alpha"), "{text}");
}
