use recode_agent::Agent;
use recode_core::config::GateMode;
use recode_core::{Answer, CancellationToken, QuestionKind};
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;

fn writes_provider() -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("write_file", json!({"path":"first.txt", "content":"first"})),
            MockStep::tool(
                "write_file",
                json!({"path":"second.txt", "content":"second"}),
            ),
            MockStep::text("Done."),
        ],
    ))
}

#[tokio::test]
async fn approval_is_one_call_only_and_denial_does_not_write() {
    let dir = tempfile::tempdir().unwrap();
    let provider = writes_provider();
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (approvals, mut receiver) = mpsc::channel(1);
    let turn = agent.turn_observed_with_interactions(
        "Write files",
        |_| {},
        |_| {},
        choices,
        Some(approvals),
        CancellationToken::new(),
    );
    let answer = async {
        let first = receiver.recv().await.unwrap();
        assert_eq!(first.question.kind, QuestionKind::Permission);
        assert_eq!(first.question.options, ["Allow once", "Deny"]);
        assert!(!dir.path().join("first.txt").exists());
        first
            .answer(Answer::Chose {
                value: "Allow once".into(),
            })
            .unwrap();
        let second = receiver.recv().await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("first.txt")).unwrap(),
            "first"
        );
        assert!(!dir.path().join("second.txt").exists());
        second
            .answer(Answer::Chose {
                value: "Deny".into(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    assert!(!dir.path().join("second.txt").exists());
}

#[tokio::test]
async fn even_a_direct_client_cannot_approve_with_an_unoffered_answer() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("write_file", json!({"path":"blocked.txt", "content":"no"})),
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
        receiver
            .recv()
            .await
            .unwrap()
            .answer(Answer::Chose {
                value: "yes".into(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    assert!(!dir.path().join("blocked.txt").exists());
}

#[tokio::test]
async fn choice_only_api_cannot_approve_a_permission() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("write_file", json!({"path":"blocked.txt", "content":"no"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let (choices, mut receiver) = mpsc::channel(1);
    agent
        .turn_observed_with_choices("Write", |_| {}, |_| {}, choices, CancellationToken::new())
        .await
        .unwrap();
    assert!(receiver.try_recv().is_err());
    assert!(!dir.path().join("blocked.txt").exists());
}

#[tokio::test]
async fn protected_paths_are_never_presented_for_approval() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("write_file", json!({"path":".env", "content":"blocked"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.set_gate_mode(GateMode::Ask).unwrap();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (approvals, mut receiver) = mpsc::channel(1);
    agent
        .turn_observed_with_interactions(
            "Write",
            |_| {},
            |_| {},
            choices,
            Some(approvals),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(receiver.try_recv().is_err());
    assert!(!dir.path().join(".env").exists());
}
