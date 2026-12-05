//! What a front end such as the ACP server needs from a turn: which call an approval is for,
//! a way to turn the choice tool off, and why the model ended a turn early.

use recode_agent::Agent;
use recode_core::config::GateMode;
use recode_core::{Answer, CancellationToken, StopReason};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;

#[tokio::test]
async fn an_approval_names_the_tool_call_it_is_for() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::default().tool_call_with_id(
                "call_7",
                "write_file",
                json!({"path":"named.txt", "content":"text"}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (approvals, mut receiver) = mpsc::channel(1);
    let turn = agent.turn_observed_with_interactions(
        "Write",
        |_| {},
        |_| {},
        choices,
        Some(approvals),
        CancellationToken::new(),
    );
    let answer = async {
        let request = receiver.recv().await.unwrap();
        assert_eq!(request.call_id, "call_7");
        assert_eq!(request.tool, "write_file");
        request
            .answer(Answer::Chose {
                value: "Deny".into(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    assert!(!dir.path().join("named.txt").exists());
}

#[tokio::test]
async fn the_choice_tool_can_be_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps("mock", Vec::new()));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    assert!(
        agent
            .offered_tool_names()
            .unwrap()
            .contains(&"ask_choice".to_string())
    );
    agent.set_offer_choices(false);
    let names = agent.offered_tool_names().unwrap();
    assert!(!names.contains(&"ask_choice".to_string()));
    assert!(names.contains(&"read_file".to_string()));
}

#[tokio::test]
async fn a_called_choice_tool_that_is_off_does_not_ask() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "ask_choice",
                json!({"question":"Which?", "options":["A", "B"]}),
            ),
            MockStep::text("Asked in prose instead."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.set_offer_choices(false);
    let (choices, mut choice_receiver) = mpsc::channel(1);
    agent
        .turn_observed_with_interactions(
            "Pick one",
            |_| {},
            |_| {},
            choices,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(choice_receiver.try_recv().is_err());
}

#[tokio::test]
async fn an_output_limit_is_reported_as_the_model_stop() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("cut sh").with_stop(StopReason::MaxTokens)],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    assert_eq!(agent.model_stop(), None);
    assert!(agent.turn("Write a lot", |_| {}).await.is_err());
    assert_eq!(agent.model_stop(), Some(&StopReason::MaxTokens));
    // The next turn is refused for another reason, and the old stop is not reported again.
    assert!(agent.turn("Continue", |_| {}).await.is_err());
    assert_eq!(agent.model_stop(), None);
}

#[tokio::test]
async fn a_refusal_is_reported_as_the_model_stop() {
    let dir = tempfile::tempdir().unwrap();
    let refusal = StopReason::Refusal {
        category: None,
        explanation: None,
    };
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("No.").with_stop(refusal.clone())],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    assert!(agent.turn("Do it", |_| {}).await.is_err());
    assert_eq!(agent.model_stop(), Some(&refusal));
}

#[tokio::test]
async fn a_finished_turn_has_no_model_stop() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Hello.")],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Hi", |_| {}).await.unwrap();
    assert_eq!(agent.model_stop(), None);
}
