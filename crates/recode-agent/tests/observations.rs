use recode_agent::{Agent, TurnObservation};
use recode_core::{Answer, CancellationToken};
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::json;
use std::fs;
use std::sync::Arc;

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
                TurnObservation::AssistantMessage(message) => {
                    let calls = message.tool_calls();
                    if let Some(call) = calls.first() {
                        events.push(format!("assistant:{}:{}", call.name, call.id));
                    } else {
                        events.push(format!("assistant:{}", message.text()));
                    }
                }
                TurnObservation::ToolFinished { call, output } => events.push(format!(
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
    assert_eq!(events.len(), 3);
    let id = events[0].strip_prefix("assistant:read_file:").unwrap();
    assert!(!id.is_empty());
    assert_eq!(
        events[1],
        format!("tool:read_file:{id}:1: project evidence")
    );
    assert_eq!(events[2], "assistant:Finished.");
}

#[tokio::test]
async fn unchecked_model_response_is_never_observed() {
    let temp = tempfile::tempdir().unwrap();
    // A deliberately artificial credential-shaped fixture.
    let fake_key = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text(fake_key)],
    ));
    let mut agent = Agent::new(provider, "mock", temp.path(), temp.path()).unwrap();
    let mut count = 0;
    let result = agent
        .turn_asking_observed_with_cancel(
            "Say something",
            |_| {},
            |_| count += 1,
            false,
            |_| Answer::Unavailable,
            CancellationToken::new(),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(count, 0);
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
