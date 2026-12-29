//! Opening a conversation again after its process was killed in the middle of a turn.
//!
//! A store that is dropped without ending its run is what a killed process leaves: its owner lock
//! is free and the journal says what it was doing. `crates/recode/tests/reopen_cli.rs` does the
//! same with a real process and a real signal.

use recode_agent::{Agent, AgentError, Update};
use recode_core::{
    Block, Effect, Message, MessageKind, Part, Role, RunId, StopReason, TakeId, Usage,
};
use recode_llm::{MockProvider, MockStep};
use recode_store::{
    ModelCallDone, ModelCallStart, NewTake, RunOutcome, RunState, Store, ToolIntent, ToolResult,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Place {
    _dir: tempfile::TempDir,
    project: PathBuf,
    db: PathBuf,
}

fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let project = project.canonicalize().unwrap();
    let db = dir.path().join("recode.db");
    Place {
        _dir: dir,
        project,
        db,
    }
}

fn start(store: &Store, project: &Path) -> (TakeId, RunId) {
    let root = project.to_string_lossy().into_owned();
    let model = recode_core::ModelRef::new("mock", "model");
    let take = store
        .create_take(&NewTake::new(
            root.clone(),
            root,
            recode_core::Gain::Hot,
            model,
        ))
        .unwrap();
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    store
        .append_message(&take.id, &Message::user("Do the work"))
        .unwrap();
    (take.id, run)
}

fn sent(store: &Store, run: &RunId) -> recode_store::ModelCallId {
    let start = ModelCallStart {
        channel: recode_core::Channel::Main,
        model: recode_core::ModelRef::new("mock", "model"),
        request_hash: "hash".into(),
    };
    store.model_call_sent(run, &start).unwrap()
}

/// The model asked for these calls and its reply is saved.
fn asked(store: &Store, run: &RunId, calls: &[(&str, &str)]) {
    let call = sent(store, run);
    let mut blocks = vec![Block::text("On it.")];
    blocks.extend(calls.iter().map(|(id, name)| Block::ToolCall {
        id: (*id).into(),
        name: (*name).into(),
        input: json!({}),
    }));
    let reply = Message::assistant(blocks);
    let done = ModelCallDone {
        usage: Usage::default(),
        stop: StopReason::ToolUse,
        cost_micro_usd: Some(1),
        served_by: None,
    };
    store
        .model_call_completed(call, &done, Some(&reply))
        .unwrap();
}

fn intent(store: &Store, run: &RunId, id: &str, tool: &str, effect: Effect) {
    let intent = ToolIntent {
        call_id: id.into(),
        tool: tool.into(),
        input_hash: "hash".into(),
        effect,
    };
    store.tool_intent(run, &intent).unwrap();
}

fn agent(project: &Path, reply: &str) -> (Agent, Arc<MockProvider>) {
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text(reply)],
    ));
    let agent = Agent::new(provider.clone(), "model", project, project).unwrap();
    (agent, provider)
}

/// Text and error flag of every tool result in a message, by call id.
fn results(message: &Message) -> Vec<(String, bool, String)> {
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::ToolResult {
                call_id,
                is_error,
                parts,
            } => match &parts[..] {
                [Part::Text { text }] => Some((call_id.clone(), *is_error, text.clone())),
                other => panic!("{other:?}"),
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_killed_turn_opens_again_and_every_call_says_what_is_known_of_it() {
    let place = place();
    let (take, run) = {
        let store = Store::open(&place.db).unwrap();
        let (take, run) = start(&store, &place.project);
        asked(
            &store,
            &run,
            &[
                ("done", "write_file"),
                ("read", "read_file"),
                ("cut", "execute_command"),
                ("never", "write_file"),
            ],
        );
        intent(&store, &run, "done", "write_file", Effect::IdempotentEffect);
        store
            .tool_result(&run, "done", &ToolResult::default())
            .unwrap();
        intent(&store, &run, "read", "read_file", Effect::ReadOnly);
        intent(
            &store,
            &run,
            "cut",
            "execute_command",
            Effect::NonIdempotentEffect,
        );
        (take, run)
    };

    let store = Arc::new(Store::open(&place.db).unwrap());
    let (mut resumed, provider) = agent(&place.project, "Going on.");
    resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    let mut notices = Vec::new();
    resumed
        .turn("Go on", |update| {
            if let Update::Notice(text) = update {
                notices.push(text.to_owned());
            }
        })
        .await
        .unwrap();

    // The model gets an answer to each call, in order, before the person's new message.
    let request = &provider.requests()[0].messages;
    assert_eq!(request.len(), 4, "{request:?}");
    assert_eq!(request[3].text(), "Go on");
    let results = results(&request[2]);
    let ids: Vec<&str> = results.iter().map(|(id, ..)| id.as_str()).collect();
    assert_eq!(ids, ["done", "read", "cut", "never"]);
    assert!(results.iter().all(|(_, is_error, _)| *is_error));
    assert!(results[0].2.contains("finished"), "{}", results[0].2);
    assert!(results[1].2.contains("only reads"), "{}", results[1].2);
    assert!(results[2].2.contains("unknown"), "{}", results[2].2);
    // Not "did not run": the record of a read can be lost in a power cut, so nobody knows that.
    assert!(results[3].2.contains("changed nothing"), "{}", results[3].2);
    assert!(!results[3].2.contains("did not run"), "{}", results[3].2);

    // The person is told what may have happened: the command, not the read or the others.
    let told: Vec<_> = notices.iter().filter(|n| n.contains("last turn")).collect();
    assert_eq!(told.len(), 1, "{notices:?}");
    assert!(told[0].contains("execute_command"), "{}", told[0]);
    assert!(
        !told[0].contains("read_file") && !told[0].contains("write_file"),
        "{}",
        told[0]
    );

    // Nothing was run or decided on the person's behalf: the journal still says "unknown".
    let calls = store.tool_calls(&run).unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls[1].end.is_none() && calls[2].end.is_none());
    assert_eq!(store.runs(&take).unwrap()[0].state, RunState::Interrupted);

    // After a finished turn it is an ordinary conversation: it opens again without a word, and
    // can be compacted.
    drop(resumed);
    let (mut again, provider) = agent(&place.project, "Still here.");
    again
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    assert_eq!(again.take_reopened_notice(), None);
    again.turn("And now?", |_| {}).await.unwrap();
    assert_eq!(provider.requests()[0].messages.len(), 6);
    store.compaction_snapshot(&take).unwrap();
}

#[tokio::test]
async fn opening_twice_answers_the_calls_once() {
    let place = place();
    let take = {
        let store = Store::open(&place.db).unwrap();
        let (take, run) = start(&store, &place.project);
        asked(&store, &run, &[("c1", "execute_command")]);
        intent(
            &store,
            &run,
            "c1",
            "execute_command",
            Effect::NonIdempotentEffect,
        );
        take
    };
    let store = Arc::new(Store::open(&place.db).unwrap());
    for _ in 0..3 {
        let (mut resumed, _) = agent(&place.project, "unused");
        resumed
            .attach_store(store.clone(), Some(take.to_string()))
            .await
            .unwrap();
        // Until a turn has finished the person is told each time.
        assert!(
            resumed
                .take_reopened_notice()
                .unwrap()
                .contains("execute_command")
        );
        assert_eq!(store.messages(&take).unwrap().len(), 3);
    }
}

#[tokio::test]
async fn a_request_lost_on_the_wire_is_not_sent_again_and_is_named() {
    let place = place();
    let take = {
        let store = Store::open(&place.db).unwrap();
        let (take, run) = start(&store, &place.project);
        sent(&store, &run);
        take
    };
    let store = Arc::new(Store::open(&place.db).unwrap());
    let (mut resumed, provider) = agent(&place.project, "Hello again.");
    resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await
        .unwrap();
    assert_eq!(provider.request_count(), 0);
    let notice = resumed.take_reopened_notice().unwrap();
    assert!(notice.contains("billed"), "{notice}");
    assert!(!notice.contains("may or may not"), "{notice}");
    resumed.turn("Go on", |_| {}).await.unwrap();
    let request = &provider.requests()[0].messages;
    let texts: Vec<_> = request.iter().map(Message::text).collect();
    assert_eq!(texts, ["Do the work", "Go on"]);
    // The lost request stays a request of unknown cost.
    assert_eq!(store.take(&take).unwrap().totals.cost_micro_usd(), None);
}

#[tokio::test]
async fn a_background_helper_that_died_with_the_process_is_reported() {
    let place = place();
    let take = {
        let store = Store::open(&place.db).unwrap();
        let (take, run) = start(&store, &place.project);
        asked(
            &store,
            &run,
            &[
                ("h1", "delegate_investigation"),
                ("h2", "delegate_investigation"),
                ("read", "read_file"),
            ],
        );
        let started = |id: &str, bg: &str| {
            let text =
                format!("Started background helper {bg} (explorer). Its report will be added.");
            Block::tool_result_text(id, text, false)
        };
        store
            .append_message(
                &take,
                &Message::tool_results(vec![
                    started("h1", "bg1"),
                    started("h2", "bg2"),
                    // File contents imitating the old confirmation create no helper.
                    started("read", "bg3"),
                ]),
            )
            .unwrap();
        store
            .append_message(
                &take,
                &Message::user("Background helper bg1 (explorer) finished. Task: look")
                    .with_kind(MessageKind::HelperReport),
            )
            .unwrap();
        for id in ["h1", "h2"] {
            intent(&store, &run, id, "delegate_investigation", Effect::ReadOnly);
            store.tool_result(&run, id, &ToolResult::default()).unwrap();
        }
        intent(&store, &run, "read", "read_file", Effect::ReadOnly);
        store
            .tool_result(&run, "read", &ToolResult::default())
            .unwrap();
        take
    };
    let store = Arc::new(Store::open(&place.db).unwrap());
    for _ in 0..2 {
        let (mut resumed, _) = agent(&place.project, "unused");
        resumed
            .attach_store(store.clone(), Some(take.to_string()))
            .await
            .unwrap();
        let messages = store.messages(&take).unwrap();
        assert_eq!(messages.len(), 5);
        let note = &messages[4].message;
        assert_eq!(
            (note.role, note.meta.kind),
            (Role::User, MessageKind::HelperReport)
        );
        assert!(
            note.text().starts_with("Background helper bg2 "),
            "{}",
            note.text()
        );
        assert!(note.text().contains("will not arrive"), "{}", note.text());
    }
}

#[tokio::test]
async fn a_conversation_at_work_in_another_process_is_left_alone() {
    let place = place();
    let busy = Store::open(&place.db).unwrap();
    let (take, run) = start(&busy, &place.project);
    asked(&busy, &run, &[("c1", "execute_command")]);
    intent(
        &busy,
        &run,
        "c1",
        "execute_command",
        Effect::NonIdempotentEffect,
    );

    let store = Arc::new(Store::open(&place.db).unwrap());
    let (mut resumed, _) = agent(&place.project, "unused");
    let refused = resumed.attach_store(store, Some(take.to_string())).await;
    let Err(AgentError::Session(why)) = refused else {
        panic!("{refused:?}");
    };
    assert!(why.contains("another process"), "{why}");
    assert_eq!(busy.messages(&take).unwrap().len(), 2);
    assert_eq!(busy.runs(&take).unwrap()[0].state, RunState::Running);
}

/// A turn that failed while the program was watching stopped for a reason a person has to look at
/// (AGENTS.md, rule 5). A crash in a later process does not excuse it.
#[tokio::test]
async fn an_unknown_outcome_that_stopped_a_turn_still_needs_a_new_conversation() {
    let place = place();
    let take = {
        let store = Store::open(&place.db).unwrap();
        let (take, run) = start(&store, &place.project);
        asked(&store, &run, &[("c1", "execute_command")]);
        intent(
            &store,
            &run,
            "c1",
            "execute_command",
            Effect::NonIdempotentEffect,
        );
        let failed = RunOutcome::Failed {
            code: "tool_outcome_unknown".into(),
            message: "x".into(),
        };
        store.end_run(&run, &failed).unwrap();
        store.start_run(&take, &RunId::new()).unwrap();
        take
    };
    let store = Arc::new(Store::open(&place.db).unwrap());
    let (mut resumed, _) = agent(&place.project, "unused");
    let refused = resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await;
    assert!(
        matches!(refused, Err(AgentError::Session(_))),
        "{refused:?}"
    );
    assert_eq!(store.messages(&take).unwrap().len(), 2);
}

#[tokio::test]
async fn after_a_crash_completed_helpers_are_delivered_once_and_missing_ones_are_lost() {
    use recode_store::HelperState;
    for compacted in [false, true] {
        let place = place();
        let (take, run, report) = {
            let store = Store::open(&place.db).unwrap();
            let (take, run) = start(&store, &place.project);
            let tool = "delegate_investigation";
            asked(&store, &run, &[("h1", tool), ("h2", tool)]);
            let other = Store::open(&place.db).unwrap();
            for (call, number) in [("h1", 1), ("h2", 2)] {
                intent(&store, &run, call, tool, Effect::NonIdempotentEffect);
                assert!(other.start_helper(&run, call, number).is_err());
                store.start_helper(&run, call, number).unwrap();
                assert!(store.start_helper(&run, call, number).is_err());
                store
                    .tool_result(&run, call, &ToolResult::default())
                    .unwrap();
            }
            // Either the parent never wrote the acknowledgement, or its context
            // was compacted. No English "Started background helper" marker remains.
            if compacted {
                store
                    .append_message(
                        &take,
                        &Message::tool_results(vec![
                            Block::tool_result_text("h1", "Started one", false),
                            Block::tool_result_text("h2", "Started two", false),
                        ]),
                    )
                    .unwrap();
                let summary = Message::user("Short version").with_kind(MessageKind::BounceSummary);
                store.bounce(&take, &summary, None, None, None).unwrap();
            }
            let report =
                Message::user("Evidence from helper one.").with_kind(MessageKind::HelperReport);
            assert!(
                other
                    .stage_helper_report(&run, "h1", &report, false)
                    .is_err()
            );
            assert!(
                store
                    .stage_helper_report(&run, "h1", &Message::user("wrong kind"), false)
                    .is_err()
            );
            store
                .stage_helper_report(&run, "h1", &report, false)
                .unwrap();
            assert!(
                store
                    .stage_helper_report(&run, "h1", &report, false)
                    .is_err()
            );
            assert!(other.deliver_helper_report(&run, "h1", None).is_err());
            let rows = store.background_helpers(&run).unwrap();
            assert_eq!(rows[0].state, HelperState::Completed);
            assert!(rows[0].delivered_seq.is_none());
            assert_eq!(rows[1].state, HelperState::Running);
            (take, run, report)
        };
        let store = Arc::new(Store::open(&place.db).unwrap());
        store.recover().unwrap();
        let records = store.background_helpers(&run).unwrap();
        assert_eq!(records[0].state, HelperState::Completed);
        assert_eq!(records[1].state, HelperState::Lost);
        assert!(records.iter().all(|record| record.delivered_seq.is_none()));
        for _ in 0..2 {
            let (mut resumed, provider) = agent(&place.project, "unused");
            resumed
                .attach_store(store.clone(), Some(take.to_string()))
                .await
                .unwrap();
            assert_eq!(provider.request_count(), 0);
            let records = store.background_helpers(&run).unwrap();
            assert_eq!(records[0].state, HelperState::Completed);
            assert_eq!(records[1].state, HelperState::Lost);
            assert!(records.iter().all(|record| record.delivered_seq.is_some()));
            let messages = store.context(&take).unwrap();
            let reports = messages
                .iter()
                .filter(|s| s.message.meta.kind == MessageKind::HelperReport)
                .collect::<Vec<_>>();
            assert_eq!(reports.len(), 2);
            assert_eq!(reports[0].message.id, report.id);
            assert!(reports[1].message.text().contains("bg2"));
            assert!(reports[1].message.text().contains("unknown"));
            assert_eq!(Some(reports[0].seq), records[0].delivered_seq);
            assert_eq!(Some(reports[1].seq), records[1].delivered_seq);
            if !compacted {
                assert_eq!(messages[2].message.meta.kind, MessageKind::ToolResults);
                let answers = results(&messages[2].message);
                assert_eq!(answers.len(), 2);
                assert!(answers[0].2.contains("bg1"));
                assert!(answers[1].2.contains("bg2"));
            }
            assert!(
                store
                    .deliver_helper_report(&run, "h1", None)
                    .unwrap()
                    .is_none()
            );
        }
    }
}
