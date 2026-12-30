//! Going back to an earlier message: the conversation, the files, and what must not get lost.

use recode_agent::recovery::{RewindRequest, RewindTo};
use recode_agent::turn_undo::TurnUndoGuard;
use recode_agent::{Agent, RewindPoint};
use recode_core::config::GateMode;
use recode_core::paths::Dirs;
use recode_core::{Coded, Message, MessageKind, Role, TakeId};
use recode_llm::{MockError, MockProvider, MockStep};
use recode_store::Store;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

struct Place {
    top: tempfile::TempDir,
    root: PathBuf,
    store: Arc<Store>,
}

impl Place {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().canonicalize().unwrap().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a"), "0\n").unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        Self { top, root, store }
    }

    async fn agent(&self, steps: Vec<MockStep>) -> (Agent, Arc<MockProvider>, TakeId) {
        let provider = Arc::new(MockProvider::with_steps("mock", steps));
        let home = self.top.path();
        let mut agent = Agent::new(provider.clone(), "model", &self.root, home).unwrap();
        agent.set_gate_mode(GateMode::Free).unwrap();
        agent.set_undo_folder(self.top.path().join("undo"));
        let take = agent.attach_store(self.store.clone(), None).await.unwrap();
        (agent, provider, take)
    }

    fn a(&self) -> String {
        std::fs::read_to_string(self.root.join("a")).unwrap()
    }
}

/// A turn in which the agent writes `text` to the file `a` and says so.
fn writes(text: &str) -> [MockStep; 2] {
    let command = format!("echo {text} > a");
    [
        MockStep::tool("execute_command", json!({"command": command})),
        MockStep::text(format!("Wrote {text}.")),
    ]
}

fn texts(points: &[RewindPoint]) -> Vec<&str> {
    points.iter().map(|point| point.text.as_str()).collect()
}

/// What the last request showed the model of the conversation, person and model in turn.
fn shown(provider: &MockProvider) -> Vec<String> {
    let request = provider.requests().pop().unwrap();
    let messages = request.messages.iter();
    let texts = messages.map(|message| message.text());
    texts.filter(|text| !text.is_empty()).collect()
}

#[tokio::test]
async fn the_conversation_and_the_files_go_back_together_and_the_old_one_stays() {
    let place = Place::new();
    let mut steps: Vec<MockStep> = ["1", "2", "3"].iter().flat_map(|n| writes(n)).collect();
    steps.push(MockStep::text("Another way, then."));
    let (mut agent, provider, first) = place.agent(steps).await;
    for prompt in ["one", "two", "three"] {
        agent.turn(prompt, |_| {}).await.unwrap();
    }
    let whole = place.store.messages(&first).unwrap();
    let points = agent.rewind_points().await.unwrap();
    assert_eq!(texts(&points), ["three", "two", "one"]);
    assert_eq!(points[1].files.as_ref().unwrap().files, ["a"]);

    let back = agent.rewind(&points[1].message, true).await.unwrap();
    assert_eq!((back.text.as_str(), &back.left), ("two", &first));
    assert_eq!(back.files.unwrap().files, ["a"]);
    assert_eq!(place.a(), "1\n");
    assert_ne!(back.take, first);
    assert_eq!(agent.current_take_id(), back.take);

    agent.turn("two, but better", |_| {}).await.unwrap();
    assert_eq!(shown(&provider), ["one", "Wrote 1.", "two, but better"]);
    // Nothing of the old conversation changed, and it can be opened again.
    assert_eq!(place.store.messages(&first).unwrap(), whole);
    agent.resume_saved_take(first.as_str()).await.unwrap();
    assert_eq!(
        texts(&agent.rewind_points().await.unwrap()),
        ["three", "two", "one"]
    );
}

#[tokio::test]
async fn going_back_twice_goes_through_the_conversation_it_came_from() {
    let place = Place::new();
    let steps: Vec<MockStep> = ["1", "2", "3"].iter().flat_map(|n| writes(n)).collect();
    let (mut agent, _, _) = place.agent(steps).await;
    agent.turn("one", |_| {}).await.unwrap();
    agent.turn("two", |_| {}).await.unwrap();
    let points = agent.rewind_points().await.unwrap();
    agent.rewind(&points[0].message, true).await.unwrap();
    agent.turn("two again", |_| {}).await.unwrap();
    assert_eq!(place.a(), "3\n");
    // The first turn was made in the conversation before this one.
    let points = agent.rewind_points().await.unwrap();
    assert_eq!(texts(&points), ["two again", "one"]);
    agent.rewind(&points[1].message, true).await.unwrap();
    assert_eq!(place.a(), "0\n");
    assert!(agent.rewind_points().await.unwrap().is_empty());
}

#[tokio::test]
async fn before_the_first_message_the_projects_guidance_is_not_lost() {
    let place = Place::new();
    std::fs::write(place.root.join("AGENTS.md"), "Always say please.\n").unwrap();
    let steps = vec![MockStep::text("Hello."), MockStep::text("Hello again.")];
    let (mut agent, provider, _) = place.agent(steps).await;
    let dirs = Dirs {
        home: place.top.path().into(),
        config: place.top.path().join("config"),
        data: place.top.path().join("data"),
        cache: place.top.path().join("cache"),
    };
    agent.load_guidance_book(dirs).await.unwrap();
    agent.turn("look at @a now", |_| {}).await.unwrap();
    assert!(shown(&provider)[0].contains("[Inline file reference: a]"));

    let points = agent.rewind_points().await.unwrap();
    // What the mention brought in is not what the person typed.
    assert_eq!(texts(&points), ["look at @a now"]);
    let back = agent.rewind(&points[0].message, true).await.unwrap();
    assert!(back.messages.is_empty());
    agent.turn("hi", |_| {}).await.unwrap();
    let shown = shown(&provider);
    assert_eq!(shown[0], "hi");
    assert!(shown[1].contains("Always say please."), "{shown:?}");
    assert_eq!(shown.len(), 2, "{shown:?}");
}

#[tokio::test]
async fn when_the_files_cannot_go_back_nothing_changes_and_the_conversation_can_go_alone() {
    let place = Place::new();
    let (mut agent, _, take) = place.agent(writes("1").into()).await;
    agent.turn("one", |_| {}).await.unwrap();
    std::fs::write(place.root.join("a"), "1\nand a line of mine\n").unwrap();
    let point = agent.rewind_points().await.unwrap().remove(0);

    let error = agent.rewind(&point.message, true).await.unwrap_err();
    assert_eq!(error.code(), "rewind_refused");
    assert!(error.to_string().contains("`a`"), "{error}");
    assert_eq!(agent.current_take_id(), take);
    assert_eq!(place.a(), "1\nand a line of mine\n");

    let back = agent.rewind(&point.message, false).await.unwrap();
    assert_eq!((back.files, back.left), (None, take));
    assert_eq!(place.a(), "1\nand a line of mine\n");
}

/// A turn that fails closes its conversation for good. Going back before it is the way out.
#[tokio::test]
async fn a_conversation_whose_last_turn_failed_goes_on_from_before_it() {
    let place = Place::new();
    let mut steps: Vec<MockStep> = writes("1").into();
    steps.extend(writes("2").into_iter().take(1));
    steps.push(MockStep::fail(MockError::code("server")));
    steps.push(MockStep::text("Better."));
    let (mut agent, _, _) = place.agent(steps).await;
    agent.turn("one", |_| {}).await.unwrap();
    agent.turn("two", |_| {}).await.unwrap_err();
    assert_eq!(place.a(), "2\n");
    agent.turn("go on", |_| {}).await.unwrap_err();

    let points = agent.rewind_points().await.unwrap();
    let two = points.iter().find(|point| point.text == "two").unwrap();
    agent.rewind(&two.message, true).await.unwrap();
    assert_eq!(place.a(), "1\n");
    agent.turn("two, gently", |_| {}).await.unwrap();
}

#[tokio::test]
async fn an_unsaved_conversation_says_that_it_has_nothing_to_go_back_to() {
    let place = Place::new();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Hi.")],
    ));
    let mut agent = Agent::new(provider, "model", &place.root, &place.root).unwrap();
    agent.turn("hi", |_| {}).await.unwrap();
    let error = agent.rewind_points().await.unwrap_err();
    assert_eq!(error.code(), "rewind_refused");
}

/// Going back is no way around a spending limit: what was spent before still counts.
#[tokio::test]
async fn what_was_spent_before_going_back_still_counts() {
    let place = Place::new();
    let (mut agent, _, first) = place.agent(vec![MockStep::text("Hi.")]).await;
    agent.turn("hi", |_| {}).await.unwrap();
    let id = place.store.track_spend(&first).unwrap();
    place.store.settle_claim(id, Some(700)).unwrap();
    let before = place.store.ceiling_spend(&first).unwrap().spent_micro_usd;
    let point = agent.rewind_points().await.unwrap().remove(0);
    let back = agent.rewind(&point.message, true).await.unwrap();
    let after = place
        .store
        .ceiling_spend(&back.take)
        .unwrap()
        .spent_micro_usd;
    assert_eq!(after, before);
    assert_eq!(place.store.messages(&back.take).unwrap().len(), 0);
    assert!(
        place
            .store
            .messages(&first)
            .unwrap()
            .iter()
            .any(|m| m.message.role == Role::User)
    );
}

/// Two programs in one project. The other one's turn would take what a rewind moves for its own work.
#[tokio::test]
async fn files_stay_while_another_turn_is_at_work_and_the_conversation_can_go_back() {
    let place = Place::new();
    let mut steps = vec![MockStep::text("Hello.")];
    steps.extend(writes("1"));
    let (mut agent, _, take) = place.agent(steps).await;
    for prompt in ["hello", "one"] {
        agent.turn(prompt, |_| {}).await.unwrap();
    }
    let points = agent.rewind_points().await.unwrap();
    let undo = place.top.path().join("undo");
    let other = TurnUndoGuard::capture(&place.root, &undo, "the other one's");

    let refused = agent.rewind(&points[0].message, true).await.unwrap_err();
    assert_eq!(refused.code(), "turn_running", "{refused}");
    assert_eq!(place.a(), "1\n");
    assert_eq!(agent.current_take_id(), take);
    let request = RewindRequest {
        to: RewindTo::Back(1),
        files: true,
    };
    let refused = agent.go_back(&request).await.unwrap_err();
    assert_eq!(refused.code(), "turn_running");
    let told = refused.to_string();
    assert!(told.starts_with("Wait for the active turn"), "{told}");
    assert!(told.contains("/rewind 1 chat"), "{told}");

    drop(other);
    agent.rewind(&points[0].message, true).await.unwrap();
    assert_eq!(place.a(), "0\n");
    // Where no file would move, nobody has to wait.
    let _other = TurnUndoGuard::capture(&place.root, &undo, "the other one's");
    let points = agent.rewind_points().await.unwrap();
    agent.rewind(&points[0].message, true).await.unwrap();
}

/// The files go back first. When the conversation then cannot follow, they come forward again, and
/// the attempt leaves no second conversation among the saved ones.
#[tokio::test]
async fn files_come_forward_again_when_the_conversation_cannot_follow() {
    let place = Place::new();
    let (mut agent, _, take) = place.agent(writes("1").into()).await;
    agent.turn("one", |_| {}).await.unwrap();
    // A conversation with a key in it is never opened. No agent stores one, so it is put there by
    // hand, with a turn after it: a stand-in for whatever can keep a conversation from opening.
    let key = format!("sk-ant-api03-{}", "a1B2".repeat(12));
    let bad = Message::user(key).with_kind(MessageKind::Harness);
    let two = Message::user("two");
    for message in [&bad, &two] {
        place.store.append_message(&take, message).unwrap();
    }
    let undo = place.top.path().join("undo");
    let turn = TurnUndoGuard::capture(&place.root, &undo, "two").for_message(two.id.as_str());
    std::fs::write(place.root.join("a"), "2\n").unwrap();
    drop(turn);

    let error = agent.rewind(&two.id, true).await.unwrap_err();
    assert!(error.to_string().contains("nothing changed"), "{error}");
    assert_eq!(place.a(), "2\n");
    assert_eq!(agent.current_take_id(), take);
    let saved = agent.list_project_takes(10).await.unwrap();
    assert_eq!(saved.len(), 1, "{saved:?}");
    // The turns are where they were: going further back works.
    let points = agent.rewind_points().await.unwrap();
    assert_eq!(texts(&points), ["two", "one"]);
    agent.rewind(&points[1].message, true).await.unwrap();
    assert_eq!(place.a(), "0\n");
}
