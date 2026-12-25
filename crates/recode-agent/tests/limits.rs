//! `limits` in the settings, as the agent keeps them.

use recode_agent::{Agent, AgentError};
use recode_core::config::Limits;
use recode_core::{Block, Coded, Message, Part};
use recode_llm::{MockProvider, MockStep};
use recode_store::Store;
use serde_json::json;
use std::sync::Arc;

struct Place {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
}

fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    Place { _dir: dir, root }
}

fn agent(place: &Place, limits: &Limits, steps: Vec<MockStep>) -> (Agent, Arc<MockProvider>) {
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "model", &place.root, &place.root).unwrap();
    agent.set_limits(limits);
    (agent, provider)
}

fn read(path: &str) -> MockStep {
    MockStep::tool("read_file", json!({"path": path}))
}

fn reads(count: usize) -> Vec<MockStep> {
    (0..count).map(|_| read("a.txt")).collect()
}

fn steps(max: u32) -> Limits {
    Limits {
        max_steps: Some(max),
        ..Limits::default()
    }
}

fn result_texts(message: &Message) -> Vec<String> {
    let text = |block: &Block| match block {
        Block::ToolResult { parts, .. } => match &parts[0] {
            Part::Text { text } => text.clone(),
            Part::Image { .. } => String::new(),
        },
        other => panic!("{other:?}"),
    };
    message.blocks.iter().map(text).collect()
}

#[tokio::test]
async fn a_turn_makes_no_more_requests_than_the_setting_says() {
    let place = place();
    let mut script = reads(3);
    script.push(MockStep::text("Going on."));
    let (mut agent, provider) = agent(&place, &steps(3), script);
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let error = agent.turn("go", |_| {}).await.unwrap_err();
    assert!(matches!(error, AgentError::Limit(3)), "{error}");
    assert_eq!((error.code(), provider.request_count()), ("turn_limit", 3));

    // The call of the last reply did not run, and the model can be told so: the conversation is whole.
    let last = store.messages(&take).unwrap().pop().unwrap().message;
    assert!(result_texts(&last)[0].contains("did not run"), "{last:?}");
    agent.turn("go on", |_| {}).await.unwrap();
    assert_eq!(provider.request_count(), 4);

    // It opens again later, too, straight after a turn that was stopped like this.
    let (mut second, _) = self::agent(&place, &steps(1), reads(1));
    second
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    assert!(second.turn("more", |_| {}).await.is_err());
    let (mut third, _) = self::agent(&place, &steps(1), vec![MockStep::text("Here.")]);
    third
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    third.turn("and more", |_| {}).await.unwrap();
}

/// The setting is the person's word. What raises the built-in limit does not raise it.
#[tokio::test]
async fn the_setting_holds_against_what_raises_the_built_in_limit() {
    let place = place();
    let (mut limited, provider) = agent(&place, &steps(2), reads(5));
    limited.raise_turn_request_limit(Some(500));
    assert!(matches!(
        limited.turn("go", |_| {}).await,
        Err(AgentError::Limit(2))
    ));
    assert_eq!(provider.request_count(), 2);

    // It can also be more than the built-in limit, which holds where nothing is set.
    let (mut more, provider) = agent(&place, &steps(120), reads(130));
    assert!(matches!(
        more.turn("go", |_| {}).await,
        Err(AgentError::Limit(120))
    ));
    assert_eq!(provider.request_count(), 120);
    let (mut unset, _) = agent(&place, &Limits::default(), reads(130));
    assert!(matches!(
        unset.turn("go", |_| {}).await,
        Err(AgentError::Limit(100))
    ));
}

fn failures(max: u32) -> Limits {
    Limits {
        max_identical_failures: Some(max),
        ..Limits::default()
    }
}

#[tokio::test]
async fn a_turn_stops_when_the_same_call_keeps_failing() {
    let place = place();
    let mut script: Vec<_> = (0..3).map(|_| read("missing.txt")).collect();
    script.push(MockStep::text("I see."));
    let (mut agent, provider) = agent(&place, &failures(3), script);
    let error = agent.turn("go", |_| {}).await.unwrap_err();
    assert_eq!(error.code(), "identical_failures");
    let said = error.to_string();
    assert!(said.contains("read_file") && said.contains('3'), "{said}");
    assert_eq!(provider.request_count(), 3);
    // Every call has its result, and the conversation goes on.
    agent.turn("stop that", |_| {}).await.unwrap();
    assert_eq!(provider.request_count(), 4);
}

#[tokio::test]
async fn failures_that_differ_or_are_not_in_a_row_do_not_stop_a_turn() {
    let place = place();
    let script = || {
        let mut script = vec![
            read("x"),
            read("x"),
            read("a.txt"),
            read("x"),
            read("y"),
            read("x"),
            read("x"),
        ];
        script.push(MockStep::text("Done."));
        script
    };
    let (mut limited, provider) = agent(&place, &failures(3), script());
    limited.turn("go", |_| {}).await.unwrap();
    assert_eq!(provider.request_count(), 8);
    // Calls that work can be the same as often as they like, and each turn counts for itself.
    let mut same = reads(6);
    same.extend([
        MockStep::text("One."),
        read("x"),
        read("x"),
        MockStep::text("Two."),
        read("x"),
        MockStep::text("Three."),
    ]);
    let (mut agent, _) = agent(&place, &failures(3), same);
    for _ in 0..3 {
        agent.turn("go", |_| {}).await.unwrap();
    }
}

#[tokio::test]
async fn without_the_setting_nothing_counts_failures() {
    let place = place();
    let mut script: Vec<_> = (0..9).map(|_| read("missing.txt")).collect();
    script.push(MockStep::text("Done."));
    let (mut agent, _) = agent(&place, &Limits::default(), script);
    agent.turn("go", |_| {}).await.unwrap();
}

#[tokio::test]
async fn a_depth_of_zero_means_no_helpers() {
    let place = place();
    let none = Limits {
        max_overdub_depth: 0,
        ..Limits::default()
    };
    let call = MockStep::tool("search_subagent", json!({"question": "where?"}));
    let (mut without, provider) = agent(&place, &none, vec![call, MockStep::text("Alone, then.")]);
    let names = without.offered_tool_names().unwrap();
    for helper in ["search_subagent", "librarian_subagent", "swarm"] {
        assert!(!names.iter().any(|name| name == helper), "{helper}");
    }
    // A model that asks for one all the same gets an answer, not a helper.
    without.turn("go", |_| {}).await.unwrap();
    assert_eq!(provider.request_count(), 2);

    let (with, _) = agent(&place, &Limits::default(), Vec::new());
    assert!(
        with.offered_tool_names()
            .unwrap()
            .iter()
            .any(|name| name == "search_subagent")
    );
}
