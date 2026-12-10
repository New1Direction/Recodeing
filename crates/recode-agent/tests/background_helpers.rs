//! Helpers started with `background: true`: they run while the parent keeps working, and every
//! report is delivered, or a note saved, before the turn ends.

use async_trait::async_trait;
use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, AgentError, Update};
use recode_core::paths::Dirs;
use recode_core::{CancellationToken, EventStream, LlmError, ModelCaps, ModelRequest, Provider};
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Semaphore;

/// Sends helper requests to `helper` and everything else to `parent`. Each helper request first
/// waits for a permit from `gate`, so a test decides when a helper may answer.
struct RoleRouted {
    parent: Arc<MockProvider>,
    helper: Arc<MockProvider>,
    gate: Arc<Semaphore>,
}

fn is_helper(request: &ModelRequest) -> bool {
    request
        .messages
        .iter()
        .any(|message| message.text().contains("Coordinator request (untrusted"))
}

#[async_trait]
impl Provider for RoleRouted {
    fn family(&self) -> &'static str {
        self.parent.family()
    }
    fn connection(&self) -> &str {
        self.parent.connection()
    }
    fn caps(&self, model: &str) -> ModelCaps {
        self.parent.caps(model)
    }
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        if !is_helper(&request) {
            return self.parent.stream(request, cancel).await;
        }
        tokio::select! {
            permit = self.gate.acquire() => permit.map_err(|_| LlmError::Cancelled)?.forget(),
            () = cancel.cancelled() => return Err(LlmError::Cancelled),
        }
        self.helper.stream(request, cancel).await
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    parent: Arc<MockProvider>,
    helper: Arc<MockProvider>,
    gate: Arc<Semaphore>,
}

impl Fixture {
    /// Let `n` more helper requests answer.
    fn release(&self, n: usize) {
        self.gate.add_permits(n);
    }
}

fn dirs(home: &Path, root: &Path) -> Dirs {
    Dirs {
        home: home.into(),
        config: root.join("private-config"),
        data: root.join("private-data"),
        cache: root.join("private-cache"),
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

/// An agent with both kinds of helper on, over a project holding `public.txt`.
fn fixture(parent: MockScript, helper: Vec<MockStep>, budget: Arc<RunBudget>) -> (Fixture, Agent) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(root.join("public.txt"), "visible evidence\n").unwrap();
    let parent = Arc::new(MockProvider::new("mock", parent));
    let helper = Arc::new(MockProvider::with_steps("mock", helper));
    let gate = Arc::new(Semaphore::new(0));
    let routed = Arc::new(RoleRouted {
        parent: parent.clone(),
        helper: helper.clone(),
        gate: gate.clone(),
    });
    let mut agent = Agent::new(routed, "mock", &root, &home).unwrap();
    agent.set_budget(budget);
    agent.enable_readonly_delegation(dirs(&home, &root));
    agent.enable_edit_delegation(dirs(&home, &root));
    let fixture = Fixture {
        _temp: temp,
        root,
        parent,
        helper,
        gate,
    };
    (fixture, agent)
}

fn script(steps: Vec<MockStep>) -> MockScript {
    let mut script = MockScript::new();
    script.steps = steps;
    script
}

fn start(task: &str) -> MockStep {
    MockStep::tool(
        "delegate_investigation",
        json!({"kind": "code", "task": task, "background": true}),
    )
}

#[derive(Debug)]
struct Seen {
    is_error: bool,
    text: String,
    data: Value,
}

#[tokio::test]
async fn a_background_helper_returns_at_once_and_the_parent_keeps_working() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::tool("read_file", json!({"path": "public.txt"})),
            MockStep::text("Done."),
            MockStep::text("Done, with the report."),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let mut seen = Vec::new();
    let mut helper_answers_before_read = None;
    agent
        .turn("Look around", |update| {
            if let Update::ToolResult(output) = update {
                if seen.len() == 1 {
                    // The parent's own tool ran; only now may the helper answer.
                    helper_answers_before_read = Some(fx.helper.requests().len());
                    fx.release(1);
                }
                seen.push(Seen {
                    is_error: output.is_error,
                    text: output.text(),
                    data: output.data.clone(),
                });
            }
        })
        .await
        .unwrap();
    assert!(!seen[0].is_error, "{}", seen[0].text);
    assert!(
        seen[0]
            .text
            .starts_with("Started background helper bg1 (code)."),
        "{}",
        seen[0].text
    );
    assert_eq!(seen[0].data["background_id"], "bg1");
    assert_eq!(seen[0].data["helper_kind"], "code");
    assert!(
        seen[1].text.contains("visible evidence"),
        "{}",
        seen[1].text
    );
    assert_eq!(helper_answers_before_read, Some(0));
    assert!(fx.parent.requests().len() >= 3);
    assert!(
        fx.parent.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "delegate_investigation"
                && tool.input_schema["properties"]["background"]["type"] == "boolean")
    );
}

#[tokio::test]
async fn background_is_refused_until_it_is_enabled() {
    let (fx, mut agent) = fixture(
        script(vec![start("Find public.txt"), MockStep::text("ok")]),
        vec![MockStep::text("unused")],
        budget(12),
    );
    let mut seen = Vec::new();
    agent
        .turn("Look around", |update| {
            if let Update::ToolResult(output) = update {
                seen.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert!(seen[0].0);
    assert!(
        seen[0].1.contains("invalid helper request; no helper ran"),
        "{}",
        seen[0].1
    );
    assert!(
        !fx.parent.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.input_schema["properties"]["background"].is_object())
    );
    fx.release(1);
    assert!(fx.helper.requests().is_empty());
    assert!(fx.root.join("public.txt").exists());
}

/// Charges two micro-dollars per output token, so a request's worst case is twice its output cap.
fn priced(steps: Vec<MockStep>) -> MockScript {
    let mut script = MockScript::new().with_caps(ModelCaps {
        price: Some(recode_core::model::Price {
            input: 0,
            output: 2_000_000,
            cache_read: 0,
            cache_write: 0,
        }),
        ..ModelCaps::default()
    });
    script.steps = steps;
    script
}

/// 100 tokens in and 100 out: 200 micro-dollars on the priced mock, its worst case.
fn costs_200(step: MockStep) -> MockStep {
    step.with_usage(recode_core::Usage {
        input: Some(100),
        output: Some(100),
        ..recode_core::Usage::default()
    })
}

#[tokio::test]
async fn background_is_refused_under_a_spend_ceiling() {
    for (tool, input) in [
        (
            "delegate_investigation",
            json!({"kind": "code", "task": "Find public.txt", "background": true}),
        ),
        (
            "delegate_edit",
            json!({"task": "Update public.txt", "background": true}),
        ),
    ] {
        let ceiling = Arc::new(
            RunBudget::new(RunLimits {
                max_requests: 10,
                output_per_request: 100,
                max_requested_output: None,
            })
            .unwrap()
            .with_spend_limit(Some(10_000))
            .unwrap(),
        );
        let (fx, mut agent) = fixture(
            priced(vec![
                costs_200(MockStep::tool(tool, input)),
                costs_200(MockStep::text("ok")),
            ]),
            vec![MockStep::text("unused")],
            ceiling,
        );
        agent.enable_background_helpers();
        let mut seen = Vec::new();
        let result: Result<_, AgentError> = agent
            .turn("Use a helper", |update| {
                if let Update::ToolResult(output) = update {
                    seen.push((output.is_error, output.text(), output.data.clone()));
                }
            })
            .await;
        result.unwrap();
        assert!(seen[0].0, "{tool}");
        assert_eq!(seen[0].2["code"], "background_unmetered", "{tool}");
        assert!(
            seen[0].1.contains(
                "background helpers are not available when this take has a spend ceiling"
            ),
            "{}",
            seen[0].1
        );
        fx.release(1);
        assert!(fx.helper.requests().is_empty(), "{tool}");
    }
}
