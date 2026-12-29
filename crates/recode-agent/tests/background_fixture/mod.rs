//! The shared fixture for background helper tests: a provider that routes helper requests
//! to their own script and lets a test decide when a helper may answer.
#![allow(dead_code, unused_imports)]

pub use async_trait::async_trait;
pub use recode_agent::budget::{RunBudget, RunLimits};
pub use recode_agent::{Agent, AgentError, TurnObservation, Update};
pub use recode_core::paths::Dirs;
pub use recode_core::{
    CancellationToken, EventStream, LlmError, Message, MessageKind, ModelCaps, ModelRequest,
    Provider,
};
pub use recode_llm::{MockProvider, MockScript, MockStep};
pub use serde_json::{Value, json};
pub use std::fs;
pub use std::path::{Path, PathBuf};
pub use std::sync::Arc;
pub use std::sync::atomic::{AtomicUsize, Ordering};
pub use std::time::Duration;
pub use tokio::sync::Semaphore;

/// Sends helper requests to `helper` and everything else to `parent`. Each helper request first
/// waits for a permit from `gate`, so a test decides when a helper may answer. The parent request
/// numbered `hold` (from 0) lets one helper answer and is held until that helper has finished.
pub struct RoleRouted {
    parent: Arc<MockProvider>,
    helper: Arc<MockProvider>,
    gate: Arc<Semaphore>,
    hold: Arc<AtomicUsize>,
    wait: Arc<AtomicUsize>,
    roots: Arc<std::sync::Mutex<Vec<PathBuf>>>,
}

/// The folder a request's agent works in, from its `Project root:` line.
pub fn project_root(request: &ModelRequest) -> Option<PathBuf> {
    let system = serde_json::to_string(&request.system).ok()?;
    let start = system.find("Project root: ")? + "Project root: ".len();
    let end = system[start..].find('"')? + start;
    Some(PathBuf::from(&system[start..end]))
}

/// Long enough for a helper whose model has answered to finish its run: no model call is left,
/// only local file checks.
pub const HELPER_SETTLE: Duration = Duration::from_millis(300);

pub fn is_helper(request: &ModelRequest) -> bool {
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
            if self.parent.requests().len() == self.wait.load(Ordering::SeqCst) {
                // Keep the parent at this step until a helper has actually acquired its permit.
                while self.roots.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            }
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

pub struct Fixture {
    pub _temp: tempfile::TempDir,
    pub root: PathBuf,
    pub parent: Arc<MockProvider>,
    pub helper: Arc<MockProvider>,
    pub gate: Arc<Semaphore>,
    pub hold: Arc<AtomicUsize>,
    pub wait: Arc<AtomicUsize>,
    pub roots: Arc<std::sync::Mutex<Vec<PathBuf>>>,
}

impl Fixture {
    /// The folders helpers worked in, in the order their first requests arrived.
    pub fn helper_roots(&self) -> Vec<PathBuf> {
        self.roots.lock().unwrap().clone()
    }

    /// Let `n` more helper requests answer.
    pub fn release(&self, n: usize) {
        self.gate.add_permits(n);
    }

    /// While the parent's request `n` (from 0) is in flight, let one helper answer and finish.
    pub fn finish_a_helper_during_parent_request(&self, n: usize) {
        self.hold.store(n, Ordering::SeqCst);
    }
}

pub fn dirs(home: &Path, root: &Path) -> Dirs {
    Dirs {
        home: home.into(),
        config: root.join("private-config"),
        data: root.join("private-data"),
        cache: root.join("private-cache"),
    }
}

pub fn budget(max_requests: u32) -> Arc<RunBudget> {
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
pub fn fixture(
    parent: MockScript,
    helper: Vec<MockStep>,
    budget: Arc<RunBudget>,
) -> (Fixture, Agent) {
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
    let wait = Arc::new(AtomicUsize::new(usize::MAX));
    let roots = Arc::new(std::sync::Mutex::new(Vec::new()));
    let routed = Arc::new(RoleRouted {
        parent: parent.clone(),
        helper: helper.clone(),
        gate: gate.clone(),
        hold: hold.clone(),
        wait: wait.clone(),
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
        wait,
        roots,
    };
    (fixture, agent)
}

pub fn script(steps: Vec<MockStep>) -> MockScript {
    let mut script = MockScript::new();
    script.steps = steps;
    script
}

pub fn start(task: &str) -> MockStep {
    MockStep::tool(
        "delegate_investigation",
        json!({"kind": "code", "task": task, "background": true}),
    )
}

#[derive(Debug)]
pub struct Seen {
    pub is_error: bool,
    pub text: String,
    pub data: Value,
}

/// Charges two micro-dollars per output token, so a request's worst case is twice its output cap.
pub fn priced(steps: Vec<MockStep>) -> MockScript {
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
pub fn costs_200(step: MockStep) -> MockStep {
    step.with_usage(recode_core::Usage {
        input: Some(100),
        output: Some(100),
        ..recode_core::Usage::default()
    })
}

/// The helper reports in a request the parent sent, in order.
pub fn reports(request: &ModelRequest) -> Vec<&Message> {
    request
        .messages
        .iter()
        .filter(|message| message.meta.kind == MessageKind::HelperReport)
        .collect()
}

/// The saved conversation, with a store attached for the turn.
pub async fn attach(agent: &mut Agent) -> (Arc<recode_store::Store>, recode_core::TakeId) {
    let store = Arc::new(recode_store::Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    (store, take)
}

pub fn saved_reports(store: &recode_store::Store, take: &recode_core::TakeId) -> Vec<String> {
    store
        .context(take)
        .unwrap()
        .into_iter()
        .filter(|stored| stored.message.meta.kind == MessageKind::HelperReport)
        .map(|stored| stored.message.text())
        .collect()
}

/// After `release`, give a helper that is still running time to send its held request.
pub async fn helper_requests_after_release(fx: &Fixture) -> usize {
    fx.release(1);
    tokio::time::sleep(HELPER_SETTLE).await;
    fx.helper.requests().len()
}
