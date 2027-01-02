//! Unit tests of the persistent mode: what a turn in it asks for, how long it may go on, and how it ends.

use crate::budget::{BudgetError, RunBudget, RunLimits};
use crate::*;
use recode_core::model::Price;
use recode_core::{Effort, EventStream, ModelCaps, ServerTool, Usage};
use recode_llm::worst_case::worst_case_cost_micro_usd;
use recode_llm::{MockError, MockProvider, MockScript, MockStep};
use serde_json::json;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    warnings: Vec<String>,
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
        agent.persistent.pause = Duration::from_millis(1);
        Self {
            agent,
            provider,
            notices: Vec::new(),
            warnings: Vec::new(),
            _temp: temp,
        }
    }

    async fn turn(&mut self, prompt: &str) -> Result<(), AgentError> {
        let (notices, warnings) = (&mut self.notices, &mut self.warnings);
        let note = |update: Update<'_>| match update {
            Update::Notice(text) => notices.push(text.to_string()),
            Update::Warning(text) => warnings.push(text.to_string()),
            _ => {}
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
    let words = "astra has no persistent mode here, so nothing was sent. Choose another effort. \
                 GPT-6.3 Astra has it with an OpenAI API key, or with a ChatGPT plan when the \
                 Codex program is installed.";
    assert!(error.contains(words), "{error}");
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

/// The Codex program passes on Recodeing's tools and no others. With a clock or a search in the request, its cost would
/// have no limit here.
#[tokio::test]
async fn a_connection_without_the_providers_tools_is_asked_for_none() {
    let alone = || ModelCaps {
        persistent_without_server_tools: true,
        ignores_output_cap: true,
        ignores_search_cap: true,
        ..caps()
    };
    let search = ServerTool::WebSearch { max_uses: None };
    let steps = vec![read(), MockStep::text("Hi."), MockStep::text("Hi.")];
    let mut place = Place::new(alone(), steps);
    place.agent.set_server_tools(vec![search.clone()]);
    place.limited(128_000, None, Some(900_000));
    place.turn("go").await.unwrap();
    place.turn("go on").await.unwrap();
    let requests = place.provider.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.server_tools, []);
    }
    assert_eq!(
        place.told("cannot search the web"),
        1,
        "{:?}",
        place.notices
    );

    let mut place = Place::new(alone(), vec![MockStep::text("Hi.")]);
    place.agent.set_server_tools(vec![search.clone()]);
    place.agent.set_effort(Some(Effort::High));
    place.turn("go").await.unwrap();
    let offered = place.provider.last_request().unwrap().server_tools;
    assert_eq!(offered, [search]);
    assert_eq!(place.told("cannot search the web"), 0);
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

/// A provider that keeps the time itself has to know when this turn ends, whatever became of the message that began it.
#[tokio::test]
async fn every_request_of_a_turn_names_the_same_end() {
    let now = || {
        u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
    };
    let steps = vec![read(), MockStep::text("Done."), MockStep::text("Hi.")];
    let mut place = Place::new(caps(), steps);
    place.agent.persistent.day = Duration::from_secs(1_000);
    let before = now().unwrap();
    place.turn("go").await.unwrap();
    place.agent.set_effort(Some(Effort::High));
    place.turn("go on").await.unwrap();
    let requests = place.provider.requests();
    let until = requests[0].until_ms.unwrap();
    assert!((before + 1_000_000..=now().unwrap() + 1_000_000).contains(&until));
    assert_eq!(requests[1].until_ms, Some(until));
    assert_eq!(requests[2].until_ms, None);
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
    assert_eq!(place.told("flash has no persistent mode here"), 1);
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
    let words = "flash has no persistent mode here. It goes on with its usual effort.";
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

/// A request that found no connection.
fn gone() -> MockStep {
    MockStep::fail(MockError {
        unsent: true,
        message: Some("no route to host".into()),
        ..MockError::code("network_error")
    })
}

#[tokio::test]
async fn the_last_request_of_a_turn_never_waits_for_another_try() {
    let mut place = Place::new(caps(), vec![read(), gone(), MockStep::text("Done.")]);
    place.agent.set_limits(&recode_core::config::Limits {
        max_steps: Some(2),
        ..Default::default()
    });
    let error = place.turn("go").await.unwrap_err();
    assert!(matches!(error, AgentError::Limit(2)), "{error}");
    assert_eq!(place.provider.request_count(), 2);
    assert!(place.warnings.is_empty(), "{:?}", place.warnings);
    place.turn("go on").await.unwrap();
}

#[tokio::test]
async fn the_last_request_of_a_run_never_waits_for_another_try() {
    let reservation = budget::CostReservation {
        max_micro_usd: 2,
        per_request_micro_usd: 1,
    };
    for (max_requests, max_requested_output, reserve, code) in [
        (2, None, None, "request_limit"),
        (3, Some(16_384), None, "output_limit"),
        (3, None, Some(reservation), "cost_reservation_limit"),
    ] {
        let mut place = Place::new(caps(), vec![read(), gone(), MockStep::text("Done.")]);
        let limits = RunLimits {
            max_requests,
            output_per_request: 8_192,
            max_requested_output,
        };
        let budget = RunBudget::with_cost_reservation(limits, reserve).unwrap();
        let budget = Arc::new(budget.with_spend_limit(Some(900_000)).unwrap());
        place.agent.set_budget(budget.clone());
        let error = place.turn("go").await.unwrap_err();
        assert_eq!(error.code(), code);
        assert_eq!(place.provider.request_count(), 2);
        assert_eq!(budget.usage().unwrap().admitted_requests, 2);
        assert!(place.warnings.is_empty(), "{code}: {:?}", place.warnings);
    }
}

/// Nothing was sent, so it can be sent when there is a connection again. The person is away and cannot do it.
#[tokio::test]
async fn a_long_run_waits_for_the_connection_and_goes_on() {
    let steps = vec![
        read(),
        gone(),
        gone(),
        gone(),
        read(),
        gone(),
        MockStep::text("Done."),
    ];
    let mut place = Place::new(caps(), steps);
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = place.agent.attach_store(store.clone(), None).await;
    let take = take.unwrap();
    place.turn("go").await.unwrap();
    let requests = place.provider.requests();
    assert_eq!(requests.len(), 7);
    for again in &requests[2..5] {
        assert_eq!(again.messages, requests[1].messages);
    }
    // It is said once in each wait, and once more when it is over.
    let gone = "No connection to mock: no route to host. The agent waits and goes on by itself when it is back.";
    let back = "The model answers again after 1 second.";
    assert_eq!(
        (place.warnings, place.notices),
        (vec![gone.into(); 2], vec![back.into(); 2])
    );
    // Each try is in the journal, and the turn ended well.
    let calls = store.model_calls(&take).unwrap();
    let failed = |call: &&recode_store::ModelCallRecord| call.error.is_some();
    assert_eq!((calls.len(), calls.iter().filter(failed).count()), (7, 4));
    assert_eq!(store.runs(&take).unwrap()[0].error_code, None);
}

/// Says in every reply that it waits, as the Codex program does while OpenAI does not answer, and fails inside a reply.
struct AsksAgain(Arc<MockProvider>);

#[async_trait::async_trait]
impl Provider for AsksAgain {
    fn family(&self) -> &'static str {
        self.0.family()
    }

    fn connection(&self) -> &str {
        self.0.connection()
    }

    fn caps(&self, model: &str) -> ModelCaps {
        self.0.caps(model)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let message = "It did not answer.".into();
        let waits = futures_util::stream::iter([Ok(StreamEvent::Waiting { message })]);
        Ok(match self.0.stream(request, cancel).await {
            Ok(reply) => Box::pin(waits.chain(reply)),
            Err(error) => Box::pin(waits.chain(futures_util::stream::iter([Err(error)]))),
        })
    }
}

/// An outage of hours is many requests. The chat says once that it waits, and once that it is over.
#[tokio::test]
async fn a_long_outage_is_told_once() {
    let mut steps = vec![read()];
    steps.extend((0..20).map(|_| gone()));
    steps.push(MockStep::text("Done."));
    let mut place = Place::new(caps(), steps);
    place.agent.provider = Arc::new(AsksAgain(place.provider.clone()));
    place.agent.persistent.pause = Duration::from_micros(1);
    place.turn("go").await.unwrap();
    assert_eq!(place.provider.request_count(), 22);
    // The first answer was late as well.
    assert_eq!(place.warnings, ["It did not answer."; 2]);
    let back = "The model answers again after 1 second.";
    assert_eq!(place.notices, [back; 2]);
}

#[tokio::test]
async fn a_long_run_waits_only_when_it_is_certain_that_nothing_was_done() {
    let status = |status, code: &str| MockError {
        status: Some(status),
        ..MockError::code(code)
    };
    let soon = MockError {
        retry_after_ms: Some(1),
        ..MockError::code("rate_limited")
    };
    for passes in [
        status(503, "overloaded"),
        status(502, "provider_error"),
        soon,
    ] {
        let steps = vec![
            read(),
            MockStep::fail(passes.clone()),
            MockStep::text("Done."),
        ];
        let mut place = Place::new(caps(), steps);
        place.turn("go").await.unwrap();
        assert_eq!(place.provider.request_count(), 3, "{passes:?}");
        let [warning] = &place.warnings[..] else {
            panic!("{:?}", place.warnings);
        };
        assert!(warning.contains("cannot answer now: "), "{warning}");
    }
    let broke_off = |code: &str| MockError {
        mid_stream: true,
        ..MockError::code(code)
    };
    for ends in [
        // It may have arrived, and then the model works on it.
        MockError::code("network_error"),
        MockError::code("timeout"),
        broke_off("outcome_unknown"),
        broke_off("stream_error"),
        // The answer is the same the next time.
        MockError::code("plan_refused"),
        MockError::code("auth_failed"),
        MockError::code("rate_limited"),
        status(302, "provider_error"),
    ] {
        let steps = vec![
            read(),
            MockStep::fail(ends.clone()),
            MockStep::text("Done."),
        ];
        let mut place = Place::new(caps(), steps);
        place.turn("go").await.unwrap_err();
        assert_eq!(place.provider.request_count(), 2, "{ends:?}");
        assert!(place.warnings.is_empty(), "{:?}", place.warnings);
    }
}

/// A wrong address fails like a lost connection. Whoever just sent a message sees that at once.
#[tokio::test]
async fn before_the_first_answer_and_in_other_efforts_nothing_waits() {
    let mut place = Place::new(caps(), vec![gone(), read(), gone(), MockStep::text("Hi.")]);
    let error = place.turn("go").await.unwrap_err();
    assert_eq!(error.code(), "network_error");
    assert_eq!(place.provider.request_count(), 1);
    place.agent.set_effort(Some(Effort::High));
    let error = place.turn("go").await.unwrap_err();
    assert_eq!(error.code(), "network_error");
    assert_eq!(place.provider.request_count(), 3);
    // The answer of an earlier turn is not one of this turn.
    let mut place = Place::new(caps(), vec![MockStep::text("Hi."), gone()]);
    place.turn("go").await.unwrap();
    place.turn("go on").await.unwrap_err();
    assert!(place.warnings.is_empty(), "{:?}", place.warnings);
}

#[tokio::test]
async fn stop_ends_the_wait_at_once() {
    let mut place = Place::new(caps(), vec![read(), gone(), MockStep::text("Hi.")]);
    place.agent.persistent.pause = Duration::from_secs(50);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let press = move |update: Update<'_>| {
        if matches!(update, Update::Warning(_)) {
            stop.cancel();
        }
    };
    let turn =
        place
            .agent
            .turn_asking_with_cancel("go", press, false, |_| Answer::Unavailable, cancel);
    let ended = tokio::time::timeout(Duration::from_secs(5), turn).await;
    ended.expect("the wait went on").unwrap_err();
    assert_eq!(place.provider.request_count(), 2);
    // The next message did not wait for anything.
    place.turn("And now?").await.unwrap();
    assert!(place.notices.is_empty(), "{:?}", place.notices);
}

#[tokio::test]
async fn a_wait_ends_with_the_day() {
    let steps = std::iter::once(read()).chain(std::iter::repeat_with(gone).take(99));
    let mut place = Place::new(caps(), steps.collect());
    place.agent.persistent.day = Duration::from_millis(80);
    place.agent.persistent.pause = Duration::from_millis(10);
    let error = place.turn("go").await.unwrap_err().to_string();
    assert!(error.contains("24 hours"), "{error}");
    assert!(place.provider.request_count() < 50);

    // The provider says when to come back, and that is tomorrow.
    let later = MockError {
        retry_after_ms: Some(60_000),
        ..MockError::code("rate_limited")
    };
    let steps = vec![read(), MockStep::fail(later), MockStep::text("Hi.")];
    let mut place = Place::new(caps(), steps);
    place.agent.persistent.day = Duration::from_secs(30);
    let error = place.turn("go").await.unwrap_err();
    assert_eq!(error.code(), "rate_limited");
    assert_eq!(place.provider.request_count(), 2);
}

/// What was not sent cost nothing. What a failure of the server cost is not known, and then nothing more is sent.
#[tokio::test]
async fn under_a_spending_limit_a_wait_follows_only_what_cost_nothing() {
    let steps = vec![read(), gone(), MockStep::text("Hi.")];
    let mut place = Place::new(caps(), steps);
    // Only one try is left after the failure. Checking for it must not use it up.
    let budget = RunBudget::new(RunLimits {
        max_requests: 3,
        output_per_request: 8_192,
        max_requested_output: Some(3 * 8_192),
    })
    .unwrap();
    let budget = Arc::new(budget.with_spend_limit(Some(900_000)).unwrap());
    place.agent.set_budget(budget.clone());
    place.turn("go").await.unwrap();
    assert_eq!(place.provider.request_count(), 3);
    assert_eq!(budget.usage().unwrap().admitted_requests, 3);
    assert_eq!(place.warnings.len(), 1);

    let steps = vec![
        read(),
        MockStep::fail(MockError::code("provider_error")),
        MockStep::text("Hi."),
    ];
    let mut place = Place::new(caps(), steps);
    place.limited(8_192, None, Some(900_000));
    let error = place.turn("go").await.unwrap_err();
    assert_eq!(error.code(), "provider_error");
    assert_eq!(place.provider.request_count(), 2);
}
