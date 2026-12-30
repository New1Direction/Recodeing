//! The person stops a turn, and the conversation goes on: what the model had said is kept, every call has an
//! answer, and the next message goes to the same agent.

use futures_util::StreamExt;
use recode_agent::{Agent, AgentError, TurnObservation, check_reopen};
use recode_core::{
    Block, CancellationToken, EventStream, LlmError, Message, MessageKind, ModelCaps, ModelRequest,
    Provider, Role, StopReason, StreamEvent,
};
use recode_llm::{MockProvider, MockStep};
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
    first
        .set_gate_mode(recode_core::config::GateMode::Free)
        .unwrap();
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
