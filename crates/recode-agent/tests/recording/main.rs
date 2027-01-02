//! What a turn leaves for the debugger: real turns with a scripted model, read back from the recording.

mod broke_off;
mod commands;
mod long_turns;

use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, AgentError};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Answer, CancellationToken, Message, ModelRequest, TakeId, Usage};
use recode_debugger::event::{Event, Kind, State};
use recode_debugger::index::{Filter, Index, Piece, Sent, Source};
use recode_debugger::sort::{GUIDANCE_MARKERS, Sort};
use recode_debugger::{bodies, folder};
use recode_llm::worst_case::input_token_bound;
use recode_llm::{MockError, MockProvider, MockRule, MockScript, MockStep};
use recode_store::Store;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// A project, a database, and an agent that records into it.
struct Bench {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    store: Arc<Store>,
    provider: Arc<MockProvider>,
}

fn bench(steps: Vec<MockStep>) -> Bench {
    bench_with(MockProvider::with_steps("mock", steps))
}

fn bench_with(provider: MockProvider) -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let place = temp.path().canonicalize().unwrap();
    let (root, home, data) = (
        place.join("project"),
        place.join("home"),
        place.join("data"),
    );
    for folder in [&root, &home, &data] {
        fs::create_dir(folder).unwrap();
    }
    fs::write(root.join("a.txt"), "one\n").unwrap();
    fs::write(root.join("b.txt"), "two\n").unwrap();
    Bench {
        root,
        home,
        store: Arc::new(Store::open(data.join("recode.db")).unwrap()),
        provider: Arc::new(provider),
        _temp: temp,
    }
}

impl Bench {
    async fn agent(&self, resume: Option<&TakeId>) -> (Agent, TakeId) {
        let provider = self.provider.clone();
        let mut agent = Agent::new(provider, "mock", &self.root, &self.home).unwrap();
        agent.set_recording(true);
        let resume = resume.map(|take| take.as_str().to_owned());
        let take = agent.attach_store(self.store.clone(), resume).await;
        (agent, take.unwrap())
    }

    fn allow_helpers(&self, agent: &mut Agent) {
        let place = self.root.parent().unwrap();
        agent.enable_readonly_delegation(Dirs {
            home: self.home.clone(),
            config: place.join("config"),
            data: place.join("data"),
            cache: place.join("cache"),
        });
        agent.set_budget(budget());
    }

    fn index(&self, take: &TakeId) -> Index {
        let mut index = Index::open(&folder(&self.store, take).unwrap(), take).unwrap();
        while index.catch_up(&self.store).unwrap().is_behind {}
        index
    }
}

fn events(index: &Index) -> Vec<Event> {
    index.list(&Filter::default(), 0, 10_000).unwrap().events
}

fn shown(events: &[Event]) -> Vec<String> {
    let line = |event: &Event| {
        let text = format!(
            "{:?} {} {:?} {}",
            event.kind, event.name, event.state, event.label
        );
        text.replace("  ", " ").trim_end().to_owned()
    };
    events.iter().map(line).collect()
}

fn of(events: &[Event], kind: Kind) -> Vec<&Event> {
    events.iter().filter(|event| event.kind == kind).collect()
}

fn usage(input: u64, output: u64) -> Usage {
    Usage {
        input: Some(input),
        output: Some(output),
        ..Usage::default()
    }
}

/// The messages that `request` carried, as they were taken down when it was sent.
fn sent_with(index: &Index, store: &Store, request: &Event) -> Vec<Sent> {
    let carried = index.carried(store, request.id).unwrap().unwrap();
    assert!(carried.is_recorded(), "{carried:?}");
    index.messages(&carried, 0, u64::MAX).unwrap()
}

/// The messages that the model got, as the index has them: ids and texts.
fn told(index: &Index, store: &Store, request: &Event) -> Vec<(String, String)> {
    let pair = |sent: Sent| (sent.message, sent.body.digest);
    let sent = sent_with(index, store, request);
    sent.into_iter().map(pair).collect()
}

/// The same of a request as it reached the provider.
fn carried(request: &ModelRequest) -> Vec<(String, String)> {
    let pair = |message: &Message| {
        let text = serde_json::to_vec(&serde_json::to_value(message).unwrap()).unwrap();
        (message.id.to_string(), bodies::digest(&text))
    };
    request.messages.iter().map(pair).collect()
}

#[tokio::test]
async fn a_turn_is_there_with_its_requests_and_calls() {
    let bench = bench(vec![
        MockStep::tool("read_file", json!({"path": "a.txt"}))
            .tool_call("read_file", json!({"path": "b.txt"}))
            .with_usage(usage(100, 10)),
        MockStep::tool("read_file", json!({"path": "missing.txt"})).with_usage(usage(200, 20)),
        MockStep::text("There is no such file.").with_usage(usage(300, 30)),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    agent.turn("Read the files", |_| {}).await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    assert_eq!(
        shown(&events),
        [
            "Message normal Done Read the files",
            "Turn Done Read the files",
            "Request mock/mock Done",
            "Tool read_file Done a.txt",
            "Tool read_file Done b.txt",
            "Request mock/mock Done",
            "Tool read_file Failed missing.txt",
            "Request mock/mock Done There is no such file.",
        ]
    );
    // Each request has exactly the messages that the model got, and the texts of what came with them.
    let sent = bench.provider.requests();
    for (request, sent) in of(&events, Kind::Request).into_iter().zip(&sent) {
        assert_eq!(told(&index, &bench.store, request), carried(sent));
        let rest = index.rest(request.id).unwrap().unwrap();
        let text = |body| index.text(&body).unwrap();
        assert_eq!(
            text(rest.system.unwrap()),
            serde_json::to_vec(&sent.system).unwrap()
        );
        assert_eq!(
            text(rest.tools.unwrap()),
            serde_json::to_vec(&sent.tools).unwrap()
        );
        let settings: Value = serde_json::from_str(&rest.settings.unwrap()).unwrap();
        assert_eq!(settings["max_output_tokens"], sent.max_output_tokens);
        let numbers = index.request(request.id).unwrap().unwrap();
        assert!(numbers.first.is_some_and(|first| first >= request.start));
    }
    let totals = index.totals(0, u64::MAX).unwrap();
    assert_eq!(
        (totals.requests, totals.input, totals.output),
        (3, Some(600), Some(60))
    );
    let calls = of(&events, Kind::Tool);
    let read = index.call(calls[0].id).unwrap().unwrap();
    assert!(
        read.since.is_some_and(|since| since >= calls[0].start),
        "it ran beside another"
    );
    assert!(read.bytes.is_some_and(|bytes| bytes > 0));
    assert_ne!(read.input, index.call(calls[1].id).unwrap().unwrap().input);
    // It is known which request asked for a call, and which message a request answered with.
    let requests = of(&events, Kind::Request);
    assert_eq!(calls[1].parent, Some(requests[0].id));
    assert_eq!(calls[2].parent, Some(requests[1].id));
}

#[tokio::test]
async fn the_next_turn_goes_on_with_what_the_last_one_sent() {
    let steps = ["One.", "Two.", "Three."].map(MockStep::text);
    let bench = bench(steps.into());
    let (mut agent, take) = bench.agent(None).await;
    agent.turn("First", |_| {}).await.unwrap();
    agent.turn("Second", |_| {}).await.unwrap();
    // Another window goes on with the same conversation while the first one is still open.
    let (mut other, same) = bench.agent(Some(&take)).await;
    assert_eq!(same, take);
    other.turn("Third", |_| {}).await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let requests = of(&events, Kind::Request);
    let texts = |request: &Event| told(&index, &bench.store, request).len();
    let texts: Vec<usize> = requests.iter().map(|request| texts(request)).collect();
    assert_eq!(texts, [1, 3, 5]);
    let sent = bench.provider.requests();
    assert_eq!(told(&index, &bench.store, requests[1]), carried(&sent[1]));
    assert_eq!(told(&index, &bench.store, requests[2]), carried(&sent[2]));
    let turns = of(&events, Kind::Turn);
    assert!(turns.iter().all(|turn| turn.state == State::Done));
    let summary = index.summary().unwrap();
    assert_eq!((summary.turns, summary.recorded, summary.lost), (3, 3, 0));
    let begins = of(&events, Kind::Begin);
    assert_eq!(begins.len(), 1, "one process after another");
    assert_eq!(begins[0].state, State::Done, "and none was cut off");
}

/// What each request was held to a limit with, as it is recorded, and as it follows from what the model got.
fn bounds(bench: &Bench, index: &Index) -> [Vec<Option<u64>>; 2] {
    let events = events(index);
    let numbers = |event: &&Event| index.request(event.id).unwrap().unwrap();
    let recorded = of(&events, Kind::Request);
    let recorded = recorded.iter().map(|event| numbers(event).most);
    let sent = bench.provider.requests();
    let sent = sent.iter().map(|request| Some(input_token_bound(request)));
    [recorded.collect(), sent.collect()]
}

#[tokio::test]
async fn how_much_each_request_can_count_as_is_noted() {
    let bench = bench(vec![
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::text("One."),
        MockStep::text("Two."),
        MockStep::text("Three."),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    agent.turn("First", |_| {}).await.unwrap();
    // From here on the instructions are others.
    agent.set_ultraspeed(true);
    agent.turn("Second", |_| {}).await.unwrap();
    let (mut other, _) = bench.agent(Some(&take)).await;
    other.turn("Third", |_| {}).await.unwrap();
    let [recorded, sent] = bounds(&bench, &bench.index(&take));
    assert_eq!(recorded.len(), 4);
    assert_eq!(recorded, sent);
}

#[tokio::test]
async fn waiting_for_an_answer_is_time_of_its_own() {
    let write = |path: &str| MockStep::tool("write_file", json!({"path": path, "content": "x"}));
    let bench = bench(vec![
        write("yes.txt"),
        write("no.txt"),
        MockStep::text("Done."),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let (choices, _choices) = mpsc::channel(1);
    let (approvals, mut questions) = mpsc::channel(1);
    let turn = agent.turn_observed_with_interactions(
        "Write",
        |_| {},
        |_| {},
        choices,
        Some(approvals),
        CancellationToken::new(),
    );
    let answers = async {
        for value in ["Allow once", "Deny"] {
            let question = questions.recv().await.unwrap();
            tokio::time::sleep(Duration::from_millis(60)).await;
            let value = value.into();
            question.answer(Answer::Chose { value }).unwrap();
        }
    };
    let (result, ()) = tokio::join!(turn, answers);
    result.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let asked = of(&events, Kind::Ask);
    let calls = of(&events, Kind::Tool);
    assert_eq!(asked.len(), 2);
    for (ask, call) in asked.iter().zip(&calls) {
        let took = ask.end.unwrap() - ask.start;
        assert!((50_000..5_000_000).contains(&took), "{took} microseconds");
        assert_eq!(ask.parent, Some(call.id));
        assert!(!ask.label.is_empty());
    }
    assert_eq!(
        (asked[0].state, asked[1].state),
        (State::Done, State::Refused)
    );
    assert_eq!(
        (calls[0].state, calls[1].state),
        (State::Done, State::Refused)
    );
    let refused = index.call(calls[1].id).unwrap().unwrap();
    assert!(refused.code.is_some(), "it says which rule");
}

fn budget() -> Arc<RunBudget> {
    let limits = RunLimits {
        max_requests: 20,
        output_per_request: 1024,
        max_requested_output: None,
    };
    Arc::new(RunBudget::new(limits).unwrap())
}

#[tokio::test]
async fn a_helpers_steps_are_there_and_what_it_was_told() {
    let bench = bench(vec![
        MockStep::tool(
            "delegate_investigation",
            json!({"kind": "code", "task": "Find out what a.txt says"}),
        ),
        MockStep::tool("read_file", json!({"path": "a.txt"})).with_reasoning("SECRET THOUGHT"),
        MockStep::text("It says one (a.txt:1)."),
        MockStep::text("The helper says it says one."),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    bench.allow_helpers(&mut agent);
    agent.turn("Ask a helper", |_| {}).await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    assert_eq!(
        shown(&events),
        [
            "Message normal Done Ask a helper",
            "Turn Done Ask a helper",
            "Request mock/mock Done",
            "Tool delegate_investigation Done Find out what a.txt says",
            "Helper code Done Find out what a.txt says",
            "Request mock/mock Done",
            "Tool read_file Done a.txt",
            "Request mock/mock Done It says one (a.txt:1).",
            "Request mock/mock Done The helper says it says one.",
        ]
    );
    let helper = of(&events, Kind::Helper)[0];
    assert_eq!(helper.parent, Some(of(&events, Kind::Tool)[0].id));
    let requests = of(&events, Kind::Request);
    let by: Vec<bool> = requests
        .iter()
        .map(|request| request.by == helper.by)
        .collect();
    assert_eq!(by, [false, true, true, false]);
    // Nobody else saved what the helper was told, so the recording has the texts.
    let sent = sent_with(&index, &bench.store, requests[2]);
    let texts: Vec<String> = sent
        .iter()
        .map(|sent| String::from_utf8(index.text(&sent.body).unwrap()).unwrap())
        .collect();
    assert_eq!(texts.len(), 3);
    assert!(texts[0].contains("Find out what a.txt says"));
    assert!(texts[1].contains("read_file"));
    assert!(texts[2].contains("one"));
    let kept = fs::read_to_string(folder(&bench.store, &take).unwrap().join(bodies::FILE));
    assert!(
        !kept.unwrap().contains("SECRET THOUGHT"),
        "but not what it thought"
    );
}

#[tokio::test]
async fn a_turn_that_fails_says_so() {
    let bench = bench(vec![
        MockStep::tool("read_file", json!({"path": "a.txt"})),
        MockStep::fail(MockError::code("overloaded")),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    let error = agent.turn("Go", |_| {}).await.unwrap_err();
    let index = bench.index(&take);
    let events = events(&index);
    let request = of(&events, Kind::Request)[1];
    assert_eq!(request.state, State::Failed);
    let numbers = index.request(request.id).unwrap().unwrap();
    assert_eq!(numbers.code.as_deref(), Some("overloaded"));
    assert_eq!(of(&events, Kind::Turn)[0].state, State::Failed, "{error}");
    assert!(events.iter().all(|event| event.end.is_some()));
}

#[tokio::test]
async fn a_turn_that_is_stopped_leaves_nothing_open() {
    let slow = "sleep 30";
    let bench = bench(vec![
        MockStep::tool("execute_command", json!({"command": slow})),
        MockStep::text("unused"),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    agent.goes_on_after_a_stop(CancellationToken::new());
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let (choices, _choices) = mpsc::channel(1);
    let turn = agent.turn_observed_with_choices("Wait", |_| {}, |_| {}, choices, cancel);
    let stopping = async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        stop.cancel();
    };
    let (result, ()) = tokio::join!(turn, stopping);
    result.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    assert_eq!(of(&events, Kind::Turn)[0].state, State::Stopped);
    let call = of(&events, Kind::Tool)[0];
    assert!(
        matches!(call.state, State::Stopped | State::Unknown),
        "{:?}",
        call.state
    );
    assert!(events.iter().all(|event| event.end.is_some()));
}

#[tokio::test]
async fn only_a_saved_conversation_that_is_to_be_recorded_leaves_anything() {
    let bench = bench(vec![MockStep::text("One."), MockStep::text("Two.")]);
    let data = bench.store.path().unwrap().parent().unwrap().to_owned();
    let (mut agent, take) = bench.agent(None).await;
    agent.set_recording(false);
    agent.turn("Hello", |_| {}).await.unwrap();
    assert!(!data.join("takes").exists());
    // The debugger still has what the journal has.
    let index = bench.index(&take);
    assert_eq!(of(&events(&index), Kind::Request).len(), 1);
    assert_eq!(index.summary().unwrap().recorded, 0);
    fs::remove_dir_all(data.join("takes")).unwrap();

    let provider = bench.provider.clone();
    let mut unsaved = Agent::new(provider, "mock", &bench.root, &bench.home).unwrap();
    unsaved.set_recording(true);
    unsaved.turn("Hello", |_| {}).await.unwrap();
    assert!(!data.join("takes").exists());
}

/// What the model is sent does not depend on who watches.
#[tokio::test]
async fn a_request_is_the_same_with_and_without_a_recording() {
    let steps = || {
        vec![
            MockStep::tool("read_file", json!({"path": "a.txt"}))
                .tool_call("read_file", json!({"path": "b.txt"})),
            MockStep::text("Done."),
        ]
    };
    let mut sent = Vec::new();
    for on in [true, false] {
        let bench = bench(steps());
        let (mut agent, _) = bench.agent(None).await;
        agent.set_recording(on);
        agent.turn("Read", |_| {}).await.unwrap();
        let place = bench.root.parent().unwrap().to_string_lossy().into_owned();
        let requests = bench.provider.requests().into_iter().map(|mut request| {
            for (nth, message) in request.messages.iter_mut().enumerate() {
                let id = format!("msg_{nth:026}");
                message.id = recode_core::MessageId::parse(&id).unwrap_or(message.id.clone());
                if let Some(origin) = &mut message.origin {
                    origin.wire = Value::Null;
                }
            }
            request.take = None;
            let messages = std::mem::take(&mut request.messages);
            let blocks: Vec<_> = messages.into_iter().map(|message| message.blocks).collect();
            let text = serde_json::to_string(&(request, blocks)).unwrap();
            text.replace(&place, "PLACE")
        });
        sent.push(requests.collect::<Vec<_>>());
    }
    assert_eq!(sent[0].len(), 2);
    assert_eq!(sent[0], sent[1]);
}

#[tokio::test]
async fn a_place_that_cannot_be_written_costs_the_turn_nothing() {
    let bench = bench(vec![MockStep::text("One.")]);
    let data = bench.store.path().unwrap().parent().unwrap().to_owned();
    fs::write(data.join("takes"), "a file is in the way").unwrap();
    let (mut agent, _) = bench.agent(None).await;
    let result: Result<(), AgentError> = agent.turn("Hello", |_| {}).await;
    result.unwrap();
}

#[tokio::test]
async fn a_question_is_time_of_its_own_when_it_is_asked() {
    let ask = |options: Value| {
        let question = json!({"question": "Which colour?", "options": options});
        MockStep::tool("ask_choice", question)
    };
    let bench = bench(vec![
        ask(json!(["only one"])),
        ask(json!(["Red", "Blue"])),
        MockStep::text("Red it is."),
    ]);
    let (mut agent, take) = bench.agent(None).await;
    let choose = |_: &recode_core::Question| {
        std::thread::sleep(Duration::from_millis(60));
        Answer::Chose {
            value: "Red".into(),
        }
    };
    let turn = agent.turn_asking("Paint it", |_| {}, true, choose);
    turn.await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let asked = of(&events, Kind::Ask);
    assert_eq!(asked.len(), 1, "a question that cannot be asked is not one");
    let calls = of(&events, Kind::Tool);
    assert_eq!(
        (calls[0].state, calls[1].state),
        (State::Failed, State::Done)
    );
    assert_eq!(
        (asked[0].parent, asked[0].state),
        (Some(calls[1].id), State::Done)
    );
    assert_eq!(asked[0].label, "Which colour?");
    assert!(asked[0].end.unwrap() - asked[0].start >= 60_000);
}

#[tokio::test]
async fn helpers_at_once_overlap_and_one_that_fails_says_so() {
    let task = |id: &str| json!({"id": id, "kind": "code", "task": format!("look at {id}")});
    let tasks = json!({"tasks": [task("alpha"), task("beta")]});
    let slow = MockStep::text("Alpha report.").after_ms(300);
    let fails = MockStep::fail(MockError::code("overloaded")).after_ms(80);
    let script = MockScript::new()
        .step(MockStep::tool("delegate_investigations", tasks))
        .rule(MockRule::when_user_says("look at alpha", slow))
        .rule(MockRule::when_user_says("look at beta", fails));
    let bench = bench_with(MockProvider::new("mock", script));
    let (mut agent, take) = bench.agent(None).await;
    bench.allow_helpers(&mut agent);
    agent.turn("Coordinate", |_| {}).await.unwrap_err();
    let index = bench.index(&take);
    let events = events(&index);
    let helpers = of(&events, Kind::Helper);
    let ends: Vec<_> = helpers
        .iter()
        .map(|helper| (&*helper.label, helper.state))
        .collect();
    let expected = [
        ("look at alpha", State::Done),
        ("look at beta", State::Failed),
    ];
    assert_eq!(ends, expected);
    let (alpha, beta) = (helpers[0], helpers[1]);
    assert!(beta.end.unwrap() > alpha.start && beta.end.unwrap() < alpha.end.unwrap());
    assert_ne!(
        alpha.row, beta.row,
        "what happens at once stands in rows of its own"
    );
    assert_ne!(alpha.by, beta.by);
    // The request that failed is the failed helper's, and the call that asked for both failed with it.
    let failed: Vec<_> = events
        .iter()
        .filter(|event| event.state == State::Failed)
        .collect();
    let request = of(&events, Kind::Request)
        .into_iter()
        .find(|request| request.by == beta.by);
    assert!(failed.iter().any(|event| event.id == request.unwrap().id));
    let call = of(&events, Kind::Tool)[0];
    assert_eq!(alpha.parent, Some(call.id));
    assert!(
        call.state != State::Done && call.end >= alpha.end,
        "{:?}",
        call.state
    );
}

#[tokio::test]
async fn a_helper_in_the_background_outlives_its_call() {
    let input = json!({"kind": "code", "task": "look around", "background": true});
    let slow = MockStep::text("It is quiet.").after_ms(250);
    let script = MockScript::new()
        .step(MockStep::tool("delegate_investigation", input))
        .step(MockStep::text("Meanwhile."))
        .step(MockStep::text("Done."))
        .rule(MockRule::when_user_says("look around", slow));
    let bench = bench_with(MockProvider::new("mock", script));
    let (mut agent, take) = bench.agent(None).await;
    bench.allow_helpers(&mut agent);
    agent.enable_background_helpers();
    agent.turn("Coordinate", |_| {}).await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let helper = of(&events, Kind::Helper)[0];
    let call = of(&events, Kind::Tool)[0];
    assert_eq!((helper.state, helper.parent), (State::Done, Some(call.id)));
    assert!(helper.end.unwrap() > call.end.unwrap() + 100_000);
    let report = of(&events, Kind::Message);
    assert!(report.iter().any(|message| message.name == "helper_report"));
}

#[tokio::test]
async fn a_conversation_that_was_made_shorter_says_so() {
    let caps = recode_core::ModelCaps {
        context_window: Some(1000),
        tools: true,
        ..Default::default()
    };
    let script = MockScript::new()
        .with_caps(caps)
        .step(MockStep::text("One.").with_usage(usage(950, 10)))
        .step(MockStep::text("Two.").with_usage(usage(100, 10)));
    let bench = bench_with(MockProvider::new("mock", script));
    let (mut agent, take) = bench.agent(None).await;
    agent.set_bounce(recode_core::config::BounceSettings {
        enabled: true,
        threshold_percent: 90,
        mode: recode_core::config::BounceMode::Deterministic,
    });
    agent.turn("First", |_| {}).await.unwrap();
    agent.turn("Second", |_| {}).await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let cuts = of(&events, Kind::Cut);
    assert_eq!(cuts.len(), 1);
    assert_eq!(cuts[0].name, "compacted");
    // The next request has other messages, and exactly those that it was sent with.
    let requests = of(&events, Kind::Request);
    let sent = bench.provider.requests();
    assert_eq!(told(&index, &bench.store, requests[1]), carried(&sent[1]));
    assert_ne!(
        told(&index, &bench.store, requests[1])[0],
        told(&index, &bench.store, requests[0])[0]
    );
    let window = index.request(requests[1].id).unwrap().unwrap().context;
    assert_eq!(window, Some(1000));
    let [recorded, sent] = bounds(&bench, &index);
    assert_eq!(recorded, sent);
}

#[tokio::test]
async fn a_pause_is_time_of_its_own() {
    let bench = bench(vec![MockStep::text("Done.")]);
    let (mut agent, take) = bench.agent(None).await;
    let (pause, is_paused) = tokio::sync::watch::channel(true);
    agent.set_pause_receiver(is_paused);
    let (says, mut said) = mpsc::channel(1);
    let turn = agent.turn("Wait", |update| {
        if matches!(update, recode_agent::Update::Notice(text) if text.contains("paused")) {
            says.try_send(()).unwrap();
        }
    });
    let resume = async {
        said.recv().await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        pause.send_replace(false);
    };
    let (result, ()) = tokio::join!(turn, resume);
    result.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let pause = of(&events, Kind::Pause)[0];
    assert!(pause.end.unwrap() - pause.start >= 50_000);
    let request = of(&events, Kind::Request)[0];
    assert!(request.start >= pause.end.unwrap());
}

#[tokio::test]
async fn nothing_that_looks_like_a_credential_is_recorded() {
    const SECRET: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
    let task = json!({"kind": "code", "task": format!("use {SECRET} to look")});
    let bench = bench(vec![
        MockStep::tool("read_file", json!({"path": "keys.txt"})),
        MockStep::tool("delegate_investigation", task),
        MockStep::text(format!("The key is {SECRET}.")),
        MockStep::text("I will not say it."),
        MockStep::text("Done."),
    ]);
    fs::write(bench.root.join("keys.txt"), format!("key = {SECRET}\n")).unwrap();
    let (mut agent, take) = bench.agent(None).await;
    bench.allow_helpers(&mut agent);
    // Whether the turn ends well is not what this is about.
    let _ = agent.turn(&format!("Try {SECRET}"), |_| {}).await;
    let folder = folder(&bench.store, &take).unwrap();
    bench.index(&take);
    let mut looked_at = 0;
    for file in fs::read_dir(&folder).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
        looked_at += 1;
    }
    assert!(looked_at >= 3, "the recording, its texts and the index");
}

#[tokio::test]
async fn what_the_model_was_given_is_named_and_proved() {
    let long = "word ".repeat(40);
    let bench = bench(vec![
        MockStep::tool("read_file", json!({"path": "a.txt", "limit": 1}))
            .tool_call("read_file", json!({"path": "long.txt", "limit": 2})),
        MockStep::text("Done."),
    ]);
    fs::write(bench.root.join("long.txt"), format!("{long}\n").repeat(9)).unwrap();
    fs::write(bench.root.join("AGENTS.md"), "Use tabs.\n").unwrap();
    let (mut agent, take) = bench.agent(None).await;
    let dirs = Dirs {
        home: bench.home.clone(),
        config: bench.home.join("config"),
        data: bench.home.join("data"),
        cache: bench.home.join("cache"),
    };
    agent.load_guidance_book(dirs).await.unwrap();
    agent.turn("Read the files", |_| {}).await.unwrap();
    let index = bench.index(&take);
    let events = events(&index);
    let requests = of(&events, Kind::Request);
    let carried = index
        .carried(&bench.store, requests[1].id)
        .unwrap()
        .unwrap();
    let sent = sent_with(&index, &bench.store, requests[1]);
    let sorts: Vec<Sort> = sent.iter().map(|sent| sent.sort).collect();
    assert_eq!(
        sorts,
        [Sort::You, Sort::Guidance, Sort::Reply, Sort::Results]
    );
    let items = index.items(&bench.store, &carried, 0, 10, 10_000).unwrap();
    assert!(items.iter().all(|item| item.source == Source::Sent));
    let Piece::Text { text, .. } = &items[1].pieces[0] else {
        panic!("{:?}", items[1])
    };
    assert!(text.starts_with(GUIDANCE_MARKERS[0]) && text.contains("Use tabs."));
    let cut = |piece: &Piece| match piece {
        Piece::Result { tool, is_cut, .. } => (tool.clone().unwrap(), *is_cut),
        _ => panic!("{piece:?}"),
    };
    let cut: Vec<_> = items[3].pieces.iter().map(cut).collect();
    assert_eq!(
        cut,
        [
            ("read_file".to_owned(), Some(false)),
            ("read_file".to_owned(), Some(true))
        ]
    );
    let given = index.given(carried.rest.as_ref().unwrap());
    let sent = &bench.provider.requests()[1];
    let parts = given.instructions.unwrap();
    let texts: Vec<&str> = parts.iter().map(|part| part.text.as_str()).collect();
    let told: Vec<&str> = sent.system.iter().map(|part| part.text.as_str()).collect();
    assert_eq!(texts, told);
    let names: Vec<&str> = parts.iter().map(|part| part.name.as_str()).collect();
    // Workspace-invariant round-trip guidance stays ahead of `project_root` so the leading
    // instruction prefix stays cacheable across workspaces.
    assert_eq!(names, ["core", "round_trips", "project_root"]);
    let tools = given.tools.unwrap();
    assert_eq!(tools.len(), sent.tools.len());
}

/// Once a day an agent looks how much room all recordings take. The one that it writes into stays.
#[tokio::test]
async fn an_agent_sees_to_the_room_that_all_recordings_take() {
    let bench = bench(vec![MockStep::text("one"), MockStep::text("two")]);
    let old = TakeId::new();
    let folder = folder(&bench.store, &old).unwrap();
    recode_debugger::trace::Trace::open(&folder, &old, &bench.root).unwrap();
    let old = folder.join(recode_debugger::trace::FILE);
    let (mut agent, take) = bench.agent(None).await;
    agent.turn("one", |_| {}).await.unwrap();
    assert!(old.exists(), "nobody said how much room there is");

    let mut settings = recode_core::config::Settings::default();
    settings.debugger.keep_gb = 0;
    agent.keep_settings(&settings);
    agent.turn("two", |_| {}).await.unwrap();
    for _ in 0..500 {
        if !old.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!old.exists());
    let mine = recode_debugger::folder(&bench.store, &take).unwrap();
    assert!(mine.join(recode_debugger::trace::FILE).exists());
}
