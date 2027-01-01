use recode_agent::{Agent, TurnObservation, TurnProgress};
use recode_core::{Answer, CancellationToken};
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::json;
use std::collections::VecDeque;
use std::fs;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

#[test]
fn the_existing_turn_future_remains_send_for_send_callbacks() {
    fn assert_send<T: Send>(_: T) {}
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    assert_send(agent.turn("Start", |_| {}));
}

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
                TurnObservation::SteeringMessage(message) => {
                    events.push(format!("steer:{}", message.text()));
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
                TurnObservation::Withdrawn => events.push("withdrawn".into()),
                TurnObservation::TextDelta(_)
                | TurnObservation::ThinkingDelta(_)
                | TurnObservation::ToolCallDraft { .. }
                | TurnObservation::ToolStarted { .. }
                | TurnObservation::Bounced { .. }
                | TurnObservation::HelperReport(_) => {}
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
async fn steering_follows_all_tool_results_and_is_redacted_before_the_next_request() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("a.txt"), "a").unwrap();
    fs::write(temp.path().join("b.txt"), "b").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path":"a.txt"}))
                .tool_call("read_file", json!({"path":"b.txt"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let mut queued = VecDeque::from([format!("Change direction {secret}")]);
    let mut observed = Vec::new();
    let (choices, _receiver) = mpsc::channel(1);
    agent
        .turn_observed_with_steering(
            "Start",
            (
                |_| {},
                |event| match event {
                    TurnObservation::ToolFinished { .. } => observed.push("tool".to_string()),
                    TurnObservation::SteeringMessage(message) => {
                        observed.push(format!("steer:{}", message.text()))
                    }
                    _ => {}
                },
                |_| {},
            ),
            (choices, None),
            || queued.pop_front(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(observed.len(), 3);
    assert_eq!(&observed[..2], ["tool", "tool"]);
    assert!(observed[2].starts_with("steer:Change direction"));
    assert!(!observed[2].contains(&secret));
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let messages = &requests[1].messages;
    let results = &messages[messages.len() - 2];
    assert_eq!(results.meta.kind, recode_core::MessageKind::ToolResults);
    assert_eq!(results.blocks.len(), 2);
    let steer = messages.last().unwrap();
    assert_eq!(steer.meta.kind, recode_core::MessageKind::PunchIn);
    assert!(!steer.text().contains(&secret));
    assert!(steer.text().contains("[REDACTED:"));
}

#[tokio::test]
async fn steering_after_a_final_reply_causes_another_request_in_the_same_turn() {
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("First answer."),
            MockStep::text("Revised answer."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let mut queued = VecDeque::from(["Please revise.".to_string()]);
    let (choices, _receiver) = mpsc::channel(1);
    agent
        .turn_observed_with_steering(
            "Start",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || queued.pop_front(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let messages = &requests[1].messages;
    assert_eq!(messages[messages.len() - 2].text(), "First answer.");
    assert_eq!(messages.last().unwrap().text(), "Please revise.");
}

#[tokio::test]
async fn a_steering_source_keeps_messages_beyond_one_boundary_limit() {
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::text("One."),
            MockStep::text("Two."),
            MockStep::text("Three."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let mut queued: VecDeque<_> = (0..17).map(|n| format!("steering {n}")).collect();
    let (choices, _receiver) = mpsc::channel(1);
    agent
        .turn_observed_with_steering(
            "Start",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || queued.pop_front(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[1]
            .messages
            .iter()
            .filter(|m| m.meta.kind == recode_core::MessageKind::PunchIn)
            .count(),
        16
    );
    assert_eq!(
        requests[2]
            .messages
            .iter()
            .filter(|m| m.meta.kind == recode_core::MessageKind::PunchIn)
            .count(),
        17
    );
    assert!(queued.is_empty());
}

#[tokio::test]
async fn final_request_at_turn_limit_does_not_consume_more_steering() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("a.txt"), "a").unwrap();
    let mut steps: Vec<_> = (0..99)
        .map(|_| MockStep::tool("read_file", json!({"path":"a.txt"})))
        .collect();
    steps.push(MockStep::text("Finished."));
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let mut polls = 0;
    let (choices, _receiver) = mpsc::channel(1);
    agent
        .turn_observed_with_steering(
            "Start",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || {
                polls += 1;
                (polls == 100).then(|| "do not consume".to_string())
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(polls, 99);
    assert_eq!(provider.requests().len(), 100);
}

#[tokio::test]
async fn oversized_steering_stops_before_another_model_request() {
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("First."), MockStep::text("Must not run.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", temp.path(), temp.path()).unwrap();
    let mut queued = Some("x".repeat(recode_agent::MAX_STEERING_BYTES + 1));
    let (choices, _receiver) = mpsc::channel(1);
    let result = agent
        .turn_observed_with_steering(
            "Start",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || queued.take(),
            CancellationToken::new(),
        )
        .await;
    assert!(result.unwrap_err().to_string().contains("byte limit"));
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test]
async fn failed_model_requests_do_not_consume_steering() {
    let temp = tempfile::tempdir().unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::fail(recode_llm::MockError::code(
            "outcome_unknown",
        ))],
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let mut polls = 0;
    let (choices, _receiver) = mpsc::channel(1);
    let result = agent
        .turn_observed_with_steering(
            "Start",
            (|_| {}, |_| {}, |_| {}),
            (choices, None),
            || {
                polls += 1;
                Some("should remain queued".to_string())
            },
            CancellationToken::new(),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(polls, 0);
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
