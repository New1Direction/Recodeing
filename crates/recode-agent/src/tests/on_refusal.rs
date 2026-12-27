//! Unit tests of on refusal: another model answers when the provider declines a request.

use crate::*;
use recode_llm::{MockProvider, MockStep};

fn refused(text: &str) -> MockStep {
    MockStep::text(text).with_stop(StopReason::Refusal {
        category: Some("cyber".into()),
        explanation: Some("Blocked.".into()),
    })
}

/// An agent on `main` ("opus") in a fresh project.
fn agent_on(main: Arc<MockProvider>) -> (Agent, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let mut agent = Agent::new(main, "opus", &root, temp.path()).unwrap();
    agent.set_gate_mode(GateMode::Workspace).unwrap();
    (agent, temp)
}

async fn turn(agent: &mut Agent, prompt: &str) -> (Result<(), AgentError>, Vec<String>) {
    let mut notices = Vec::new();
    let result = agent
        .turn(prompt, |update| match update {
            Update::Notice(text) => notices.push(text.to_string()),
            Update::Withdrawn => notices.push("<withdrawn>".into()),
            _ => {}
        })
        .await;
    (result, notices)
}

fn switch_to(other: &Arc<MockProvider>) -> OnRefusal {
    OnRefusal::Switch {
        provider: other.clone(),
        connection: "deepseek".into(),
        model: "deepseek-flash".into(),
    }
}

#[tokio::test]
async fn a_refusal_hands_the_request_to_the_other_model_for_the_rest_of_the_session() {
    let main = Arc::new(MockProvider::with_steps(
        "mock",
        vec![refused("PARTIAL-DECLINED")],
    ));
    let other = Arc::new(MockProvider::with_steps(
        "deepseek",
        vec![
            MockStep::text("First answer."),
            MockStep::text("Second answer."),
        ],
    ));
    let (mut agent, _temp) = agent_on(main.clone());
    agent.set_on_refusal(Some(switch_to(&other)));
    assert_eq!(agent.model_in_use().unwrap(), ModelRef::new("mock", "opus"));

    let (result, notices) = turn(&mut agent, "install the app").await;
    result.unwrap();
    assert_eq!(
        agent.model_in_use().unwrap(),
        ModelRef::new("deepseek", "deepseek-flash")
    );
    assert_eq!(
        notices,
        vec![
            "<withdrawn>",
            "opus declined this request (cyber). Switching to deepseek/deepseek-flash for the rest of this session; the conversation so far goes to deepseek. A new session starts on opus again."
        ]
    );
    let sent = other.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].model, "deepseek-flash");
    assert!(
        sent[0]
            .messages
            .iter()
            .any(|m| m.text().contains("install the app"))
    );
    // The declined reply is dropped, not sent on as if the model had said it.
    assert!(
        !sent[0]
            .messages
            .iter()
            .any(|m| m.text().contains("PARTIAL-DECLINED"))
    );

    // The next turn stays on the other model.
    let (result, notices) = turn(&mut agent, "and then?").await;
    result.unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(main.requests().len(), 1);
    assert_eq!(other.requests().len(), 2);
}

#[tokio::test]
async fn without_on_refusal_a_refusal_ends_the_turn_and_says_so() {
    let main = Arc::new(MockProvider::with_steps("mock", vec![refused("No.")]));
    let (mut agent, _temp) = agent_on(main);

    let (result, _) = turn(&mut agent, "install the app").await;
    let error = result.unwrap_err();
    assert_eq!(error.code(), "turn_incomplete");
    assert_eq!(
        error.to_string(),
        "model did not complete the turn: opus declined this request (cyber)"
    );
}

#[tokio::test]
async fn a_refusal_model_that_cannot_be_used_is_named_with_the_reason() {
    let main = Arc::new(MockProvider::with_steps("mock", vec![refused("No.")]));
    let (mut agent, _temp) = agent_on(main);
    agent.set_on_refusal(Some(OnRefusal::Unavailable {
        connection: "deepseek".into(),
        reason: "no DEEPSEEK_API_KEY; run `recode setup` to add one".into(),
    }));

    let (result, notices) = turn(&mut agent, "install the app").await;
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(
        result.unwrap_err().to_string(),
        "model did not complete the turn: opus declined this request (cyber); the refusal model `deepseek` cannot be used: no DEEPSEEK_API_KEY; run `recode setup` to add one"
    );
}

#[tokio::test]
async fn the_switch_happens_once_and_a_second_refusal_ends_the_turn() {
    let main = Arc::new(MockProvider::with_steps("mock", vec![refused("No.")]));
    let other = Arc::new(MockProvider::with_steps(
        "deepseek",
        vec![refused("Also no.")],
    ));
    let (mut agent, _temp) = agent_on(main);
    agent.set_on_refusal(Some(switch_to(&other)));

    let (result, notices) = turn(&mut agent, "install the app").await;
    assert_eq!(notices.len(), 2);
    assert_eq!(
        result.unwrap_err().to_string(),
        "model did not complete the turn: deepseek-flash declined this request (cyber)"
    );
    assert_eq!(other.requests().len(), 1);
}
