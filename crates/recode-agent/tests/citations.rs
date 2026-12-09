//! The citation check on the search helper and the read-only helper: a `path:line` that names no
//! line goes back to the helper once, and the call fails if it is still wrong.

use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, Update};
use recode_core::paths::Dirs;
use recode_core::{ModelRequest, ToolOutput};
use recode_llm::{MockProvider, MockRule, MockScript, MockStep};
use serde_json::json;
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

/// A project with `src/engine.rs` (one line) and `status.txt` (one line), and a home folder.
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

fn last_user_text(request: &ModelRequest) -> String {
    request.messages.last().unwrap().text()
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

fn search_lead() -> Arc<MockProvider> {
    search_lead_with(2)
}

fn search_lead_with(max_steps: u32) -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "search_subagent",
                json!({"question": "Where is target_entry?", "path": "src", "max_steps": max_steps}),
            ),
            MockStep::text("Lead done."),
        ],
    ))
}

fn read_engine() -> MockStep {
    MockStep::tool("read_file", json!({"path": "src/engine.rs"}))
}

/// The one tool result the lead got, which must be a failed call with code `bad_citations`.
fn failed_with_bad_citations(results: &[ToolOutput]) -> String {
    assert_eq!(results.len(), 1);
    let failed = &results[0];
    assert!(failed.is_error, "{}", failed.text());
    assert_eq!(failed.data["code"], "bad_citations", "{}", failed.text());
    failed.text()
}

#[tokio::test]
async fn the_search_helper_is_asked_once_to_fix_a_citation_that_names_no_line() {
    let (_temp, root, home) = project();
    let lead = search_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("`target_entry` is in src/engine.rs:9."),
            MockStep::text("`target_entry` is in src/engine.rs:1."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 2);
    let correction = last_user_text(&helper.requests()[1]);
    assert!(
        correction.contains("- `src/engine.rs:9`: src/engine.rs has 1 line"),
        "{correction}"
    );
    assert_eq!(results.len(), 1);
    assert!(!results[0].is_error, "{}", results[0].text());
    assert!(results[0].text().contains("src/engine.rs:1"));
    assert!(!results[0].text().contains("engine.rs:9"));
}

#[tokio::test]
async fn the_search_call_fails_when_a_citation_is_still_wrong_and_the_turn_goes_on() {
    let (_temp, root, home) = project();
    let lead = search_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("`target_entry` is in src/engine.rs:9."),
            MockStep::text("`target_entry` is in src/engine.rs:9, I am sure."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 2, "sent back once, not twice");
    assert_eq!(results.len(), 1);
    let failed = &results[0];
    assert!(failed.is_error);
    assert!(
        failed
            .text()
            .contains("the search helper's report still cites lines that do not exist"),
        "{}",
        failed.text()
    );
    assert!(failed.text().contains("`src/engine.rs:9`"));
    assert_eq!(failed.data["code"], "bad_citations");
    assert_eq!(lead.request_count(), 2, "the lead's turn went on");
}

fn helper_lead() -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "delegate_investigation",
                json!({"kind": "code", "task": "Where is the status kept?"}),
            ),
            MockStep::text("Lead done."),
        ],
    ))
}

#[tokio::test]
async fn the_read_only_helper_is_asked_once_to_fix_a_citation_that_names_no_line() {
    let (_temp, root, home) = project();
    let lead = helper_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("The status is in status.txt:5."),
            MockStep::text("The status is in status.txt:1."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Look into the status").await;

    assert_eq!(helper.request_count(), 2);
    let correction = last_user_text(&helper.requests()[1]);
    assert!(
        correction.contains("- `status.txt:5`: status.txt has 1 line"),
        "{correction}"
    );
    assert_eq!(results.len(), 1);
    assert!(!results[0].is_error, "{}", results[0].text());
    assert!(results[0].text().contains("status.txt:1"));
    assert!(!results[0].text().contains("status.txt:5"));
}

#[tokio::test]
async fn the_read_only_helper_call_fails_when_a_citation_is_still_wrong_and_the_turn_goes_on() {
    let (_temp, root, home) = project();
    let lead = helper_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("The status is in status.txt:5."),
            MockStep::text("The status is in status.txt:5 and src/missing.rs:2."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Look into the status").await;

    assert_eq!(helper.request_count(), 2);
    assert_eq!(results.len(), 1);
    let failed = &results[0];
    assert!(failed.is_error);
    let text = failed.text();
    assert!(
        text.contains("the code helper's report still cites lines that do not exist"),
        "{text}"
    );
    assert!(
        text.contains("`status.txt:5`: status.txt has 1 line"),
        "{text}"
    );
    assert!(text.contains("`src/missing.rs:2`"), "{text}");
    assert_eq!(failed.data["code"], "bad_citations");
    assert_eq!(lead.request_count(), 2, "the lead's turn went on");
}

/// A batch of two read-only helpers, `alpha` and `beta`, whose reports come from `alpha_says` and
/// `beta_says`; any correction gets `corrected`.
fn batch_lead(alpha_says: &str, beta_says: &str, corrected: &str) -> Arc<MockProvider> {
    let task = |id: &str, text: &str| json!({"id": id, "kind": "code", "task": text});
    let script = MockScript::new()
        .step(MockStep::tool(
            "delegate_investigations",
            json!({"tasks": [task("alpha", "task alpha"), task("beta", "task beta")]}),
        ))
        .step(MockStep::text("Lead done."))
        .rule(MockRule::when_user_says(
            "Some citations in your report",
            MockStep::text(corrected),
        ))
        .rule(MockRule::when_user_says(
            "task beta",
            MockStep::text(beta_says),
        ))
        .rule(MockRule::when_user_says(
            "task alpha",
            MockStep::text(alpha_says),
        ));
    Arc::new(MockProvider::new("mock", script))
}

fn batch_rows(output: &ToolOutput) -> Vec<serde_json::Value> {
    let batch: serde_json::Value = serde_json::from_str(&output.text()).unwrap();
    assert_eq!(batch["format"], "recode-helper-batch@v2");
    batch["results"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_helper_batch_returns_the_good_reports_and_marks_the_one_with_a_wrong_citation() {
    let (_temp, root, home) = project();
    let provider = batch_lead(
        "Alpha: status.txt:1.",
        "Beta: status.txt:7.",
        "Beta: status.txt:7.",
    );
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));

    let results = lead_turn(&mut agent, "Coordinate").await;

    assert_eq!(results.len(), 1);
    let out = &results[0];
    assert!(!out.is_error, "{}", out.text());
    let rows = batch_rows(out);
    assert_eq!(rows[0]["id"], "alpha");
    assert_eq!(rows[0]["status"], "ok");
    assert!(rows[0]["report"].as_str().unwrap().contains("status.txt:1"));
    assert_eq!(rows[1]["id"], "beta");
    assert_eq!(rows[1]["status"], "failed");
    assert_eq!(rows[1]["code"], "bad_citations");
    assert!(rows[1].get("report").is_none(), "{}", rows[1]);
    let error = rows[1]["error"].as_str().unwrap();
    assert!(
        error.contains("still cites lines that do not exist"),
        "{error}"
    );
    assert_eq!(rows[1]["citations"][0]["citation"], "status.txt:7");
    assert_eq!(out.data["helpers"][1]["code"], "bad_citations");
    assert_eq!(out.data["failed"], 1);
    let last = provider.requests().last().unwrap().clone();
    assert_eq!(last.model, "mock", "the lead's turn went on");
}

#[tokio::test]
async fn a_helper_batch_where_every_report_failed_is_an_error_with_a_code() {
    let (_temp, root, home) = project();
    let provider = batch_lead(
        "Alpha: status.txt:9.",
        "Beta: status.txt:7.",
        "Still status.txt:8.",
    );
    let mut agent = Agent::new(provider.clone(), "mock", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));

    let results = lead_turn(&mut agent, "Coordinate").await;

    let out = &results[0];
    assert!(out.is_error, "{}", out.text());
    assert_eq!(out.data["code"], "bad_citations");
    assert!(batch_rows(out).iter().all(|row| row["status"] == "failed"));
}

#[cfg(unix)]
#[tokio::test]
async fn an_external_cli_helper_is_run_once_more_to_fix_a_citation() {
    use recode_agent::cli_worker::{ExternalCliKind, ExternalCliWorkerConfig};
    use std::os::unix::fs::PermissionsExt;

    let (temp, root, home) = project();
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let script = bin.join("mock-claude");
    let runs = temp.path().join("runs.txt");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\necho run >> '{}'\ncase \"$*\" in\n  *'Some citations in your report'*) echo 'The status is in status.txt:1.' ;;\n  *) echo 'The status is in status.txt:5.' ;;\nesac\n",
            runs.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let lead = helper_lead();
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));
    let mut cli = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
    cli.binary_override = Some(script);
    agent.set_external_cli_worker(cli);

    let results = lead_turn(&mut agent, "Look into the status").await;

    assert_eq!(fs::read_to_string(&runs).unwrap().lines().count(), 2);
    assert_eq!(results.len(), 1);
    assert!(!results[0].is_error, "{}", results[0].text());
    assert!(results[0].text().contains("status.txt:1"));
}

#[tokio::test]
async fn an_empty_corrected_report_fails_the_search_call() {
    let (_temp, root, home) = project();
    let lead = search_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("`target_entry` is in src/engine.rs:9."),
            MockStep::text(""),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 2);
    assert_eq!(results.len(), 1);
    assert!(results[0].is_error);
    assert_eq!(results[0].data["code"], "empty_report");
    let text = results[0].text();
    assert!(text.contains("sent an empty report"), "{text}");
    assert!(text.contains("`src/engine.rs:9`"), "{text}");
}

#[tokio::test]
async fn the_search_correction_gets_only_the_steps_the_first_report_left() {
    let (_temp, root, home) = project();
    let lead = search_lead_with(3);
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            read_engine(),
            MockStep::text("`target_entry` is in src/engine.rs:9."),
            read_engine(),
            MockStep::text("`target_entry` is in src/engine.rs:1."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(
        helper.request_count(),
        3,
        "three steps in all, not three more"
    );
    assert_eq!(results.len(), 1);
    assert!(results[0].is_error, "{}", results[0].text());
    assert_eq!(lead.request_count(), 2, "the lead's turn went on");
}

#[tokio::test]
async fn a_search_report_that_used_every_step_fails_without_a_correction() {
    let (_temp, root, home) = project();
    let lead = search_lead_with(2);
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            read_engine(),
            MockStep::text("`target_entry` is in src/engine.rs:9."),
            MockStep::text("`target_entry` is in src/engine.rs:1."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 2);
    let text = failed_with_bad_citations(&results);
    assert!(text.contains("no requests left"), "{text}");
}

/// A native helper's turn refuses credential-like text, and a CLI helper's output is redacted
/// before the check, so a key-shaped citation fails the call without showing the key.
#[cfg(unix)]
#[tokio::test]
async fn a_key_shaped_citation_never_shows_the_key_or_stops_the_turn() {
    use recode_agent::cli_worker::{ExternalCliKind, ExternalCliWorkerConfig};
    use std::os::unix::fs::PermissionsExt;

    let (temp, root, home) = project();
    let key = format!("sk-{}", "A".repeat(32));
    let script = temp.path().join("mock-claude");
    fs::write(&script, format!("#!/bin/sh\necho 'See src/{key}.rs:1.'\n")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let lead = helper_lead();
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_budget(budget(8));
    agent.enable_readonly_delegation(dirs(&home));
    let mut cli = ExternalCliWorkerConfig::new(ExternalCliKind::Claude);
    cli.binary_override = Some(script);
    agent.set_external_cli_worker(cli);

    let results = lead_turn(&mut agent, "Look into the status").await;

    let text = failed_with_bad_citations(&results);
    assert!(!text.contains(&key), "{text}");
    assert!(!results[0].data.to_string().contains(&key));
    assert_eq!(lead.request_count(), 2, "the lead's turn went on");
}

#[tokio::test]
async fn an_address_and_port_is_not_sent_back_as_a_citation() {
    let (_temp, root, home) = project();
    let lead = search_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text(
            "The dashboard listens on 127.0.0.1:8080; see src/engine.rs:1.",
        )],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 1);
    assert!(!results[0].is_error, "{}", results[0].text());
}

#[tokio::test]
async fn the_read_only_helper_correction_counts_against_its_eight_requests() {
    let (_temp, root, home) = project();
    let lead = helper_lead();
    let mut steps: Vec<MockStep> = (0..7)
        .map(|_| MockStep::tool("read_file", json!({"path": "status.txt"})))
        .collect();
    steps.push(MockStep::text("The status is in status.txt:5."));
    steps.push(MockStep::text("The status is in status.txt:1."));
    let helper = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_budget(budget(20));
    agent.enable_readonly_delegation(dirs(&home));
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Look into the status").await;

    assert_eq!(helper.request_count(), 8, "eight requests in all");
    let text = failed_with_bad_citations(&results);
    assert!(text.contains("no requests left"), "{text}");
}

#[tokio::test]
async fn a_line_cited_in_words_is_sent_back_asking_for_path_line() {
    let (_temp, root, home) = project();
    let lead = search_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("`target_entry` is on line 1 of src/engine.rs."),
            MockStep::text("`target_entry` is in src/engine.rs:1."),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 2);
    let correction = last_user_text(&helper.requests()[1]);
    assert!(
        correction.contains("- `line 1 of src/engine.rs`: write it as path:line"),
        "{correction}"
    );
    assert!(
        correction.contains("Write every citation as path:line or path:start-end"),
        "{correction}"
    );
    assert!(!results[0].is_error, "{}", results[0].text());
}

#[tokio::test]
async fn a_bare_file_name_an_anchor_and_a_windows_path_are_checked() {
    let (_temp, root, home) = project();
    std::fs::write(root.join("Makefile"), "all:\n\ttrue\n").unwrap();
    let lead = search_lead();
    let helper = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text(
                "Run Makefile:7, then see src\\engine.rs:1 and src/engine.rs#L1. note:3",
            ),
            MockStep::text(
                "Run Makefile:2, then see src\\engine.rs:1 and src/engine.rs#L1. note:3",
            ),
        ],
    ));
    let mut agent = Agent::new(lead.clone(), "lead-model", &root, &home).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper-model");

    let results = lead_turn(&mut agent, "Find target_entry").await;

    assert_eq!(helper.request_count(), 2);
    let correction = last_user_text(&helper.requests()[1]);
    assert!(
        correction.contains("- `Makefile:7`: Makefile has 2 lines"),
        "{correction}"
    );
    assert!(!correction.contains("engine.rs"), "{correction}");
    assert!(!correction.contains("note:3"), "{correction}");
    assert!(!results[0].is_error, "{}", results[0].text());
}
