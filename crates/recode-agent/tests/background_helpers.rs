//! Helpers started with `background: true`: they run while the parent keeps working, and every
//! report is delivered before the turn ends.

mod background_fixture;

use background_fixture::*;

#[tokio::test]
async fn a_background_helper_returns_at_once_and_the_parent_keeps_working() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::tool("read_file", json!({"path": "public.txt"})),
            MockStep::text("Done."),
            MockStep::text("Done, with the report."),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let mut seen = Vec::new();
    let mut helper_answers_before_read = None;
    agent
        .turn("Look around", |update| {
            if let Update::ToolResult(output) = update {
                if seen.len() == 1 {
                    // The parent's own tool ran; only now may the helper answer.
                    helper_answers_before_read = Some(fx.helper.requests().len());
                    fx.release(1);
                }
                seen.push(Seen {
                    is_error: output.is_error,
                    text: output.text(),
                    data: output.data.clone(),
                });
            }
        })
        .await
        .unwrap();
    assert!(!seen[0].is_error, "{}", seen[0].text);
    assert!(
        seen[0]
            .text
            .starts_with("Started background helper bg1 (code)."),
        "{}",
        seen[0].text
    );
    assert_eq!(seen[0].data["background_id"], "bg1");
    assert_eq!(seen[0].data["helper_kind"], "code");
    assert!(
        seen[1].text.contains("visible evidence"),
        "{}",
        seen[1].text
    );
    assert_eq!(helper_answers_before_read, Some(0));
    assert!(fx.parent.requests().len() >= 3);
    assert!(
        fx.parent.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "delegate_investigation"
                && tool.input_schema["properties"]["background"]["type"] == "boolean")
    );
}

#[tokio::test]
async fn background_is_refused_until_it_is_enabled() {
    let (fx, mut agent) = fixture(
        script(vec![start("Find public.txt"), MockStep::text("ok")]),
        vec![MockStep::text("unused")],
        budget(12),
    );
    let mut seen = Vec::new();
    agent
        .turn("Look around", |update| {
            if let Update::ToolResult(output) = update {
                seen.push((output.is_error, output.text()));
            }
        })
        .await
        .unwrap();
    assert!(seen[0].0);
    assert!(
        seen[0].1.contains("invalid helper request; no helper ran"),
        "{}",
        seen[0].1
    );
    assert!(
        !fx.parent.requests()[0]
            .tools
            .iter()
            .any(|tool| tool.input_schema["properties"]["background"].is_object())
    );
    fx.release(1);
    assert!(fx.helper.requests().is_empty());
    assert!(fx.root.join("public.txt").exists());
}

#[tokio::test]
async fn background_is_refused_under_a_spend_ceiling() {
    for (tool, input) in [
        (
            "delegate_investigation",
            json!({"kind": "code", "task": "Find public.txt", "background": true}),
        ),
        (
            "delegate_edit",
            json!({"task": "Update public.txt", "background": true}),
        ),
    ] {
        let ceiling = Arc::new(
            RunBudget::new(RunLimits {
                max_requests: 10,
                output_per_request: 100,
                max_requested_output: None,
            })
            .unwrap()
            .with_spend_limit(Some(10_000))
            .unwrap(),
        );
        let (fx, mut agent) = fixture(
            priced(vec![
                costs_200(MockStep::tool(tool, input)),
                costs_200(MockStep::text("ok")),
            ]),
            vec![MockStep::text("unused")],
            ceiling,
        );
        agent.enable_background_helpers();
        let mut seen = Vec::new();
        let result: Result<_, AgentError> = agent
            .turn("Use a helper", |update| {
                if let Update::ToolResult(output) = update {
                    seen.push((output.is_error, output.text(), output.data.clone()));
                }
            })
            .await;
        result.unwrap();
        assert!(seen[0].0, "{tool}");
        assert_eq!(seen[0].2["code"], "background_unmetered", "{tool}");
        assert!(
            seen[0].1.contains(
                "background helpers are not available when this take has a spend ceiling"
            ),
            "{}",
            seen[0].1
        );
        fx.release(1);
        assert!(fx.helper.requests().is_empty(), "{tool}");
    }
}

#[tokio::test]
async fn a_parent_that_finishes_early_waits_for_the_report() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::text("Done."),
            MockStep::text("Done, with the report."),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let mut notices = Vec::new();
    let mut shown = Vec::new();
    let mut observed = 0;
    agent
        .turn_asking_observed_with_cancel(
            "Look around",
            |update| match update {
                Update::Notice(text) => {
                    if text.starts_with("waiting for background helper") {
                        fx.release(1);
                    }
                    notices.push(text.to_string());
                }
                Update::HelperReport { id, tool, output } => {
                    shown.push((id.to_string(), tool.to_string(), output.text()));
                }
                _ => {}
            },
            |observation| {
                if let TurnObservation::HelperReport(message) = observation {
                    assert_eq!(message.meta.kind, MessageKind::HelperReport);
                    observed += 1;
                }
            },
            false,
            |_| recode_core::Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        notices.contains(&"waiting for background helper bg1".to_string()),
        "{notices:?}"
    );
    let requests = fx.parent.requests();
    assert_eq!(requests.len(), 3);
    let delivered = reports(&requests[2]);
    assert_eq!(delivered.len(), 1);
    let text = delivered[0].text();
    assert!(
        text.starts_with("Background helper bg1 (code) finished. Task: Find public.txt"),
        "{text}"
    );
    assert!(text.contains("Evidence: public.txt is present."), "{text}");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].0, "bg1");
    assert_eq!(shown[0].1, "delegate_investigation");
    assert!(shown[0].2.contains("Evidence: public.txt is present."));
    assert_eq!(observed, 1);
}

#[tokio::test]
async fn a_report_finished_mid_reply_waits_for_the_tool_results() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::tool("read_file", json!({"path": "public.txt"})),
            MockStep::text("Done, with the report."),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    // The helper finishes while the parent's second reply, which calls read_file, is in flight.
    fx.finish_a_helper_during_parent_request(1);
    agent.turn("Look around", |_| {}).await.unwrap();
    let requests = fx.parent.requests();
    assert_eq!(requests.len(), 3);
    let messages = &requests[2].messages;
    let at = messages
        .iter()
        .position(|message| message.meta.kind == MessageKind::HelperReport)
        .expect("the report reached the parent's next request");
    assert_eq!(messages[at - 1].meta.kind, MessageKind::ToolResults);
    for (index, message) in messages.iter().enumerate() {
        if !message.tool_calls().is_empty() {
            assert_eq!(
                messages[index + 1].meta.kind,
                MessageKind::ToolResults,
                "a reply's tool results must follow it directly"
            );
        }
    }
}

#[tokio::test]
async fn a_helper_that_fails_stops_the_turn_as_a_blocking_one_does() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::text("Done."),
            MockStep::text("unused"),
        ]),
        vec![MockStep::fail_with(&LlmError::InvalidRequest {
            status: 400,
            message: "rejected".into(),
        })],
        budget(12),
    );
    agent.enable_background_helpers();
    fx.release(1);
    let error = agent.turn("Look around", |_| {}).await.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("background helper bg1"), "{text}");
    assert!(text.contains("no work was retried"), "{text}");
    assert_eq!(fx.parent.requests().len(), 2);
}

#[tokio::test]
async fn a_failed_helper_keeps_its_error_and_leaves_a_saved_note() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::text("Done."),
            MockStep::text("unused"),
        ]),
        vec![MockStep::fail_with(&LlmError::InvalidRequest {
            status: 400,
            message: "rejected".into(),
        })],
        budget(12),
    );
    let (store, take) = attach(&mut agent).await;
    agent.enable_background_helpers();
    fx.release(1);
    let error = agent.turn("Look around", |_| {}).await.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("background helper bg1 (code)"), "{text}");
    assert!(text.contains("invalid_request"), "{text}");
    let notes = saved_reports(&store, &take);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("Background helper bg1 (code) failed"),
        "{notes:?}"
    );
    assert!(notes[0].contains("invalid_request"), "{notes:?}");
    assert!(notes[0].contains("Its report will not arrive"), "{notes:?}");
}

#[tokio::test]
async fn a_background_edit_proposal_compares_with_the_changed_source() {
    let (fx, mut agent) = fixture(
        script(vec![
            MockStep::tool(
                "delegate_edit",
                json!({"task": "Update public.txt", "background": true}),
            ),
            MockStep::text("Done."),
            MockStep::text("Done, with the proposal."),
        ]),
        vec![
            MockStep::tool("read_file", json!({"path": "public.txt"})).tool_call(
                "write_file",
                json!({"path": "public.txt", "content": "helper change\n"}),
            ),
            MockStep::text("Proposal ready."),
        ],
        budget(12),
    );
    agent.enable_background_helpers();
    let root = fx.root.clone();
    let mut kinds = Vec::new();
    let mut shown = Vec::new();
    agent
        .turn_asking_observed_with_cancel(
            "Propose",
            |update| match update {
                // The main agent's side changes the file after the helper's copy was taken.
                Update::ToolResult(output) if output.data.get("background_id").is_some() => {
                    kinds.push(output.data["helper_kind"].clone());
                    fs::write(root.join("public.txt"), "user change\n").unwrap();
                }
                Update::Notice(text) if text.starts_with("waiting for background helper") => {
                    fx.release(2);
                }
                Update::HelperReport { tool, output, .. } => {
                    shown.push((tool.to_string(), output.is_error, output.text()));
                }
                _ => {}
            },
            |_| {},
            false,
            |_| recode_core::Answer::Unavailable,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(kinds, vec![json!("edit")]);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let (tool, is_error, text) = &shown[0];
    assert_eq!(tool, "delegate_edit");
    assert!(!is_error, "{text}");
    let proposal: Value = serde_json::from_str(text).unwrap();
    assert_eq!(proposal["format"], "recode-edit-proposal@v5");
    assert_eq!(proposal["changed_paths"], json!(["public.txt"]));
    assert_eq!(
        proposal["source_check"]["comparisons"][0]["content_comparison"],
        "different"
    );
    assert_eq!(
        fs::read_to_string(fx.root.join("public.txt")).unwrap(),
        "user change\n"
    );
    let requests = fx.parent.requests();
    assert_eq!(requests.len(), 3);
    let delivered = reports(&requests[2]);
    assert_eq!(delivered.len(), 1);
    assert!(delivered[0].text().contains("recode-edit-proposal@v5"));
}
