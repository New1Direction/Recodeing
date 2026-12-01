use recode_agent::{Agent, Update};
use recode_core::{Answer, Block, QuestionKind};
use recode_llm::{MockProvider, MockStep};
use recode_store::{RunState, Store, ToolOutcome};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;

fn provider() -> Arc<MockProvider> {
    Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "ask_choice",
                json!({"question":"Which database?", "options":["SQLite", "Postgres"]}),
            ),
            MockStep::text("Done."),
        ],
    ))
}

#[tokio::test]
async fn choice_is_offered_and_the_selected_answer_reaches_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let mut questions = Vec::new();
    agent
        .turn_asking(
            "Help choose a database",
            |_| {},
            true,
            |question| {
                questions.push(question.clone());
                Answer::Chose {
                    value: "SQLite".into(),
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].kind, QuestionKind::Choice);
    assert_eq!(questions[0].title, "Which database?");
    assert_eq!(questions[0].options, ["SQLite", "Postgres"]);
    let requests = provider.requests();
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "ask_choice")
    );
    assert!(matches!(&requests[1].messages.last().unwrap().blocks[0],
        Block::ToolResult { is_error: false, parts, .. }
        if format!("{parts:?}").contains("SQLite")));
}

#[tokio::test]
async fn a_question_with_nobody_to_ask_tells_the_model_to_decide_and_the_turn_goes_on() {
    // A one-shot run has no one to answer. The question must not end the whole task: the model
    // is told to choose, say what it chose, and continue.
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let mut told_to_decide = false;
    let mut stop_flag = false;
    agent
        .turn_asking(
            "Help choose",
            |update| {
                if let Update::ToolResult(output) = update {
                    told_to_decide = output.is_error
                        && output.data["answer_unavailable"] == true
                        && output.parts.iter().any(|part| {
                            format!("{part:?}")
                                .contains("Choose the most reasonable option yourself")
                        });
                    stop_flag = output.data["answer_required"] == true;
                }
            },
            false,
            |_| panic!("no UI"),
        )
        .await
        .expect("the turn continues after an unanswerable question");
    assert!(told_to_decide);
    assert!(!stop_flag);
    // The model got a second request, with the guidance as the tool result.
    assert_eq!(provider.request_count(), 2);
}

#[tokio::test]
async fn asynchronous_choice_channel_allows_a_reply_without_blocking_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let (sender, mut receiver) = mpsc::channel(1);
    let cancel = recode_core::CancellationToken::new();
    let turn = agent.turn_observed_with_choices("Help choose", |_| {}, |_| {}, sender, cancel);
    let answer = async {
        let request = receiver.recv().await.unwrap();
        assert_eq!(request.question.kind, QuestionKind::Choice);
        assert_eq!(request.question.options, ["SQLite", "Postgres"]);
        request
            .answer(Answer::Chose {
                value: "Postgres".into(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    assert_eq!(provider.request_count(), 2);
    assert!(format!("{:?}", provider.requests()[1].messages).contains("Postgres"));
}

#[tokio::test]
async fn asynchronous_choice_redacts_credentials_before_model_use_and_storage() {
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let (sender, mut receiver) = mpsc::channel(1);
    let turn = agent.turn_observed_with_choices(
        "Help choose",
        |_| {},
        |_| {},
        sender,
        recode_core::CancellationToken::new(),
    );
    let answer = async {
        receiver
            .recv()
            .await
            .unwrap()
            .answer(Answer::Chose {
                value: secret.clone(),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(turn, answer);
    result.unwrap();
    let requests = format!("{:?}", provider.requests());
    let stored = format!("{:?}", store.messages(&take).unwrap());
    assert!(!requests.contains(&secret));
    assert!(!stored.contains(&secret));
    assert!(requests.contains("[REDACTED:"));
    assert!(stored.contains("[REDACTED:"));
}

#[tokio::test]
async fn a_closed_choice_channel_stops_without_guessing() {
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let (sender, receiver) = mpsc::channel(1);
    drop(receiver);
    let result = agent
        .turn_observed_with_choices(
            "Help choose",
            |_| {},
            |_| {},
            sender,
            recode_core::CancellationToken::new(),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(provider.request_count(), 1);
}

#[tokio::test]
async fn cancellation_unblocks_a_waiting_choice() {
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let (sender, mut receiver) = mpsc::channel(1);
    let cancel = recode_core::CancellationToken::new();
    let trigger = cancel.clone();
    let turn = agent.turn_observed_with_choices("Help choose", |_| {}, |_| {}, sender, cancel);
    let interrupt = async {
        let _request = receiver.recv().await.unwrap();
        trigger.cancel();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(turn, interrupt)
    })
    .await
    .expect("waiting for a choice must be cancellable");
    assert!(result.is_err());
    assert_eq!(provider.request_count(), 1);
}

#[tokio::test]
async fn dismissed_unavailable_or_unlisted_answers_stop_the_turn() {
    for answer in [
        Answer::Dismissed,
        Answer::Unavailable,
        Answer::Chose {
            value: "unlisted".into(),
        },
    ] {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![
                MockStep::tool(
                    "ask_choice",
                    json!({
                        "question":"Choose", "options":["A", "B"], "allow_other":false
                    }),
                ),
                MockStep::text("Must not run."),
            ],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
        let mut needs_answer = false;
        let result = agent
            .turn_asking(
                "Choose",
                |update| {
                    if let Update::ToolResult(output) = update {
                        needs_answer = output.is_error && output.data["answer_required"] == true;
                    }
                },
                true,
                |_| answer.clone(),
            )
            .await;
        assert!(result.is_err());
        assert!(needs_answer);
        assert_eq!(provider.request_count(), 1);
    }
}

#[tokio::test]
async fn other_answers_are_redacted_before_the_model_and_observers_see_them() {
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let mut observed = String::new();
    agent
        .turn_asking(
            "Choose",
            |update| {
                if let Update::ToolResult(output) = update {
                    observed = format!("{output:?}");
                    assert_eq!(output.data["answer_redacted"], true);
                }
            },
            true,
            |_| Answer::Chose {
                value: secret.clone(),
            },
        )
        .await
        .unwrap();
    let requests = format!("{:?}", provider.requests());
    let stored = format!("{:?}", store.messages(&take).unwrap());
    assert!(!observed.contains(&secret));
    assert!(!requests.contains(&secret));
    assert!(!stored.contains(&secret));
    assert!(observed.contains("[REDACTED:"));
    assert!(requests.contains("[REDACTED:"));
    assert!(stored.contains("[REDACTED:"));
}

#[tokio::test]
async fn unanswered_saved_turn_records_a_known_failed_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let provider = provider();
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    // A person is there and dismisses the question: that still stops the turn.
    assert!(
        agent
            .turn_asking("Choose", |_| {}, true, |_| Answer::Dismissed)
            .await
            .is_err()
    );
    let runs = store.runs(&take).unwrap();
    assert_eq!(runs[0].state, RunState::Failed);
    let calls = store.tool_calls(&runs[0].id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool, "ask_choice");
    assert_eq!(calls[0].end.as_ref().unwrap().outcome, ToolOutcome::Error);
    assert!(store.open_tool_calls(Some(&take)).unwrap().is_empty());
    assert_eq!(provider.request_count(), 1);
}

#[tokio::test]
async fn unsafe_or_duplicate_choices_are_rejected_without_prompting() {
    for input in [
        json!({"question":"Choose", "options":["Same", "same"]}),
        json!({"question":"Unsafe\u{202e} text", "options":["A", "B"]}),
        json!({"question":"Choose", "options":["A\nB", "C"]}),
        json!({"question":"Choose", "options":["A"]}),
        json!({"question":"Choose", "options":["A", "B"], "unexpected":true}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![MockStep::tool("ask_choice", input), MockStep::text("Done.")],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
        let mut rejected = false;
        agent
            .turn_asking(
                "Choose",
                |update| {
                    if let Update::ToolResult(output) = update {
                        rejected = output.is_error && output.text().contains("invalid ask_choice");
                    }
                },
                true,
                |_| panic!("invalid question must not be presented"),
            )
            .await
            .unwrap();
        assert!(rejected);
        assert_eq!(provider.request_count(), 2);
    }
}
