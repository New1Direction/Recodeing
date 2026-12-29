//! Background helpers on every other way a turn ends: cancel, the request cap, a closed
//! question, a dropped turn or agent, a helper reply holding a secret.

mod background_fixture;

use background_fixture::*;

#[tokio::test]
async fn cancelling_while_waiting_stops_helpers_at_once_and_removes_their_copies() {
    let (fx, mut agent) = fixture(
        script(vec![start("Find public.txt"), MockStep::text("Done.")]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let (store, take) = attach(&mut agent).await;
    let cancel = CancellationToken::new();
    let cancelled_at = Arc::new(std::sync::Mutex::new(None));
    let canceller = {
        let (cancel, roots, cancelled_at) =
            (cancel.clone(), fx.roots.clone(), cancelled_at.clone());
        tokio::spawn(async move {
            // Cancel once the helper is waiting on its model and the parent waits on the helper.
            while roots.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            *cancelled_at.lock().unwrap() = Some(std::time::Instant::now());
            cancel.cancel();
        })
    };
    let error = agent
        .turn_asking_with_cancel(
            "Look around",
            |_| {},
            false,
            |_| recode_core::Answer::Unavailable,
            cancel,
        )
        .await
        .unwrap_err();
    let elapsed = cancelled_at.lock().unwrap().unwrap().elapsed();
    canceller.await.unwrap();
    assert!(error.to_string().contains("interrupted"), "{error}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    let roots = fx.helper_roots();
    assert_eq!(roots.len(), 1);
    assert!(
        !roots[0].exists(),
        "the helper's copy is still at {}",
        roots[0].display()
    );
    let saved = saved_reports(&store, &take);
    assert_eq!(saved.len(), 1, "{saved:?}");
    let run = &store.runs(&take).unwrap()[0].id;
    let records = store.background_helpers(run).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].state, recode_store::HelperState::Stopped);
    assert!(records[0].delivered_seq.is_some());
    assert!(
        saved[0].starts_with(
            "Background helper bg1 (code) was stopped before it finished: the turn was cancelled."
        ),
        "{}",
        saved[0]
    );
    assert_eq!(helper_requests_after_release(&fx).await, 0);
}

#[tokio::test]
async fn reaching_the_request_cap_stops_helpers_with_a_note() {
    // The turn allows 100 requests: start a helper, read 98 times, then finish on the last one.
    let mut steps = vec![start("Find public.txt")];
    steps.extend((0..98).map(|_| MockStep::tool("read_file", json!({"path": "public.txt"}))));
    steps.push(MockStep::text("Done."));
    let (fx, mut agent) = fixture(script(steps), vec![MockStep::text("unused")], budget(200));
    agent.enable_background_helpers();
    let (store, take) = attach(&mut agent).await;
    agent.turn("Look around", |_| {}).await.unwrap();
    assert_eq!(fx.parent.requests().len(), 100);
    let saved = saved_reports(&store, &take);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(
        saved[0].contains("the turn reached its limit of 100 model requests"),
        "{}",
        saved[0]
    );
    assert_eq!(helper_requests_after_release(&fx).await, 0);
}

#[tokio::test]
async fn closing_a_question_waits_for_reports_and_asks_the_model_nothing_more() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::tool(
                "ask_choice",
                json!({"question": "Which part?", "options": ["A", "B"]}),
            ),
            MockStep::text("unused"),
        ]),
        vec![MockStep::text("Evidence: public.txt is present.")],
        budget(12),
    );
    agent.enable_background_helpers();
    let (store, take) = attach(&mut agent).await;
    agent
        .turn_asking(
            "Look around",
            |update| {
                if let Update::Notice(text) = update
                    && text.starts_with("waiting for background helper")
                {
                    fx.release(1);
                }
            },
            true,
            |_| recode_core::Answer::Dismissed,
        )
        .await
        .unwrap();
    assert_eq!(
        fx.parent.requests().len(),
        2,
        "no model call guesses an answer"
    );
    let saved = saved_reports(&store, &take);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(
        saved[0].contains("Evidence: public.txt is present."),
        "{}",
        saved[0]
    );
}

#[tokio::test]
async fn a_dropped_turn_and_agent_leave_no_helper_running() {
    let (fx, mut agent) = fixture(
        script(vec![start("Find public.txt"), MockStep::text("Done.")]),
        vec![MockStep::text("unused")],
        budget(12),
    );
    agent.enable_background_helpers();
    // The turn waits for the held helper until the timeout drops it mid-wait.
    let dropped = tokio::time::timeout(
        Duration::from_millis(300),
        agent.turn("Look around", |_| {}),
    )
    .await;
    assert!(dropped.is_err());
    drop(agent);
    assert_eq!(helper_requests_after_release(&fx).await, 0);
    let roots = fx.helper_roots();
    assert_eq!(roots.len(), 1);
    assert!(
        !roots[0].exists(),
        "the helper's copy is still at {}",
        roots[0].display()
    );
}

#[tokio::test]
async fn helper_ids_start_again_each_turn() {
    let (fx, mut agent) = fixture(
        script(vec![
            start("Find public.txt"),
            MockStep::text("Done."),
            MockStep::text("Done, with the report."),
            start("Find it again"),
            MockStep::text("Done."),
            MockStep::text("Done, with the second report."),
        ]),
        vec![
            MockStep::text("Evidence: public.txt is present."),
            MockStep::text("Evidence again."),
        ],
        budget(20),
    );
    agent.enable_background_helpers();
    let mut ids = Vec::new();
    for prompt in ["Look around", "Look again"] {
        agent
            .turn(prompt, |update| match update {
                Update::Notice(text) if text.starts_with("waiting for background helper") => {
                    fx.release(1);
                }
                Update::HelperReport { id, .. } => ids.push(id.to_string()),
                _ => {}
            })
            .await
            .unwrap();
    }
    assert_eq!(ids, ["bg1", "bg1"]);
}

/// A helper's report is not cleaned again on its way to the front ends; it needs no second pass
/// because a reply holding a secret is never used: the helper is asked again, and stops when it goes
/// on, before any report exists.
#[tokio::test]
async fn a_helper_reply_with_a_secret_stops_without_showing_it() {
    let token = format!("ghp_{}", "a".repeat(36));
    let (fx, mut agent) = fixture(
        script(vec![start("Find the token"), MockStep::text("Done.")]),
        vec![MockStep::text(format!("Evidence: the token is {token}.")); 3],
        budget(12),
    );
    agent.enable_background_helpers();
    let mut shown = Vec::new();
    let result = agent
        .turn_asking_observed_with_cancel(
            "Look around",
            |update| match update {
                Update::Notice(text) if text.starts_with("waiting for background helper") => {
                    fx.release(3);
                }
                Update::HelperReport { output, .. } => shown.push(output.text()),
                _ => {}
            },
            |_| {},
            false,
            |_| recode_core::Answer::Unavailable,
            CancellationToken::new(),
        )
        .await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("did not finish"), "{error}");
    assert!(!error.contains(&token), "{error}");
    assert!(shown.is_empty(), "{shown:?}");
}
