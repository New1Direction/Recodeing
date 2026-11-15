use recode_agent::{Agent, TurnObservation, TurnProgress};
use recode_core::{Answer, CancellationToken};
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

#[tokio::test]
async fn observations_preserve_message_and_tool_call_order() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("example.txt"), "project evidence\n").unwrap();
    let provider = Arc::new(MockProvider::new(
        "mock",
        MockScript::new()
            .step(MockStep::tool("read_file", json!({"path":"example.txt"})))
            .step(MockStep::text("Finished.")),
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let mut events = Vec::new();
    agent
        .turn_asking_observed_with_cancel(
            "Read the file",
            |_| {},
            |event| match event {
                TurnObservation::UserMessage(message) => {
                    events.push(format!("user:{}", message.text()));
                }
                TurnObservation::RequestStarted { step } => {
                    events.push(format!("request:{step}"));
                }
                TurnObservation::AssistantMessage(message) => {
                    let calls = message.tool_calls();
                    if let Some(call) = calls.first() {
                        events.push(format!("assistant:{}:{}", call.name, call.id));
                    } else {
                        events.push(format!("assistant:{}", message.text()));
                    }
                }
                TurnObservation::ModelCompleted { step, .. } => {
                    events.push(format!("completed:{step}"));
                }
                TurnObservation::ToolFinished { call, output, .. } => events.push(format!(
                    "tool:{}:{}:{}",
                    call.name,
                    call.id,
                    output.text().trim()
                )),
            },
            false,
            |_| Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(events.len(), 8);
    assert_eq!(events[0], "user:Read the file");
    assert_eq!(events[1], "request:1");
    let id = events[2].strip_prefix("assistant:read_file:").unwrap();
    assert!(!id.is_empty());
    assert_eq!(
        events[4],
        format!("tool:read_file:{id}:1: project evidence")
    );
    assert_eq!(events[3], "completed:1");
    assert_eq!(events[5], "request:2");
    assert_eq!(events[6], "assistant:Finished.");
    assert_eq!(events[7], "completed:2");
}

#[tokio::test]
async fn unchecked_model_response_is_never_observed() {
    let temp = tempfile::tempdir().unwrap();
    // A deliberately artificial credential-shaped fixture.
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text(fake_key).with_usage(recode_core::Usage {
            input: Some(21),
            ..recode_core::Usage::default()
        })],
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let mut count = 0;
    let mut usage = None;
    let result = agent
        .turn_asking_observed_with_cancel(
            "Say something",
            |_| {},
            |event| {
                if matches!(event, TurnObservation::AssistantMessage(_)) {
                    count += 1;
                }
                if let TurnObservation::ModelCompleted {
                    usage: observed, ..
                } = event
                {
                    usage = Some(observed);
                }
            },
            false,
            |_| Answer::Unavailable,
            CancellationToken::new(),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(count, 0);
    assert_eq!(usage.unwrap().input, Some(21));
}

#[tokio::test]
async fn progress_arrives_before_an_unchecked_response_finishes_without_exposing_it() {
    let temp = tempfile::tempdir().unwrap();
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text(fake_key).in_chunks(4).chunk_every_ms(150)],
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let (choices, _choice_receiver) = mpsc::channel(1);
    let (notify, received) = oneshot::channel();
    let mut notify = Some(notify);
    let turn = agent.turn_observed_with_progress(
        "Respond",
        |_| {},
        |_| {},
        |progress| {
            if let Some(notify) = notify.take() {
                let _ = notify.send(progress);
            }
        },
        (choices, None),
        CancellationToken::new(),
    );
    tokio::pin!(turn);
    let progress = tokio::select! {
        event = received => event.unwrap(),
        result = &mut turn => panic!("turn ended before progress: {result:?}"),
    };
    assert_eq!(progress, TurnProgress::ResponseStarted { step: 1 });
    assert!(turn.await.is_err());
}

#[tokio::test]
async fn response_progress_is_reported_once_for_each_request() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("example.txt"), "evidence\n").unwrap();
    let provider = Arc::new(MockProvider::new(
        "mock",
        MockScript::new()
            .step(MockStep::tool("read_file", json!({"path":"example.txt"})))
            .step(MockStep::text("Finished.").in_chunks(4)),
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let (choices, _receiver) = mpsc::channel(1);
    let mut progress = Vec::new();
    agent
        .turn_observed_with_progress(
            "Read",
            |_| {},
            |_| {},
            |event| progress.push(event),
            (choices, None),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        progress,
        [
            TurnProgress::ResponseStarted { step: 1 },
            TurnProgress::ResponseStarted { step: 2 },
        ]
    );
}

#[tokio::test]
async fn a_reply_without_fragments_does_not_invent_progress() {
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps("mock", vec![MockStep::text("")]));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let (choices, _receiver) = mpsc::channel(1);
    let mut progress = Vec::new();
    agent
        .turn_observed_with_progress(
            "Respond",
            |_| {},
            |_| {},
            |event| progress.push(event),
            (choices, None),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(progress.is_empty());
}

#[tokio::test]
async fn observed_tool_text_is_redacted_before_delivery() {
    let temp = tempfile::tempdir().unwrap();
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    fs::write(temp.path().join("example.txt"), format!("{fake_key}\n")).unwrap();
    let provider = Arc::new(MockProvider::new(
        "mock",
        MockScript::new()
            .step(MockStep::tool("read_file", json!({"path":"example.txt"})))
            .step(MockStep::text("Finished.")),
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let mut output_text = None;
    agent
        .turn_asking_observed_with_cancel(
            "Read the file",
            |_| {},
            |event| {
                if let TurnObservation::ToolFinished { output, .. } = event {
                    output_text = Some(output.text());
                }
            },
            false,
            |_| Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let text = output_text.unwrap();
    assert!(!text.contains(&fake_key));
    assert!(text.contains("[REDACTED:"));
}

#[tokio::test]
async fn cancelled_before_start_has_no_observations_or_requests() {
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Should not run.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut count = 0;
    let result = agent
        .turn_asking_observed_with_cancel(
            "Inspect",
            |_| {},
            |_| count += 1,
            false,
            |_| Answer::Unavailable,
            cancel,
        )
        .await;
    assert!(result.is_err());
    assert_eq!(count, 0);
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test]
async fn observed_user_message_is_the_redacted_message_sent_to_the_model() {
    let temp = tempfile::tempdir().unwrap();
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Finished.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let mut observed = None;
    agent
        .turn_asking_observed_with_cancel(
            &format!("Inspect {fake_key}"),
            |_| {},
            |event| {
                if let TurnObservation::UserMessage(message) = event {
                    observed = Some(message.text());
                }
            },
            false,
            |_| Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let text = observed.unwrap();
    assert!(!text.contains(&fake_key));
    assert!(text.contains("[REDACTED:"));
    let requests = provider.requests();
    assert_eq!(requests[0].messages[0].text(), text);
}
