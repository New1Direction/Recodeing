//! Branches: takes of their own that begin with a part of another one's history, in another folder.

use crate::common::*;
use recode_core::{
    Block, Channel, Coded, Gain, Message, MessageKind, Role, RunId, StopReason, TakeId, Usage,
};
use recode_store::{
    IndexText, ModelCallDone, ModelCallStart, NewTake, Store, StoredMessage, Take, TakeKind,
    TakeState, Totals,
};
use rusqlite::{Connection, params};
use std::path::Path;

const COPY: &str = "/data/branches/bg_1/1/app";

fn branch(store: &Store, source: &Take, upto: Option<&StoredMessage>) -> Take {
    let upto = upto.map(|stored| &stored.message.id);
    store
        .branch_take(&source.id, upto, COPY, Some("Try it with a queue"), "fork")
        .unwrap()
}

/// The rows of `take` as another program reads them: every column but the take's own id.
fn rows(path: &Path, take: &TakeId, upto: u64) -> Vec<(u64, String, String, String, u64, Vec<u8>)> {
    let conn = Connection::open(path).unwrap();
    let mut rows = conn
        .prepare(
            "SELECT seq, id, role, kind, created_ms, CAST(body AS BLOB) FROM messages \
             WHERE take_id = ?1 AND seq <= ?2 ORDER BY seq",
        )
        .unwrap();
    rows.query_map(params![take.as_str(), upto], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        ))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn asks(id: &str) -> Message {
    let input = serde_json::json!({"path": "a.txt"});
    Message::assistant(vec![Block::ToolCall {
        id: id.into(),
        name: "read_file".into(),
        input,
    }])
}

#[test]
fn a_branch_begins_with_the_history_up_to_the_cut_and_is_a_take_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = open(&path);
    let source = store
        .create_take(
            &NewTake::new("/w/app/src", "/w/app", Gain::Hot, model())
                .with_title("Original")
                .with_tags(["bug"]),
        )
        .unwrap();
    let stored: Vec<_> = ["one", "zwei – ünï", "three\n\"quoted\"", "four"]
        .map(|text| store.append_message(&source.id, &user(text)).unwrap())
        .into();
    let before = (
        store.take(&source.id).unwrap(),
        rows(&path, &source.id, 100),
    );

    let new = branch(&store, &source, Some(&stored[2]));

    assert_eq!(new.kind, TakeKind::Main);
    assert_eq!(new.parent, None, "what it was made from does not own it");
    assert_eq!((&*new.cwd, &*new.project_root), (COPY, COPY));
    assert_eq!(new.title.as_deref(), Some("Try it with a queue"));
    assert_eq!(new.tags, ["fork"]);
    assert_eq!((new.gain, &new.model), (Gain::Hot, &model()));
    assert_eq!(
        (new.state, new.totals),
        (TakeState::Idle, Totals::default())
    );
    assert_eq!(new.message_count, 4, "three and the note");
    assert_eq!(store.take(&new.id).unwrap(), new);
    assert_eq!(rows(&path, &new.id, 3), rows(&path, &source.id, 3));

    // The one it was made from is as it was, and goes on by itself.
    let after = (
        store.take(&source.id).unwrap(),
        rows(&path, &source.id, 100),
    );
    assert_eq!(after, before);
    assert!(store.children(&source.id).unwrap().is_empty());
    let next = store.append_message(&source.id, &user("five")).unwrap();
    let own = store.append_message(&new.id, &user("another way")).unwrap();
    assert_eq!((next.seq, own.seq), (5, 5));
    assert_eq!(rows(&path, &new.id, 3), before.1[..3]);
}

#[test]
fn a_note_behind_the_history_says_where_the_work_goes_on() {
    let store = memory();
    let source = new_take(&store);
    let one = store.append_message(&source.id, &user("one")).unwrap();
    let new = branch(&store, &source, Some(&one));
    let last = store.last_message(&new.id).unwrap().unwrap().message;
    assert_eq!(
        (last.role, last.meta.kind),
        (Role::System, MessageKind::Harness)
    );
    let text = last.text();
    for part in [COPY, "/w/app", "copy"] {
        assert!(text.contains(part), "{part} is missing in: {text}");
    }
    assert!(last.meta.created_ms > 0);
    // Nobody finds a chat by what is in all branches.
    assert!(store.search("copy", 10).unwrap().is_empty());
}

#[test]
fn a_branch_from_before_the_first_message_has_no_history_and_no_note() {
    let store = memory();
    let source = new_take(&store);
    store.append_message(&source.id, &user("one")).unwrap();
    let new = branch(&store, &source, None);
    assert_eq!(new.message_count, 0);
    assert!(store.messages(&new.id).unwrap().is_empty());
}

#[test]
fn a_branch_keeps_the_bounce_points_and_what_is_found_by_a_search_up_to_the_cut() {
    let store = memory();
    let source = new_take(&store);
    store
        .append_message(&source.id, &user("the quokka is indexed"))
        .unwrap();
    let hidden = IndexText::Custom("the password is [redacted]".into());
    let secret = user("the password is hunter2");
    store
        .append_message_indexed(&source.id, &secret, &hidden)
        .unwrap();
    let bounce = store
        .bounce(&source.id, &summary("so far"), None, Some(900), Some(40))
        .unwrap();
    let four = store.append_message(&source.id, &user("four")).unwrap();
    let later = store
        .append_message(&source.id, &user("a later narwhal"))
        .unwrap();
    store
        .bounce(&source.id, &summary("again"), None, Some(900), Some(40))
        .unwrap();

    let new = branch(&store, &source, Some(&four));
    assert_eq!(store.bounces(&new.id).unwrap(), [bounce]);
    let context = texts(&store.context(&new.id).unwrap());
    assert_eq!(context[..2], ["so far", "four"]);
    assert_eq!(context.len(), 3, "and the note");
    let finds = |words: &str| {
        let found = store.search(words, 10).unwrap();
        found.iter().any(|entry| entry.take.id == new.id)
    };
    assert!(finds("quokka") && finds("redacted"));
    assert!(!finds("hunter2") && !finds("narwhal"));

    let longer = branch(&store, &source, Some(&later));
    assert_eq!(store.bounces(&longer.id).unwrap().len(), 1);
}

#[test]
fn a_ceiling_counts_only_what_the_branch_itself_spends() {
    let store = memory();
    let source = new_take(&store);
    let one = store.append_message(&source.id, &user("one")).unwrap();
    let spend = |take: &TakeId, cost| {
        let run = RunId::new();
        store.start_run(take, &run).unwrap();
        let start = ModelCallStart {
            channel: Channel::Main,
            model: model(),
            request_hash: "hash".into(),
        };
        let call = store.model_call_sent(&run, &start).unwrap();
        let done = ModelCallDone {
            usage: Usage::default(),
            stop: StopReason::EndTurn,
            cost_micro_usd: Some(cost),
            served_by: None,
        };
        store.model_call_completed(call, &done, None).unwrap();
    };
    spend(&source.id, 7_000);
    let new = branch(&store, &source, Some(&one));
    assert_eq!(
        store.ceiling_spend(&new.id).unwrap().spent_micro_usd,
        Some(0)
    );
    spend(&new.id, 30);
    assert_eq!(
        store.ceiling_spend(&new.id).unwrap().spent_micro_usd,
        Some(30)
    );
    assert_eq!(
        store.ceiling_spend(&source.id).unwrap().spent_micro_usd,
        Some(7_000)
    );
}

#[test]
fn a_history_that_would_end_between_a_call_and_its_result_is_refused() {
    let store = memory();
    let source = new_take(&store);
    let one = store.append_message(&source.id, &user("one")).unwrap();
    let call = store.append_message(&source.id, &asks("c1")).unwrap();
    // The person wrote something while the call ran.
    let between = user("and mind the tests").with_kind(MessageKind::PunchIn);
    let between = store.append_message(&source.id, &between).unwrap();
    let result = Message::tool_results(vec![Block::tool_result_text("c1", "text", false)]);
    let result = store.append_message(&source.id, &result).unwrap();

    for cut in [&call, &between] {
        let error = store
            .branch_take(&source.id, Some(&cut.message.id), COPY, None, "fork")
            .unwrap_err();
        assert_eq!(error.code(), "bad_take", "{error}");
        let answered = store.is_answered(&source.id, &cut.message.id).unwrap();
        assert!(!answered, "it is told before");
    }
    for cut in [&one, &result] {
        assert!(store.is_answered(&source.id, &cut.message.id).unwrap());
        branch(&store, &source, Some(cut));
    }
    let takes = store.reel(&Default::default(), &recode_store::ReelPage::first(100));
    assert_eq!(takes.unwrap().len(), 3, "a refused one leaves nothing");
}

#[test]
fn a_branch_needs_a_real_take_one_of_its_messages_and_a_whole_path() {
    let store = memory();
    let source = new_take(&store);
    let other = new_take(&store);
    let own = store.append_message(&source.id, &user("one")).unwrap();
    let elsewhere = store.append_message(&other.id, &user("hi")).unwrap();
    let code = |take: &TakeId, upto: Option<&StoredMessage>, folder: &str, tag: &str| {
        let upto = upto.map(|stored| &stored.message.id);
        store
            .branch_take(take, upto, folder, None, tag)
            .unwrap_err()
            .code()
    };
    assert_eq!(code(&TakeId::new(), None, COPY, "fork"), "no_such_take");
    let from_another = code(&source.id, Some(&elsewhere), COPY, "fork");
    assert_eq!(from_another, "no_such_message");
    for folder in ["", "a/b", "../x"] {
        assert_eq!(code(&source.id, Some(&own), folder, "fork"), "bad_take");
    }
    assert_eq!(code(&source.id, Some(&own), COPY, "two words"), "bad_tag");
}
