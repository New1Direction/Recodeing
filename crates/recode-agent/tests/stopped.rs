//! A turn ends early, because the person stops it or because it fails, and the conversation goes on: what the model
//! had said is kept, every call has an answer, and the next message goes to the same agent.

use futures_util::StreamExt;
use recode_agent::{Agent, AgentError, TurnObservation, Update, check_reopen};
use recode_core::config::{BounceSettings, GateMode};
use recode_core::{
    Block, CancellationToken, Coded, EventStream, LlmError, Message, MessageKind, ModelCaps,
    ModelRequest, Provider, Role, StopReason, StreamEvent,
};
use recode_llm::{MockError, MockProvider, MockStep};
use recode_store::{RunState, Store};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Place {
    dir: tempfile::TempDir,
    project: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        Self { dir, project }
    }

    fn store(&self) -> Arc<Store> {
        Arc::new(Store::open(self.dir.path().join("recode.db")).unwrap())
    }
}

fn agent(provider: Arc<dyn Provider>, project: &Path, session: &CancellationToken) -> Agent {
    let mut agent = Agent::new(provider, "model", project, project).unwrap();
    agent.set_stream_deltas(true);
    agent.goes_on_after_a_stop(session.clone());
    agent
}

/// Say `text`, and stop the turn when `now` is true for something that it shows. Gives how the turn ended, and the
/// replies that it showed.
async fn say(
    agent: &mut Agent,
    text: &str,
    cancel: &CancellationToken,
    now: impl Fn(&TurnObservation<'_>) -> bool,
) -> (Result<(), AgentError>, Vec<String>) {
    let mut replies = Vec::new();
    let stop = cancel.clone();
    let observe = |observation: TurnObservation<'_>| {
        if let TurnObservation::AssistantMessage(message) = &observation {
            replies.push(message.text());
        }
        if now(&observation) {
            stop.cancel();
        }
    };
    let done = agent
        .turn_asking_observed_with_cancel(
            text,
            |_| {},
            observe,
            false,
            |_| recode_core::Answer::Unavailable,
            cancel.clone(),
        )
        .await;
    (done, replies)
}

fn is_note(message: &Message) -> bool {
    message.meta.kind == MessageKind::Harness && message.text().contains("stopped this turn")
}

/// What the results of a message say, in order.
fn answers(message: &Message) -> Vec<String> {
    let blocks = message.blocks.iter();
    let results = blocks.filter_map(|block| match block {
        Block::ToolResult { parts, .. } => Some(parts.iter().map(part).collect()),
        _ => None,
    });
    results.collect()
}

fn part(part: &recode_core::Part) -> String {
    match part {
        recode_core::Part::Text { text } => text.clone(),
        recode_core::Part::Image { .. } => "a picture".into(),
    }
}

#[tokio::test]
async fn what_the_model_had_said_is_kept_and_the_conversation_goes_on() {
    for is_saved in [false, true] {
        let place = Place::new();
        let long = MockStep::text("The first words. And here are many more words.");
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                long.in_chunks(6).chunk_every_ms(40),
                MockStep::text("Another answer."),
            ],
        ));
        let session = CancellationToken::new();
        let mut agent = agent(provider.clone(), &place.project, &session);
        let store = place.store();
        if is_saved {
            agent.attach_store(store.clone(), None).await.unwrap();
        }
        let shown = std::cell::RefCell::new(String::new());
        let (done, replies) = say(&mut agent, "Go", &session.child_token(), |seen| {
            if let TurnObservation::TextDelta(text) = seen {
                shown.borrow_mut().push_str(text);
            }
            shown.borrow().contains("first")
        })
        .await;
        done.unwrap();
        let said = shown.into_inner();
        assert!(!said.is_empty() && !said.contains("many"), "{said}");
        assert_eq!(
            replies,
            std::slice::from_ref(&said),
            "the page has it as a whole reply, too"
        );

        let never = |_: &TurnObservation<'_>| false;
        let (done, _) = say(&mut agent, "Go on", &session.child_token(), never).await;
        done.unwrap();
        let sent = provider.requests()[1].messages.clone();
        assert_eq!(sent.len(), 4, "{sent:#?}");
        assert_eq!((sent[0].role, sent[0].text()), (Role::User, "Go".into()));
        assert_eq!((sent[1].role, sent[1].text()), (Role::Assistant, said));
        assert!(is_note(&sent[2]), "{:?}", sent[2]);
        assert_eq!(sent[3].text(), "Go on");

        if is_saved {
            let take = agent.current_take_id();
            let runs = store.runs(&take).unwrap();
            assert_eq!(runs[0].state, RunState::Finished);
            assert_eq!(runs[0].stop, Some(StopReason::Cancelled));
            assert_eq!(runs[1].stop, Some(StopReason::EndTurn));
        }
    }
}

#[tokio::test]
async fn every_call_of_the_last_reply_has_an_answer() {
    let place = Place::new();
    let calls = MockStep::tool(
        "execute_command",
        json!({"command": "echo begun; sleep 30; echo late > late.txt"}),
    )
    .tool_call(
        "write_file",
        json!({"path": "after.txt", "content": "after"}),
    );
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![calls, MockStep::text("Understood.")],
    ));
    let session = CancellationToken::new();
    let mut first = agent(provider.clone(), &place.project, &session);
    first.set_execution_options(recode_tools::ExecutionOptions {
        booth: recode_tools::Booth::Off,
        ..recode_tools::ExecutionOptions::default()
    });
    first.set_gate_mode(GateMode::Free).unwrap();
    let store = place.store();
    let take = first.attach_store(store.clone(), None).await.unwrap();

    let stop = session.child_token();
    let soon = stop.clone();
    let started = std::time::Instant::now();
    let (done, _) = say(&mut first, "Go", &stop, move |seen| {
        if matches!(seen, TurnObservation::ToolStarted { .. }) {
            let soon = soon.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                soon.cancel();
            });
        }
        false
    })
    .await;
    done.unwrap();
    assert!(
        started.elapsed().as_secs() < 20,
        "the command did not run on"
    );
    assert!(!place.project.join("after.txt").exists());

    // From the saved conversation, too: another process can go on with it.
    drop(first);
    let root = place.project.canonicalize().unwrap();
    check_reopen(&store, &root, take.as_str()).unwrap();
    let mut again = agent(provider.clone(), &place.project, &session);
    again
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    let never = |_: &TurnObservation<'_>| false;
    let (done, _) = say(&mut again, "Go on", &session.child_token(), never).await;
    done.unwrap();
    let sent = provider.requests()[1].messages.clone();
    assert_eq!(sent.len(), 5, "{sent:#?}");
    let said = answers(&sent[2]);
    assert_eq!(said.len(), 2, "{said:#?}");
    assert!(
        said[0].contains("interrupted") && said[0].contains("begun"),
        "what the command had said until then: {}",
        said[0]
    );
    assert!(said[1].contains("before this call ran"), "{}", said[1]);
    assert!(is_note(&sent[3]), "{:?}", sent[3]);
    assert_eq!(sent[4].text(), "Go on");
}

/// Cancels the turn with the last event of its first reply, so that the reply is whole and the turn is over.
struct StopsWithTheLastWord {
    model: MockProvider,
    stop: CancellationToken,
}

#[async_trait::async_trait]
impl Provider for StopsWithTheLastWord {
    fn family(&self) -> &'static str {
        self.model.family()
    }

    fn connection(&self) -> &str {
        self.model.connection()
    }

    fn caps(&self, model: &str) -> ModelCaps {
        self.model.caps(model)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let stop = self.stop.clone();
        let stream = self.model.stream(request, cancel).await?;
        let stream = stream.inspect(move |event| {
            if matches!(event, Ok(StreamEvent::Done { .. })) {
                stop.cancel();
            }
        });
        Ok(Box::pin(stream))
    }
}

#[tokio::test]
async fn a_reply_that_is_whole_when_the_person_stops_is_kept_once() {
    let place = Place::new();
    let session = CancellationToken::new();
    let stop = session.child_token();
    let steps = vec![MockStep::text("All of it."), MockStep::text("Next.")];
    let provider = Arc::new(StopsWithTheLastWord {
        model: MockProvider::with_steps("mock", steps),
        stop: stop.clone(),
    });
    let mut agent = agent(provider.clone(), &place.project, &session);
    agent.attach_store(place.store(), None).await.unwrap();
    let never = |_: &TurnObservation<'_>| false;
    let (done, replies) = say(&mut agent, "Go", &stop, never).await;
    done.unwrap();
    assert_eq!(replies, ["All of it."]);
    let (done, _) = say(&mut agent, "Go on", &session.child_token(), never).await;
    done.unwrap();
    let sent = provider.model.requests()[1].messages.clone();
    let replies = sent
        .iter()
        .filter(|message| message.role == Role::Assistant);
    let replies: Vec<String> = replies.map(Message::text).collect();
    assert_eq!(replies, ["All of it."], "{sent:#?}");
}

#[tokio::test]
async fn the_end_of_the_session_is_not_a_stop() {
    let place = Place::new();
    let long = MockStep::text("The first words. And many more.");
    let steps = vec![long.in_chunks(6).chunk_every_ms(40)];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let session = CancellationToken::new();
    let mut agent = agent(provider, &place.project, &session);
    let store = place.store();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let end = session.clone();
    let (done, replies) = say(&mut agent, "Go", &session.child_token(), |seen| {
        if matches!(seen, TurnObservation::TextDelta(_)) {
            end.cancel();
        }
        false
    })
    .await;
    assert!(done.is_err());
    assert_eq!(replies, Vec::<String>::new());
    assert_eq!(store.runs(&take).unwrap()[0].state, RunState::Failed);
    assert_eq!(store.messages(&take).unwrap().len(), 1);
}

#[tokio::test]
async fn a_turn_that_is_stopped_before_it_begins_leaves_no_trace() {
    let place = Place::new();
    let steps = vec![MockStep::text("Hello.")];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let session = CancellationToken::new();
    let mut agent = agent(provider.clone(), &place.project, &session);
    let store = place.store();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let stop = session.child_token();
    stop.cancel();
    let never = |_: &TurnObservation<'_>| false;
    say(&mut agent, "Go", &stop, never).await.0.unwrap();
    assert!(agent.was_stopped());
    assert!(store.runs(&take).unwrap().is_empty());

    let next = session.child_token();
    say(&mut agent, "Hello", &next, never).await.0.unwrap();
    assert!(!agent.was_stopped());
    let sent = &provider.requests()[0].messages;
    assert_eq!((sent.len(), sent[0].text()), (1, "Hello".into()));
}

fn never(_: &TurnObservation<'_>) -> bool {
    false
}

/// What the requests of `provider` carried, as who said what.
fn said(provider: &MockProvider, request: usize) -> Vec<(Role, String)> {
    let messages = &provider.requests()[request].messages;
    let said = messages
        .iter()
        .map(|message| (message.role, message.text()));
    said.collect()
}

#[tokio::test]
async fn an_answer_that_broke_off_is_kept_and_the_conversation_goes_on() {
    for is_saved in [false, true] {
        let place = Place::new();
        let cut = MockStep {
            error: Some(MockError {
                mid_stream: true,
                ..MockError::code("network_error")
            }),
            ..MockStep::text("The first words. And here are many more words.").in_chunks(6)
        };
        let steps = vec![cut, MockStep::text("Another answer.")];
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let session = CancellationToken::new();
        let mut agent = agent(provider.clone(), &place.project, &session);
        let store = place.store();
        if is_saved {
            agent.attach_store(store.clone(), None).await.unwrap();
        }
        let (done, replies) = say(&mut agent, "Go", &session.child_token(), never).await;
        assert_eq!(done.unwrap_err().code(), "network_error");
        let [shown] = &replies[..] else {
            panic!("what was shown is a reply now: {replies:?}");
        };
        assert!(
            shown.starts_with("The first") && !shown.ends_with("more words."),
            "{shown}"
        );

        let (done, _) = say(&mut agent, "Go on", &session.child_token(), never).await;
        done.unwrap();
        let wanted = [
            (Role::User, "Go".to_owned()),
            (Role::Assistant, shown.clone()),
            (Role::User, "Go on".to_owned()),
        ];
        assert_eq!(said(&provider, 1), wanted);
        if is_saved {
            let runs = store.runs(&agent.current_take_id()).unwrap();
            assert_eq!(runs[0].state, RunState::Failed);
            assert_eq!(runs[0].error_code.as_deref(), Some("network_error"));
            assert_eq!(runs[1].stop, Some(StopReason::EndTurn));
        }
    }
}

/// A connection that drops for a moment: every reply begins with `first`, breaks off, and starts over.
struct BeginsTwice {
    model: MockProvider,
    first: Vec<StreamEvent>,
}

impl BeginsTwice {
    fn new(steps: Vec<MockStep>, is_ended: bool) -> Arc<Self> {
        let model = || "model".to_owned();
        let delta = "Half of the first".to_owned();
        let mut first = vec![
            StreamEvent::Start { model: model() },
            StreamEvent::Text { index: 0, delta },
        ];
        if is_ended {
            first.push(StreamEvent::BlockEnd { index: 0 });
        }
        let model = MockProvider::with_steps("mock", steps);
        Arc::new(Self { model, first })
    }
}

#[async_trait::async_trait]
impl Provider for BeginsTwice {
    fn family(&self) -> &'static str {
        self.model.family()
    }

    fn connection(&self) -> &str {
        self.model.connection()
    }

    fn caps(&self, model: &str) -> ModelCaps {
        self.model.caps(model)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let first = futures_util::stream::iter(self.first.clone()).map(Ok);
        let rest = self.model.stream(request, cancel).await?;
        Ok(Box::pin(first.chain(rest)))
    }
}

#[tokio::test]
async fn a_reply_that_starts_over_takes_back_what_it_had_shown() {
    for is_ended in [false, true] {
        let place = Place::new();
        let provider = BeginsTwice::new(vec![MockStep::text("All of it.")], is_ended);
        let session = CancellationToken::new();
        let mut agent = agent(provider.clone(), &place.project, &session);
        let shown = std::cell::RefCell::new(String::new());
        let updates = std::cell::RefCell::new(Vec::new());
        let observe = |observation: TurnObservation<'_>| match observation {
            TurnObservation::TextDelta(text) => shown.borrow_mut().push_str(text),
            TurnObservation::Withdrawn => shown.borrow_mut().push('|'),
            TurnObservation::AssistantMessage(message) => {
                shown.borrow_mut().push_str(&format!("={}", message.text()));
            }
            _ => {}
        };
        let update = |update: Update<'_>| match update {
            Update::Withdrawn => updates.borrow_mut().push("withdrawn".to_owned()),
            Update::Notice(text) => updates.borrow_mut().push(text.to_owned()),
            _ => {}
        };
        let cancel = session.child_token();
        let turn = agent.turn_asking_observed_with_cancel(
            "Go",
            update,
            observe,
            false,
            |_| recode_core::Answer::Unavailable,
            cancel,
        );
        turn.await.unwrap();
        let shown = shown.into_inner();
        let (before, after) = shown.split_once('|').unwrap();
        assert!("Half of the first".starts_with(before), "{shown}");
        assert_eq!(after, "All of it.=All of it.");
        assert_eq!(
            updates.into_inner(),
            ["withdrawn", recode_agent::STARTS_OVER]
        );
    }
}

#[tokio::test]
async fn of_a_reply_that_started_over_and_broke_off_only_the_last_try_is_kept() {
    let place = Place::new();
    let cut = MockStep {
        error: Some(MockError {
            mid_stream: true,
            ..MockError::code("network_error")
        }),
        ..MockStep::text("The second try. And here are many more words.").in_chunks(6)
    };
    let provider = BeginsTwice::new(vec![cut, MockStep::text("Next.")], true);
    let session = CancellationToken::new();
    let mut agent = agent(provider.clone(), &place.project, &session);
    let (done, replies) = say(&mut agent, "Go", &session.child_token(), never).await;
    assert_eq!(done.unwrap_err().code(), "network_error");
    assert!(replies[0].starts_with("The second"), "{replies:?}");

    let (done, _) = say(&mut agent, "Go on", &session.child_token(), never).await;
    done.unwrap();
    let sent = said(&provider.model, 1);
    assert_eq!(sent[1], (Role::Assistant, replies[0].clone()));
}

/// Nothing is sent again by itself: the second request goes out because the person wrote something.
#[tokio::test]
async fn a_request_that_failed_ends_its_turn_and_not_the_conversation() {
    for code in [
        "no_credentials",
        "auth_failed",
        "rate_limited",
        "overloaded",
        "provider_error",
        "network_error",
        "timeout",
        "stream_error",
        "outcome_unknown",
        "plan_refused",
    ] {
        let place = Place::new();
        let steps = vec![
            MockStep::fail(MockError::code(code)),
            MockStep::text("Hello."),
        ];
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let session = CancellationToken::new();
        let mut agent = agent(provider.clone(), &place.project, &session);
        let store = place.store();
        let take = agent.attach_store(store.clone(), None).await.unwrap();
        let (done, _) = say(&mut agent, "Go", &session.child_token(), never).await;
        assert_eq!(done.unwrap_err().code(), code);
        assert_eq!(provider.request_count(), 1, "{code}");

        // Here, and from its saved copy.
        drop(agent);
        check_reopen(&store, &place.project, take.as_str()).unwrap();
        let mut again = self::agent(provider.clone(), &place.project, &session);
        let resume = Some(take.to_string());
        again.attach_store(store.clone(), resume).await.unwrap();
        assert_eq!(again.take_reopened_notice(), None, "{code}");
        let (done, _) = say(&mut again, "Go on", &session.child_token(), never).await;
        done.unwrap();
        let wanted = [(Role::User, "Go".into()), (Role::User, "Go on".into())];
        assert_eq!(said(&provider, 1), wanted, "{code}");
    }
}

#[tokio::test]
async fn the_calls_of_a_reply_that_was_too_long_are_answered_and_not_run() {
    let place = Place::new();
    let input = json!({"path": "a.txt", "content": "a"});
    let cut = MockStep::text("Writing it.").tool_call("write_file", input);
    let steps = vec![
        cut.with_stop(StopReason::MaxTokens),
        MockStep::text("Hello."),
    ];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let session = CancellationToken::new();
    let mut agent = agent(provider.clone(), &place.project, &session);
    agent.set_gate_mode(GateMode::Free).unwrap();
    agent.attach_store(place.store(), None).await.unwrap();
    let (done, _) = say(&mut agent, "Go", &session.child_token(), never).await;
    assert_eq!(done.unwrap_err().code(), "turn_incomplete");
    assert_eq!(agent.model_stop(), Some(&StopReason::MaxTokens));
    assert!(!place.project.join("a.txt").exists());

    let (done, _) = say(&mut agent, "Go on", &session.child_token(), never).await;
    done.unwrap();
    let sent = provider.requests()[1].messages.clone();
    assert_eq!(sent.len(), 4, "{sent:#?}");
    let [answer] = &answers(&sent[2])[..] else {
        panic!("{sent:#?}")
    };
    assert!(answer.contains("before this call ran"), "{answer}");
    assert!(!answer.contains("person"), "{answer}");
    assert_eq!(sent[3].text(), "Go on");
}

/// The terminal and editors stop a turn without [`Agent::goes_on_after_a_stop`].
#[tokio::test]
async fn a_cancelled_turn_leaves_no_call_without_an_answer() {
    let place = Place::new();
    let command = json!({"command": "echo begun; sleep 30"});
    let calls = MockStep::tool("execute_command", command)
        .tool_call("write_file", json!({"path": "after.txt", "content": "a"}));
    let steps = vec![calls, MockStep::text("Understood.")];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.project, &place.project).unwrap();
    agent.set_execution_options(recode_tools::ExecutionOptions {
        booth: recode_tools::Booth::Off,
        ..recode_tools::ExecutionOptions::default()
    });
    agent.set_gate_mode(GateMode::Free).unwrap();
    agent.attach_store(place.store(), None).await.unwrap();
    let cancel = CancellationToken::new();
    let soon = cancel.clone();
    let (done, _) = say(&mut agent, "Go", &cancel, move |seen| {
        if matches!(seen, TurnObservation::ToolStarted { .. }) {
            let soon = soon.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                soon.cancel();
            });
        }
        false
    })
    .await;
    // The person is told that nobody knows what the command did, and can write on.
    let why = done.unwrap_err();
    assert!(!why.is_only_a_stop(), "{why}");
    assert!(why.to_string().contains("outcome is unknown"), "{why}");
    agent.turn("Go on", |_| {}).await.unwrap();
    let sent = provider.requests()[1].messages.clone();
    assert_eq!(sent.len(), 4, "{sent:#?}");
    let said = answers(&sent[2]);
    assert_eq!(said.len(), 2, "{said:#?}");
    assert!(said[0].contains("outcome is unknown"), "{}", said[0]);
    assert!(said[1].contains("before this call ran"), "{}", said[1]);
    assert_eq!(sent[3].text(), "Go on");
}

/// Nothing can be added to a conversation from here on, as on a full disk.
fn refuse_messages(place: &Place) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(place.dir.path().join("recode.db")).unwrap();
    let refuse = "CREATE TRIGGER full BEFORE INSERT ON messages \
                  BEGIN SELECT RAISE(ABORT, 'no room'); END";
    db.execute_batch(refuse).unwrap();
    db
}

#[tokio::test]
async fn a_turn_that_could_not_be_saved_goes_on_when_it_is_opened_again() {
    let place = Place::new();
    std::fs::write(place.project.join("note.txt"), "hello\n").unwrap();
    let steps = vec![
        MockStep::tool("read_file", json!({"path": "note.txt"})),
        MockStep::text("Hello."),
    ];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let session = CancellationToken::new();
    let mut agent = agent(provider.clone(), &place.project, &session);
    let store = place.store();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let full = std::cell::RefCell::new(None);
    let (done, _) = say(&mut agent, "Go", &session.child_token(), |seen| {
        if matches!(seen, TurnObservation::ToolStarted { .. }) {
            *full.borrow_mut() = Some(refuse_messages(&place));
        }
        false
    })
    .await;
    assert!(done.is_err());

    // What is saved is not whole, so nothing more goes out from here, and the person is told what helps.
    let (done, _) = say(&mut agent, "Go on", &session.child_token(), never).await;
    let why = done.unwrap_err().to_string();
    assert!(
        why.contains("could not be saved") && why.contains("open"),
        "{why}"
    );
    assert_eq!(provider.request_count(), 1);

    drop(agent);
    let db = full.into_inner().unwrap();
    db.execute_batch("DROP TRIGGER full").unwrap();
    let mut again = self::agent(provider.clone(), &place.project, &session);
    let resume = Some(take.to_string());
    again.attach_store(store, resume).await.unwrap();
    let (done, _) = say(&mut again, "Go on", &session.child_token(), never).await;
    done.unwrap();
    let sent = provider.requests()[1].messages.clone();
    assert_eq!(sent.len(), 4, "{sent:#?}");
    let [answer] = &answers(&sent[2])[..] else {
        panic!("{sent:#?}")
    };
    assert!(answer.contains("It only reads"), "{answer}");
}

#[tokio::test]
async fn a_conversation_that_is_too_long_for_the_model_is_shortened_when_it_fails() {
    for (is_saved, is_on) in [(false, true), (true, true), (true, false)] {
        let place = Place::new();
        let steps = vec![
            MockStep::text("The first answer."),
            MockStep::fail(MockError::code("context_overflow")),
            MockStep::text("Now it fits."),
        ];
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let session = CancellationToken::new();
        let mut agent = agent(provider.clone(), &place.project, &session);
        agent.set_bounce(BounceSettings {
            enabled: is_on,
            ..BounceSettings::default()
        });
        if is_saved {
            agent.attach_store(place.store(), None).await.unwrap();
        }
        let (done, _) = say(&mut agent, "The first task", &session.child_token(), never).await;
        done.unwrap();
        let mut cuts = Vec::new();
        let done = agent
            .turn_asking_observed_with_cancel(
                "The second task",
                |_| {},
                |seen| {
                    if let TurnObservation::Bounced { before_tokens, .. } = seen {
                        cuts.push(before_tokens);
                    }
                },
                false,
                |_| recode_core::Answer::Unavailable,
                session.child_token(),
            )
            .await;
        // The turn failed all the same, and nothing was sent again. What helps now stands where the failure does.
        let error = done.unwrap_err();
        assert_eq!(error.code(), "context_overflow");
        let helps = if is_on {
            ". The conversation was shortened. Send your message again."
        } else {
            ". Go on in a new conversation."
        };
        assert!(error.to_string().ends_with(helps), "{error}");
        assert!(!error.to_string().contains(".."), "{error}");
        assert_eq!(provider.request_count(), 2);
        let (done, _) = say(&mut agent, "The third task", &session.child_token(), never).await;
        done.unwrap();
        let sent = said(&provider, 2);
        if is_on {
            assert_eq!(cuts, [None], "nobody knows how long it was");
            assert_eq!(sent.len(), 2, "{sent:#?}");
            assert!(sent[0].1.contains("The first task") && sent[0].1.contains("The second task"));
        } else {
            assert!(cuts.is_empty(), "{cuts:?}");
            assert_eq!(sent.len(), 4, "{sent:#?}");
        }
        assert_eq!(sent.last().unwrap().1, "The third task");
    }
}
