use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, AgentError, TurnObservation};
use recode_core::{Answer, Block, CancellationToken, Part};
use recode_llm::{MockError, MockProvider, MockStep};
use recode_store::{CommitCounts, RunState, Store, TakeState};
use serde_json::json;
use std::fs;
use std::sync::Arc;

#[tokio::test]
async fn saves_redacted_turns_journals_tools_and_resumes_history() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("note.txt"),
        "API_TOKEN=abcdefghijklmnopqrstuvwx\n",
    )
    .unwrap();
    let store = Arc::new(Store::open(dir.path().join("recode.db")).unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"note.txt"})),
            MockStep::text("Read the note."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &project, &project).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    agent
        .turn(
            "Read note; OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwx",
            |_| {},
        )
        .await
        .unwrap();

    let requests = provider.requests();
    let request_text = format!("{requests:?}");
    assert!(!request_text.contains("abcdefghijklmnopqrstuvwx"));
    assert!(request_text.contains("[REDACTED:"));
    let stored = store.messages(&take).unwrap();
    assert_eq!(stored.len(), 4);
    assert!(!format!("{stored:?}").contains("abcdefghijklmnopqrstuvwx"));
    assert!(
        matches!(&stored[2].message.blocks[0], Block::ToolResult { parts, .. } if matches!(&parts[0], Part::Text { text } if text.contains("[REDACTED:")))
    );
    let runs = store.runs(&take).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Finished);
    assert_eq!(store.model_calls(&take).unwrap().len(), 2);
    assert_eq!(store.tool_calls(&runs[0].id).unwrap().len(), 1);

    let next = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Continuing.")],
    ));
    let mut resumed = Agent::new(next.clone(), "model", &project, &project).unwrap();
    assert_eq!(
        resumed
            .attach_store(store.clone(), Some(take.to_string()))
            .await
            .unwrap(),
        take
    );
    resumed.turn("Continue", |_| {}).await.unwrap();
    assert_eq!(next.requests()[0].messages.len(), 5);
    assert_eq!(store.messages(&take).unwrap().len(), 6);
}

/// The turn said why it failed. The same request is not sent again; what the person writes next is a new one.
#[tokio::test]
async fn a_conversation_whose_last_turn_failed_goes_on_from_its_saved_copy() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::fail(MockError::code("outcome_unknown"))],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    assert!(agent.turn("Do work", |_| {}).await.is_err());
    assert_eq!(store.runs(&take).unwrap()[0].state, RunState::Failed);
    let steps = vec![MockStep::text("Going on.")];
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut resumed = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    let resume = Some(take.to_string());
    resumed.attach_store(store.clone(), resume).await.unwrap();
    assert_eq!(provider.request_count(), 0);
    resumed.turn("Go on", |_| {}).await.unwrap();
    let request = &provider.requests()[0].messages;
    let texts: Vec<_> = request.iter().map(|message| message.text()).collect();
    assert_eq!(texts, ["Do work", "Go on"]);
    // What the lost request cost is still unknown.
    assert_eq!(store.take(&take).unwrap().totals.cost_micro_usd(), None);
}

/// A run limit is checked before a request is recorded or sent, so a turn it stops has nothing
/// unknown in it: every tool call ended and its results are saved. The conversation goes on.
#[tokio::test]
async fn resumes_a_turn_stopped_at_the_request_limit() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.txt"), "hello\n").unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"note.txt"})),
            MockStep::text("Must not be sent."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "model", dir.path(), dir.path()).unwrap();
    agent.set_budget(Arc::new(
        RunBudget::new(RunLimits {
            max_requests: 1,
            output_per_request: 1024,
            max_requested_output: None,
        })
        .unwrap(),
    ));
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    assert!(agent.turn("Read the note", |_| {}).await.is_err());
    assert_eq!(provider.request_count(), 1);
    let run = &store.runs(&take).unwrap()[0];
    assert_eq!(run.state, RunState::Failed);
    assert_eq!(run.error_code.as_deref(), Some("request_limit"));

    let next = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Continuing.")],
    ));
    let mut resumed = Agent::new(next.clone(), "model", dir.path(), dir.path()).unwrap();
    resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    resumed.turn("Go on", |_| {}).await.unwrap();
    let sent = &next.requests()[0].messages;
    assert!(
        matches!(&sent[sent.len() - 2].blocks[0], Block::ToolResult { parts, .. } if matches!(&parts[0], Part::Text { text } if text.contains("hello")))
    );
    assert_eq!(sent[sent.len() - 1].text(), "Go on");
}

#[tokio::test]
async fn credential_in_model_tool_input_is_not_saved_or_executed() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let write = || {
        MockStep::tool(
            "write_file",
            json!({"path":"secret.txt","content":"API_TOKEN=abcdefghijklmnopqrstuvwx"}),
        )
    };
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![write(), write(), write()],
    ));
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    assert!(matches!(
        agent.turn("Write a file", |_| {}).await,
        Err(AgentError::ReplyWithheld(_))
    ));
    assert!(!dir.path().join("secret.txt").exists());
    assert!(!format!("{:?}", store.messages(&take).unwrap()).contains("abcdefghijklmnopqrstuvwx"));
}

#[tokio::test]
async fn stale_session_does_not_send_or_append_over_newer_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let first_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("First.")],
    ));
    let mut first = Agent::new(first_provider, "model", dir.path(), dir.path()).unwrap();
    let take = first.attach_store(store.clone(), None).await.unwrap();
    let stale_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Stale.")],
    ));
    let mut stale = Agent::new(stale_provider.clone(), "model", dir.path(), dir.path()).unwrap();
    stale
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    first.turn("First turn", |_| {}).await.unwrap();
    assert!(matches!(
        stale.turn("Stale turn", |_| {}).await,
        Err(AgentError::Session(_))
    ));
    assert_eq!(stale_provider.request_count(), 0);
    assert_eq!(store.messages(&take).unwrap().len(), 2);
    let fresh_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Fresh.")],
    ));
    let mut fresh = Agent::new(fresh_provider, "model", dir.path(), dir.path()).unwrap();
    fresh
        .attach_store(store, Some(take.to_string()))
        .await
        .unwrap();
    fresh.turn("Continue", |_| {}).await.unwrap();
}

#[tokio::test]
async fn one_short_turn_syncs_only_request_reply_and_run_end() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Arc::new(Store::open(dir.path().join("recode.db")).unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Hello back.")],
    ));
    let mut agent = Agent::new(provider, "model", &project, &project).unwrap();
    let take = agent
        .attach_store_for_turn(store.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 0,
            deferred: 1,
        }
    );

    agent.turn("Hello", |_| {}).await.unwrap();
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 3,
            deferred: 3,
        }
    );
    let stored = store.messages(&take).unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].message.text(), "Hello");
    assert_eq!(stored[1].message.text(), "Hello back.");
    assert_eq!(store.runs(&take).unwrap()[0].state, RunState::Finished);
    assert_eq!(store.model_calls(&take).unwrap().len(), 1);
}

#[tokio::test]
async fn turn_stopped_before_first_request_syncs_take_and_user_message() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let db = dir.path().join("recode.db");
    let store = Arc::new(Store::open(&db).unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Must not be sent.")],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &project, &project).unwrap();
    let take = agent
        .attach_store_for_turn(store.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 0,
            deferred: 1,
        }
    );

    let cancel = CancellationToken::new();
    let stop_on_user = cancel.clone();
    let outcome = agent
        .turn_asking_observed_with_cancel(
            "Stop before send",
            |_| {},
            move |observation| {
                if matches!(observation, TurnObservation::UserMessage(_)) {
                    stop_on_user.cancel();
                }
            },
            false,
            |_| Answer::Unavailable,
            cancel,
        )
        .await;
    assert!(outcome.is_err());
    assert_eq!(provider.request_count(), 0);
    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 1,
            deferred: 3,
        }
    );

    let copy = dir.path().join("survivor.db");
    fs::copy(&db, &copy).unwrap();
    fs::copy(db.with_extension("db-wal"), copy.with_extension("db-wal")).unwrap();
    let reopened = Store::open(&copy).unwrap();
    reopened.recover().unwrap();
    assert_eq!(reopened.take(&take).unwrap().state, TakeState::Error);
    let runs = reopened.runs(&take).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Failed);
    let stored = reopened.messages(&take).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].message.text(), "Stop before send");
    assert!(reopened.model_calls(&take).unwrap().is_empty());
}

#[tokio::test]
async fn synced_attach_store_syncs_empty_take_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let db = dir.path().join("recode.db");
    let store = Arc::new(Store::open(&db).unwrap());
    let provider = Arc::new(MockProvider::with_steps("mock", vec![]));
    let mut agent = Agent::new(provider, "model", &project, &project).unwrap();
    let take = agent.attach_store(store.clone(), None).await.unwrap();

    assert_eq!(
        store.commit_counts(),
        CommitCounts {
            synced: 1,
            deferred: 0,
        }
    );

    let copy = dir.path().join("empty-survivor.db");
    fs::copy(&db, &copy).unwrap();
    fs::copy(db.with_extension("db-wal"), copy.with_extension("db-wal")).unwrap();
    let reopened = Store::open(&copy).unwrap();
    let saved = reopened.take(&take).unwrap();
    assert_eq!(saved.id, take);
    assert_eq!(saved.state, TakeState::Idle);
    assert_eq!(saved.message_count, 0);
}
