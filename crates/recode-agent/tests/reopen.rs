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
                &Message::tool_results(vec![started("h1", "bg1"), started("h2", "bg2")]),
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

/// A turn that failed told the person why when it did. What they write next goes on, and the model learns what is
/// known of each call: the journal of the turn that made it says so, also when a later turn came to nothing.
#[tokio::test]
async fn a_turn_that_failed_opens_again_and_every_call_says_what_is_known_of_it() {
    for comes_later in [false, true] {
        let place = place();
        let take = {
            let store = Store::open(&place.db).unwrap();
            let (take, run) = start(&store, &place.project);
            let calls = [
                ("done", "write_file"),
                ("bad", "execute_command"),
                ("read", "read_file"),
                ("cut", "mcp__local__send"),
                ("never", "write_file"),
            ];
            asked(&store, &run, &calls);
            let ended = [
                ("done", "write_file", false),
                ("bad", "execute_command", true),
            ];
            for (id, tool, is_error) in ended {
                intent(&store, &run, id, tool, Effect::NonIdempotentEffect);
                let result = ToolResult {
                    is_error,
                    ..ToolResult::default()
                };
                store.tool_result(&run, id, &result).unwrap();
            }
            intent(&store, &run, "read", "read_file", Effect::ReadOnly);
            let effect = Effect::NonIdempotentEffect;
            intent(&store, &run, "cut", "mcp__local__send", effect);
            let failed = RunOutcome::Failed {
                code: "session_error".into(),
                message: "x".into(),
            };
            store.end_run(&run, &failed).unwrap();
            if comes_later {
                store.start_run(&take, &RunId::new()).unwrap();
            }
            take
        };
        let store = Arc::new(Store::open(&place.db).unwrap());
        let root = place.project.clone();
        recode_agent::check_reopen(&store, &root, take.as_str()).unwrap();
        let (mut resumed, provider) = agent(&place.project, "Going on.");
        resumed
            .attach_store(store.clone(), Some(take.to_string()))
            .await
            .unwrap();
        // The person is told what may have happened, by the names of the tools.
        let notice = resumed.take_reopened_notice().unwrap();
        assert!(notice.contains("mcp__local__send"), "{notice}");
        assert!(
            !notice.contains("read_file") && !notice.contains("write_file"),
            "{notice}"
        );
        if !comes_later {
            assert!(!notice.contains("Recodeing stopped"), "{notice}");
        }
        resumed.turn("Go on", |_| {}).await.unwrap();
        let request = &provider.requests()[0].messages;
        assert_eq!(request.len(), 4, "{request:?}");
        assert_eq!(request[3].text(), "Go on");
        let results = results(&request[2]);
        assert!(results.iter().all(|(_, is_error, _)| *is_error));
        for ((id, _, text), (wanted, says)) in results.iter().zip([
            ("done", "Its effect has happened"),
            ("bad", "finished with an error"),
            ("read", "It only reads"),
            ("cut", "Its outcome is unknown"),
            ("never", "changed nothing"),
        ]) {
            assert_eq!(id, wanted);
            assert!(text.contains(says), "{id}: {text}");
            if !comes_later {
                assert!(!text.contains("Recodeing stopped"), "{id}: {text}");
            }
        }
        // The journal still says that nobody knows, and that holds nothing up any more.
        assert_eq!(store.open_tool_calls(Some(&take)).unwrap().len(), 2);
        store.compaction_snapshot(&take).unwrap();
        drop(resumed);
        let (mut again, _) = agent(&place.project, "unused");
        again
            .attach_store(store.clone(), Some(take.to_string()))
            .await
            .unwrap();
        assert_eq!(again.take_reopened_notice(), None);
    }
}

/// A provider refuses a conversation with a call whose answer does not follow at once, and nothing can be put in
/// between what is saved. Up to 1.37.0 a helper's note could come after such a call.
#[tokio::test]
async fn a_conversation_that_cannot_be_made_whole_says_what_helps() {
    let place = place();
    let store = Arc::new(Store::open(&place.db).unwrap());
    let (take, run) = start(&store, &place.project);
    asked(&store, &run, &[("c1", "execute_command")]);
    let note = Message::user("Background helper bg1 (explorer) was stopped.")
        .with_kind(MessageKind::HelperReport);
    store.append_message(&take, &note).unwrap();
    let failed = RunOutcome::Failed {
        code: "session_error".into(),
        message: "x".into(),
    };
    store.end_run(&run, &failed).unwrap();

    let refused = recode_agent::check_reopen(&store, &place.project, take.as_str()).unwrap_err();
    assert_eq!(
        recode_core::Coded::code(&refused),
        "session_unfinished",
        "{refused}"
    );
    assert!(refused.to_string().contains("earlier point"), "{refused}");
    let (mut resumed, _) = agent(&place.project, "unused");
    let refused = resumed
        .attach_store(store.clone(), Some(take.to_string()))
        .await;
    assert!(
        matches!(refused, Err(AgentError::Session(_))),
        "{refused:?}"
    );
    assert_eq!(store.messages(&take).unwrap().len(), 3);
}
