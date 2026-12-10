//! Helpers started with `background: true`: they run while the parent keeps working, and every
//! report is delivered, or a note saved, before the turn ends.

use async_trait::async_trait;
use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, AgentError, TurnObservation, Update};
use recode_core::paths::Dirs;
use recode_core::{
    CancellationToken, EventStream, LlmError, Message, MessageKind, ModelCaps, ModelRequest,
    Provider,
};
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Sends helper requests to `helper` and everything else to `parent`. Each helper request first
/// waits for a permit from `gate`, so a test decides when a helper may answer. The parent request
/// numbered `hold` (from 0) lets one helper answer and is held until that helper has finished.
struct RoleRouted {
    parent: Arc<MockProvider>,
    helper: Arc<MockProvider>,
    gate: Arc<Semaphore>,
    hold: Arc<AtomicUsize>,
    roots: Arc<std::sync::Mutex<Vec<PathBuf>>>,
}

/// The folder a request's agent works in, from its `Project root:` line.
fn project_root(request: &ModelRequest) -> Option<PathBuf> {
    let system = serde_json::to_string(&request.system).ok()?;
    let start = system.find("Project root: ")? + "Project root: ".len();
    let end = system[start..].find('"')? + start;
    Some(PathBuf::from(&system[start..end]))
}

/// Long enough for a helper whose model has answered to finish its run: no model call is left,
/// only local file checks.
const HELPER_SETTLE: Duration = Duration::from_millis(300);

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
            if self.parent.requests().len() == self.hold.load(Ordering::SeqCst) {
                let answered = self.helper.requests().len();
                self.gate.add_permits(1);
                while self.helper.requests().len() == answered {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(HELPER_SETTLE).await;
            }
            return self.parent.stream(request, cancel).await;
        }
        if let Some(root) = project_root(&request) {
            self.roots.lock().unwrap().push(root);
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
    hold: Arc<AtomicUsize>,
    roots: Arc<std::sync::Mutex<Vec<PathBuf>>>,
}

impl Fixture {
    /// The folders helpers worked in, in the order their first requests arrived.
    fn helper_roots(&self) -> Vec<PathBuf> {
        self.roots.lock().unwrap().clone()
    }

    /// Let `n` more helper requests answer.
    fn release(&self, n: usize) {
        self.gate.add_permits(n);
    }

    /// While the parent's request `n` (from 0) is in flight, let one helper answer and finish.
    fn finish_a_helper_during_parent_request(&self, n: usize) {
        self.hold.store(n, Ordering::SeqCst);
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
    let hold = Arc::new(AtomicUsize::new(usize::MAX));
    let roots = Arc::new(std::sync::Mutex::new(Vec::new()));
    let routed = Arc::new(RoleRouted {
        parent: parent.clone(),
        helper: helper.clone(),
        gate: gate.clone(),
        hold: hold.clone(),
        roots: roots.clone(),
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
        hold,
        roots,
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

/// The helper reports in a request the parent sent, in order.
fn reports(request: &ModelRequest) -> Vec<&Message> {
    request
        .messages
        .iter()
        .filter(|message| message.meta.kind == MessageKind::HelperReport)
        .collect()
}

#[tokio::test]
async fn a_parent_that_finishes_early_waits_for_the_report() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::text("Done."),
            MockStep::text("Done, with the report."),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let mut notices = Vec::new();
    let mut shown = Vec::new();
    let mut observed = 0;
    agent
        .turn_asking_observed_with_cancel(
            "Look around",
            |update| match update {
                Update::Notice(text) => {
                    if text.starts_with("waiting for background helper") {
                        fx.release(1);
                    }
                    notices.push(text.to_string());
                }
                Update::HelperReport { id, tool, output } => {
                    shown.push((id.to_string(), tool.to_string(), output.text()));
                }
                _ => {}
            },
            |observation| {
                if let TurnObservation::HelperReport(message) = observation {
                    assert_eq!(message.meta.kind, MessageKind::HelperReport);
                    observed += 1;
                }
            },
            false,
            |_| recode_core::Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        notices.contains(&"waiting for background helper bg1".to_string()),
        "{notices:?}"
    );
    let requests = fx.parent.requests();
    assert_eq!(requests.len(), 3);
    let delivered = reports(&requests[2]);
    assert_eq!(delivered.len(), 1);
    let text = delivered[0].text();
    assert!(
        text.starts_with("Background helper bg1 (code) finished. Task: Find public.txt"),
        "{text}"
    );
    assert!(text.contains("Evidence: public.txt is present."), "{text}");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].0, "bg1");
    assert_eq!(shown[0].1, "delegate_investigation");
    assert!(shown[0].2.contains("Evidence: public.txt is present."));
    assert_eq!(observed, 1);
}

#[tokio::test]
async fn a_report_finished_mid_reply_waits_for_the_tool_results() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::tool("read_file", json!({"path": "public.txt"})),
            MockStep::text("Done, with the report."),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    // The helper finishes while the parent's second reply, which calls read_file, is in flight.
    fx.finish_a_helper_during_parent_request(1);
    agent.turn("Look around", |_| {}).await.unwrap();
    let requests = fx.parent.requests();
    assert_eq!(requests.len(), 3);
    let messages = &requests[2].messages;
    let at = messages
        .iter()
        .position(|message| message.meta.kind == MessageKind::HelperReport)
        .expect("the report reached the parent's next request");
    assert_eq!(messages[at - 1].meta.kind, MessageKind::ToolResults);
    for (index, message) in messages.iter().enumerate() {
        if !message.tool_calls().is_empty() {
            assert_eq!(
                messages[index + 1].meta.kind,
                MessageKind::ToolResults,
                "a reply's tool results must follow it directly"
            );
        }
    }
}

#[tokio::test]
async fn a_helper_that_fails_stops_the_turn_as_a_blocking_one_does() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::text("Done."),
            MockStep::text("unused"),
        ]),
        vec![MockStep::fail_with(&LlmError::InvalidRequest {
            status: 400,
            message: "rejected".into(),
        })],
        budget(12),
    );
    agent.enable_background_helpers();
    fx.release(1);
    let error = agent.turn("Look around", |_| {}).await.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("background helper bg1"), "{text}");
    assert!(text.contains("no work was retried"), "{text}");
    assert_eq!(fx.parent.requests().len(), 2);
}

/// The saved conversation, with a store attached for the turn.
async fn attach(agent: &mut Agent) -> (Arc<recode_store::Store>, recode_core::TakeId) {
    let store = Arc::new(recode_store::Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    (store, take)
}

fn saved_reports(store: &recode_store::Store, take: &recode_core::TakeId) -> Vec<String> {
    store
        .context(take)
        .unwrap()
        .into_iter()
        .filter(|stored| stored.message.meta.kind == MessageKind::HelperReport)
        .map(|stored| stored.message.text())
        .collect()
}

/// After `release`, give a helper that is still running time to send its held request.
async fn helper_requests_after_release(fx: &Fixture) -> usize {
    fx.release(1);
    tokio::time::sleep(HELPER_SETTLE).await;
    fx.helper.requests().len()
}

#[tokio::test]
async fn cancelling_while_waiting_stops_helpers_at_once_and_removes_their_copies() {
    let (fx, mut agent) = fixture(
        script(vec![start("Find public.txt"), MockStep::text("Done.")]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let (store, take) = attach(&mut agent).await;
    let cancel = CancellationToken::new();
    let cancelled_at = Arc::new(std::sync::Mutex::new(None));
    let canceller = {
        let (cancel, roots, cancelled_at) =
            (cancel.clone(), fx.roots.clone(), cancelled_at.clone());
        tokio::spawn(async move {
            // Cancel once the helper is waiting on its model and the parent waits on the helper.
            while roots.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            *cancelled_at.lock().unwrap() = Some(std::time::Instant::now());
            cancel.cancel();
        })
    };
    let error = agent
        .turn_asking_with_cancel(
            "Look around",
            |_| {},
            false,
            |_| recode_core::Answer::Unavailable,
            cancel,
        )
        .await
        .unwrap_err();
    let elapsed = cancelled_at.lock().unwrap().unwrap().elapsed();
    canceller.await.unwrap();
    assert!(error.to_string().contains("interrupted"), "{error}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    let roots = fx.helper_roots();
    assert_eq!(roots.len(), 1);
    assert!(
        !roots[0].exists(),
        "the helper's copy is still at {}",
        roots[0].display()
    );
    let saved = saved_reports(&store, &take);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(
        saved[0].starts_with(
            "Background helper bg1 (code) was stopped before it finished: the turn was cancelled."
        ),
        "{}",
        saved[0]
    );
    assert_eq!(helper_requests_after_release(&fx).await, 0);
}

#[tokio::test]
async fn reaching_the_request_cap_stops_helpers_with_a_note() {
    // The turn allows 20 requests: start a helper, read 18 times, then finish on the last one.
    let mut steps = vec![start("Find public.txt")];
    steps.extend((0..18).map(|_| MockStep::tool("read_file", json!({"path": "public.txt"}))));
    steps.push(MockStep::text("Done."));
    let (fx, mut agent) = fixture(script(steps), vec![MockStep::text("unused")], budget(40));
    agent.enable_background_helpers();
    let (store, take) = attach(&mut agent).await;
    agent.turn("Look around", |_| {}).await.unwrap();
    assert_eq!(fx.parent.requests().len(), 20);
    let saved = saved_reports(&store, &take);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(
        saved[0].contains("the turn reached its limit of 20 model requests"),
        "{}",
        saved[0]
    );
    assert_eq!(helper_requests_after_release(&fx).await, 0);
}

#[tokio::test]
async fn closing_a_question_waits_for_reports_and_asks_the_model_nothing_more() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::tool(
                "ask_choice",
                json!({"question": "Which part?", "options": ["A", "B"]}),
            ),
            MockStep::text("unused"),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let (store, take) = attach(&mut agent).await;
    agent
        .turn_asking(
            "Look around",
            |update| {
                if let Update::Notice(text) = update
                    && text.starts_with("waiting for background helper")
                {
                    fx.release(1);
                }
            },
            true,
            |_| recode_core::Answer::Dismissed,
        )
        .await
        .unwrap();
    assert_eq!(
        fx.parent.requests().len(),
        2,
        "no model call guesses an answer"
    );
    let saved = saved_reports(&store, &take);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(
        saved[0].contains("Evidence: public.txt is present."),
        "{}",
        saved[0]
    );
}

#[tokio::test]
async fn a_dropped_turn_and_agent_leave_no_helper_running() {
    let (fx, mut agent) = fixture(
        script(vec![start("Find public.txt"), MockStep::text("Done.")]),
        vec![MockStep::text("unused")],
        budget(12),
    );
    agent.enable_background_helpers();
    // The turn waits for the held helper until the timeout drops it mid-wait.
    let dropped = tokio::time::timeout(
        Duration::from_millis(300),
        agent.turn("Look around", |_| {}),
    )
    .await;
    assert!(dropped.is_err());
    drop(agent);
    assert_eq!(helper_requests_after_release(&fx).await, 0);
    let roots = fx.helper_roots();
    assert_eq!(roots.len(), 1);
    assert!(
        !roots[0].exists(),
        "the helper's copy is still at {}",
        roots[0].display()
    );
}

#[tokio::test]
async fn helper_ids_start_again_each_turn() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::text("Done."),
            MockStep::text("Done, with the report."),
            start("Find it again"),
            MockStep::text("Done."),
            MockStep::text("Done, with the second report."),
        ]),
        vec![
            MockStep::text("Evidence: public.txt is present."),
            MockStep::text("Evidence again."),
        ],
        budget(20),
    );
    agent.enable_background_helpers();
    let mut ids = Vec::new();
    for prompt in ["Look around", "Look again"] {
        agent
            .turn(prompt, |update| match update {
                Update::Notice(text) if text.starts_with("waiting for background helper") => {
                    fx.release(1);
                }
                Update::HelperReport { id, .. } => ids.push(id.to_string()),
                _ => {}
            })
            .await
            .unwrap();
    }
    assert_eq!(ids, ["bg1", "bg1"]);
}

/// A helper's report is not cleaned again on its way to the front ends; it needs no second pass
/// because a reply holding a secret stops the helper before any report exists.
#[tokio::test]
async fn a_helper_reply_with_a_secret_stops_without_showing_it() {
    let token = format!("ghp_{}", "a".repeat(36));
    let (fx, mut agent) = fixture(
        script(vec![start("Find the token"), MockStep::text("Done.")]),
        vec![MockStep::text(format!("Evidence: the token is {token}."))],
        budget(12),
    );
    agent.enable_background_helpers();
    let mut shown = Vec::new();
    let result = agent
        .turn_asking_observed_with_cancel(
            "Look around",
            |update| match update {
                Update::Notice(text) if text.starts_with("waiting for background helper") => {
                    fx.release(1);
                }
                Update::HelperReport { output, .. } => shown.push(output.text()),
                _ => {}
            },
            |_| {},
            false,
            |_| recode_core::Answer::Unavailable,
            CancellationToken::new(),
        )
        .await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("did not finish"), "{error}");
    assert!(!error.contains(&token), "{error}");
    assert!(shown.is_empty(), "{shown:?}");
}
