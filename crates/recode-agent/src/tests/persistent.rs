//! Unit tests of the persistent mode: what a turn in it asks for, how long it may go on, and how it ends.

use crate::budget::{BudgetError, RunBudget, RunLimits};
use crate::*;
use recode_core::model::Price;
use recode_core::{Effort, ModelCaps, ServerTool, Usage};
use recode_llm::worst_case::worst_case_cost_micro_usd;
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::json;
use std::time::Duration;

const CLOCK: ServerTool = ServerTool::Clock { max_uses: None };
const ONE_LOOK: ServerTool = ServerTool::Clock { max_uses: Some(1) };

fn caps() -> ModelCaps {
    ModelCaps {
        context_window: Some(1_000_000),
        max_output_tokens: Some(128_000),
        efforts: vec![Effort::Low, Effort::High, Effort::Persistent],
        tools: true,
        price: Some(Price {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: 100_000,
            cache_write: 1_000_000,
        }),
        ..ModelCaps::default()
    }
}

struct Place {
    agent: Agent,
    provider: Arc<MockProvider>,
    notices: Vec<String>,
    _temp: tempfile::TempDir,
}

impl Place {
    /// An agent in persistent mode, whose model has `caps` and answers with `steps`.
    fn new(caps: ModelCaps, steps: Vec<MockStep>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        let used = |step: MockStep| {
            step.with_usage(Usage {
                input: Some(10),
                output: Some(10),
                ..Usage::default()
            })
        };
        let script = MockScript::new().with_caps(caps);
        let script = steps.into_iter().map(used).fold(script, MockScript::step);
        let provider = Arc::new(MockProvider::new("mock", script));
        let mut agent = Agent::new(provider.clone(), "astra", &root, temp.path()).unwrap();
        agent.set_gate_mode(GateMode::Workspace).unwrap();
        agent.set_effort(Some(Effort::Persistent));
        Self {
            agent,
            provider,
            notices: Vec::new(),
            _temp: temp,
        }
    }

    async fn turn(&mut self, prompt: &str) -> Result<(), AgentError> {
        let notices = &mut self.notices;
        let note = |update: Update<'_>| {
            if let Update::Notice(text) = update {
                notices.push(text.to_string());
            }
        };
        self.agent.turn(prompt, note).await
    }

    fn told(&self, words: &str) -> usize {
        let told = self.notices.iter().filter(|text| text.contains(words));
        told.count()
    }

    fn limited(&mut self, most: u32, usual: Option<u32>, ceiling: Option<u64>) {
        let limits = RunLimits {
            max_requests: 100,
            output_per_request: most,
            max_requested_output: None,
        };
        let budget = RunBudget::new(limits).unwrap();
        let budget = budget.with_spend_limit(ceiling).unwrap();
        let budget = match usual {
            Some(usual) => budget.with_usual_output(usual),
            None => budget,
        };
        self.agent.set_budget(Arc::new(budget));
    }
}

fn read() -> MockStep {
    MockStep::tool("read_file", json!({"path": "a.txt"}))
}

/// Nothing takes the place of the mode: a request without it would end after minutes, and the person is away.
#[tokio::test]
async fn a_model_without_the_mode_gets_no_request() {
    let without = ModelCaps {
        efforts: vec![Effort::Low, Effort::High],
        ..caps()
    };
    let mut place = Place::new(without, vec![MockStep::text("Hi.")]);
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = place.agent.attach_store(store.clone(), None).await;
    let take = take.unwrap();
    let error = place.turn("go").await.unwrap_err().to_string();
    assert!(error.contains("astra has no persistent mode"), "{error}");
    assert_eq!(place.provider.request_count(), 0);
    assert!(store.messages(&take).unwrap().is_empty());

    place.agent.set_effort(Some(Effort::High));
    place.turn("go").await.unwrap();
    assert_eq!(place.provider.request_count(), 1);
}

#[tokio::test]
async fn every_request_has_the_mode_the_clock_and_room_for_a_long_reply() {
    let steps = vec![read(), read(), read(), read(), MockStep::text("Done.")];
    let mut place = Place::new(caps(), steps);
    place.agent.set_allow_followup_effort_shift(true);
    // The mode needs the clock. It is no tool that the person chose.
    place.agent.set_tools(&recode_core::config::ToolSettings {
        enable: vec!["read_file".into()],
        ..Default::default()
    });
    place.turn("go").await.unwrap();
    let requests = place.provider.requests();
    assert_eq!(requests.len(), 5);
    for request in &requests {
        assert_eq!(request.effort, Some(Effort::Persistent));
        assert_eq!(request.server_tools, [CLOCK]);
        assert_eq!(request.max_output_tokens, 128_000);
    }
}

#[test]
fn a_turn_has_room_for_many_requests_and_the_persons_limit_holds() {
    let mut place = Place::new(caps(), Vec::new());
    assert_eq!(place.agent.turn_request_limit(), 10_000);
    place.agent.set_limits(&recode_core::config::Limits {
        max_steps: Some(7),
        ..Default::default()
    });
    assert_eq!(place.agent.turn_request_limit(), 7);
    place.agent.set_limits(&Default::default());
    place.agent.set_effort(None);
    assert_eq!(place.agent.turn_request_limit(), MAX_REQUESTS_PER_TURN);
}

/// Under a limit the whole reply has to fit before it is asked for, and the longest costs the most.
#[tokio::test]
async fn under_a_spending_limit_a_reply_is_as_long_as_there_is_room_for() {
    let mut first = Place::new(caps(), vec![MockStep::text("Hi.")]);
    first.turn("go").await.unwrap();
    let request = first.provider.last_request().unwrap();
    let cost = |output: u32| {
        let mut request = request.clone();
        request.max_output_tokens = output;
        request.server_tools = vec![ONE_LOOK];
        worst_case_cost_micro_usd("astra", &caps(), &request).unwrap()
    };
    for (ceiling, asked) in [
        (cost(128_000), 128_000),
        (cost(128_000) - 1, 64_000),
        (cost(32_000), 32_000),
        (cost(8_192), 8_192),
    ] {
        let mut place = Place::new(caps(), vec![MockStep::text("Hi.")]);
        place.limited(128_000, Some(8_192), Some(ceiling));
        place.turn("go").await.unwrap();
        let request = place.provider.last_request().unwrap();
        assert_eq!(request.max_output_tokens, asked);
        assert_eq!(request.server_tools, [ONE_LOOK]);
        assert!(place.notices.is_empty(), "{:?}", place.notices);
    }
    let mut place = Place::new(caps(), vec![MockStep::text("Hi.")]);
    place.limited(128_000, Some(8_192), Some(cost(8_192) - 1));
    let error = place.turn("go").await.unwrap_err();
    assert!(
        matches!(
            error,
            AgentError::Budget(BudgetError::SpendExhausted { .. })
        ),
        "{error}"
    );
    assert_eq!(place.provider.request_count(), 0);
}

#[tokio::test]
async fn a_search_that_does_not_fit_goes_and_the_clock_stays() {
    let steps = vec![read(), MockStep::text("Hi.")];
    let mut place = Place::new(caps(), steps);
    let search = ServerTool::WebSearch { max_uses: None };
    place.agent.set_server_tools(vec![search.clone()]);
    // One search may read the window of a million tokens, which alone costs a dollar.
    place.limited(128_000, None, Some(900_000));
    place.turn("go").await.unwrap();
    for request in place.provider.requests() {
        assert_eq!(request.server_tools, [ONE_LOOK]);
    }
    assert_eq!(place.told("web search is off"), 1, "{:?}", place.notices);

    let mut place = Place::new(caps(), vec![MockStep::text("Hi.")]);
    place.agent.set_server_tools(vec![search]);
    place.turn("go").await.unwrap();
    let offered = place.provider.last_request().unwrap().server_tools;
    assert_eq!(offered.len(), 2);
    assert!(offered.contains(&CLOCK));
}

#[tokio::test]
async fn when_the_day_is_over_the_turn_ends_and_the_next_message_goes_on() {
    let steps = vec![read(), read(), MockStep::text("Done.")];
    let mut place = Place::new(caps(), steps);
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = place.agent.attach_store(store.clone(), None).await;
    let take = take.unwrap();
    place.agent.persistent.day = Duration::ZERO;
    let error = place.turn("go").await.unwrap_err().to_string();
    assert!(error.contains("24 hours"), "{error}");
    assert_eq!(place.provider.request_count(), 1);
    // What the last call gave is there.
    assert_eq!(store.messages(&take).unwrap().len(), 3);

    place.agent.persistent.day = Duration::from_secs(60);
    place.turn("go on").await.unwrap();
    assert_eq!(place.provider.request_count(), 3);
}

/// The provider has the same limit, and its reply says so.
#[tokio::test]
async fn a_reply_that_ran_out_of_time_says_what_to_do() {
    let over = StopReason::Other {
        name: StopReason::OUT_OF_TIME.into(),
    };
    let steps = vec![
        MockStep::text("Half of it").with_stop(over),
        MockStep::text("Done."),
    ];
    let mut place = Place::new(caps(), steps);
    let error = place.turn("go").await.unwrap_err().to_string();
    assert!(error.contains("24 hours"), "{error}");
    assert!(error.contains("message"), "{error}");
    place.turn("go on").await.unwrap();
}

#[tokio::test]
async fn another_model_after_a_refusal_goes_on_without_the_mode() {
    let refusal = StopReason::Refusal {
        category: None,
        explanation: None,
    };
    let steps = vec![MockStep::text("No.").with_stop(refusal)];
    let mut place = Place::new(caps(), steps);
    let steps = vec![MockStep::text("Yes."), MockStep::text("Again.")];
    let other = Arc::new(MockProvider::with_steps("other", steps));
    place.agent.set_on_refusal(Some(OnRefusal::Switch {
        provider: other.clone(),
        connection: "other".into(),
        model: "flash".into(),
    }));
    place.turn("go").await.unwrap();
    let request = other.last_request().unwrap();
    assert_eq!((request.effort, request.server_tools.len()), (None, 0));
    assert_eq!(place.told("flash has no persistent mode"), 1);
    place.turn("and again").await.unwrap();
}

#[tokio::test]
async fn a_model_that_the_person_switches_to_keeps_the_mode_only_when_it_has_it() {
    let mut place = Place::new(caps(), Vec::new());
    let able = MockScript::new().with_caps(caps());
    let able = Arc::new(MockProvider::new("mock", able));
    assert_eq!(place.agent.switch_model(able, "mock", "astra-2"), None);
    assert_eq!(place.agent.current_effort(), Some(Effort::Persistent));

    let steps = vec![MockStep::text("Hi.")];
    let other = Arc::new(MockProvider::with_steps("other", steps));
    let told = place.agent.switch_model(other, "other", "flash");
    let words = "flash has no persistent mode. It goes on with its usual effort.";
    assert_eq!(told.as_deref(), Some(words));
    assert_eq!(place.agent.current_effort(), None);
    place.turn("go").await.unwrap();
}

/// The run was started for long replies. One in another effort asks for no more than it always did.
#[tokio::test]
async fn an_ordinary_request_is_as_before() {
    let steps = vec![MockStep::text("Long."), MockStep::text("Short.")];
    let mut place = Place::new(caps(), steps);
    place.limited(128_000, Some(8_192), None);
    place.turn("go").await.unwrap();
    place.agent.set_effort(Some(Effort::High));
    place.turn("go on").await.unwrap();
    let requests = place.provider.requests();
    assert_eq!(requests[0].max_output_tokens, 128_000);
    assert_eq!(requests[1].max_output_tokens, 8_192);
    assert_eq!(requests[1].effort, Some(Effort::High));
    assert!(requests[1].server_tools.is_empty());
}

#[tokio::test]
async fn replies_that_have_to_stay_short_are_told_once() {
    let steps = || vec![MockStep::text("One."), MockStep::text("Two.")];
    let words = "no longer than 8192 tokens";
    let mut place = Place::new(caps(), steps());
    place.limited(8_192, Some(8_192), None);
    place.turn("go").await.unwrap();
    place.turn("go on").await.unwrap();
    assert_eq!(place.told(words), 1, "{:?}", place.notices);
    // The person chose that number, or the connection does not send one.
    let mut place = Place::new(caps(), steps());
    place.limited(8_192, None, None);
    place.turn("go").await.unwrap();
    assert!(place.notices.is_empty(), "{:?}", place.notices);
    let unsent = ModelCaps {
        ignores_output_cap: true,
        ..caps()
    };
    let mut place = Place::new(unsent, steps());
    place.limited(8_192, Some(8_192), None);
    place.turn("go").await.unwrap();
    assert!(place.notices.is_empty(), "{:?}", place.notices);
}
