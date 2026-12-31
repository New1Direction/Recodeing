//! What led to a failure, and what came of it.

use super::context::{added, answers, calls};
use super::*;
use crate::index::Trail;
use crate::trace::Trace;

fn names(events: &[Event]) -> Vec<String> {
    let name = |event: &Event| format!("{:?} {}", event.kind, event.name);
    events.iter().map(name).collect()
}

fn trail(chat: &Chat, index: &Index, event: &Event) -> Trail {
    index.trail(&chat.store, event.id).unwrap().unwrap()
}

#[test]
fn a_failure_leads_back_to_the_words_of_the_person() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let events = all(&index);
    let failed = one(&events, Kind::Tool, "read_file");
    let found = trail(&chat, &index, failed);
    assert_eq!(
        names(&found.led),
        [
            "Request mock/one",
            "Helper review",
            "Tool delegate_task",
            "Request mock/one",
            "Turn ",
            "Message normal",
        ]
    );
    assert_eq!(found.first.unwrap().id, failed.id, "it was seen first");
    assert!(found.later.is_empty(), "what it is a part of is no more");

    // The other way: what the call that failed has inside.
    let outer = one(&events, Kind::Tool, "delegate_task");
    let found = trail(&chat, &index, outer);
    let inside: Vec<_> = found
        .inside
        .iter()
        .map(|link| (link.event.kind, link.is_proven))
        .collect();
    // That a helper gave up because one of its calls failed is only likely.
    assert_eq!(inside, [(Kind::Helper, true), (Kind::Tool, false)]);
    assert_eq!(found.first.unwrap().id, failed.id);
}

#[test]
fn a_change_that_is_told_after_the_next_call_began_came_before_it() {
    let mut chat = chat();
    chat.at(1.0, 0, turn("rn_1")).at(1.1, 0, began());
    chat.at(1.2, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]));
    call(&mut chat, 2.0, "rn_1/a", "edit", End::Done);
    // Looking at the project takes a moment, and the reply asked for both calls.
    chat.at(3.1, 0, tool("rn_1/b", "rn_1.1", "execute_command"));
    chat.at(3.2, 0, changed("rn_1/a", &["src/one.rs"]));
    chat.at(4.0, 0, ended("rn_1/b", End::Failed));
    chat.at(4.1, 0, changed("rn_1/b", &["log.txt"]));
    chat.save();
    let index = chat.index();
    let failed = index.find("b").unwrap().unwrap();
    let suspects = trail(&chat, &index, &failed).suspects.unwrap();
    let files: Vec<_> = suspects.files.iter().map(|file| &*file.path).collect();
    assert_eq!(files, ["src/one.rs"]);
}

/// A call of the main agent with this input, which takes a second.
fn call(chat: &mut Chat, at: f64, id: &'static str, input: &'static str, state: End) {
    let begun = What::Tool {
        id: id.into(),
        request: "rn_1.1".into(),
        name: "execute_command".into(),
        label: input.into(),
        effect: "non_idempotent_effect".into(),
        input: input.into(),
    };
    chat.at(at, 0, begun).at(at + 1.0, 0, ended(id, state));
}

fn changed<'a>(after: &'a str, paths: &[&'a str]) -> What<'a> {
    let change = |path: &&'a str| {
        let (before, now) = (Held::Git("d1".into()), Held::Git("d2".into()));
        Change((*path).into(), before, now, Some(0o644), Some(0o644))
    };
    What::Files {
        run: "rn_1".into(),
        after: Some(after.into()),
        commit: None,
        changed: paths.iter().map(change).collect(),
        doubt: Vec::new(),
    }
}

fn began() -> What<'static> {
    What::Start {
        run: "rn_1".into(),
        commit: None,
        trees: Vec::new(),
        files: Vec::new(),
        doubt: Vec::new(),
        more: 0,
    }
}

#[test]
fn files_that_changed_since_the_same_call_went_well_are_suspected() {
    let mut chat = chat();
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, began())
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"));
    call(&mut chat, 1.0, "rn_1/a", "edit one", End::Done);
    chat.at(2.0, 0, changed("rn_1/a", &["old.rs"]));
    call(&mut chat, 2.0, "rn_1/b", "npm test", End::Done);
    call(&mut chat, 3.0, "rn_1/c", "edit two", End::Done);
    chat.at(4.0, 0, changed("rn_1/c", &["src/a.rs", "src/b.rs"]));
    call(&mut chat, 4.0, "rn_1/d", "edit three", End::Done);
    chat.at(5.0, 0, changed("rn_1/d", &["src/a.rs"]));
    call(&mut chat, 5.0, "rn_1/e", "npm test", End::Failed);
    call(&mut chat, 6.0, "rn_1/f", "npm test", End::Failed);
    call(&mut chat, 7.0, "rn_1/g", "npm test", End::Done);
    chat.save();
    let index = chat.index();
    let event = |id: &str| index.find(id).unwrap().unwrap();
    let found = trail(&chat, &index, &event("e"));
    let suspects = found.suspects.unwrap();
    assert!(suspects.has_passed);
    assert_eq!(suspects.since, event("b").id);
    let files: Vec<_> = suspects
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.call.unwrap()))
        .collect();
    // The last change of each, the latest first. What changed before the test had passed is no suspect.
    assert_eq!(
        files,
        [("src/a.rs", event("d").id), ("src/b.rs", event("c").id)]
    );
    assert_eq!(suspects.count, 2);
    let again: Vec<_> = found.again.iter().map(|event| event.id).collect();
    assert_eq!(again, [event("b").id, event("f").id, event("g").id]);
    assert_eq!(found.later_count, 1);
    assert_eq!(found.later[0].id, event("f").id);
    // A call that went well has no suspects.
    let found = trail(&chat, &index, &event("g"));
    assert!(found.suspects.is_none() && found.inside.is_empty());
}

#[test]
fn a_file_that_the_answer_names_comes_first() {
    let mut chat = chat();
    let run = RunId::new();
    let id = run.as_str().to_owned();
    chat.store.start_run(&chat.take, &run).unwrap();
    let block = Block::ToolCall {
        id: "x".into(),
        name: "execute_command".into(),
        input: serde_json::json!({"command": "npm test"}),
    };
    let asked = chat
        .store
        .append_message(&chat.take, &Message::assistant(vec![block]))
        .unwrap();
    let answer = Block::tool_result_text("x", "exit code 1\nsrc/named.rs:3 is wrong", true);
    chat.store
        .append_message(&chat.take, &Message::tool_results(vec![answer]))
        .unwrap();
    let (request_id, edit, test) = (format!("{id}.1"), format!("{id}/e"), format!("{id}/x"));
    let begun = |id: &str, input: &str| What::Tool {
        id: id.to_owned().into(),
        request: request_id.clone().into(),
        name: "execute_command".into(),
        label: input.to_owned().into(),
        effect: "non_idempotent_effect".into(),
        input: input.to_owned().into(),
    };
    let said = What::Reply {
        id: request_id.clone().into(),
        usage: usage(1, 1),
        cost: None,
        stop: "tool_use".into(),
        message: Some(asked.message.id.as_str().to_owned().into()),
        label: "".into(),
    };
    let turn = What::Turn {
        run: id.clone().into(),
        message: None,
        label: "".into(),
    };
    let start = What::Start {
        run: id.clone().into(),
        commit: None,
        trees: Vec::new(),
        files: Vec::new(),
        doubt: Vec::new(),
        more: 0,
    };
    let lines = [
        (0.0, turn),
        (0.0, start),
        (0.0, request(&request_id, &id, 1, 0, &["ms_1"])),
        (1.0, said),
        (1.0, begun(&edit, "edit")),
        (2.0, ended(&edit, End::Done)),
        (2.0, changed(&edit, &["src/named.rs", "src/other.rs"])),
        (2.0, begun(&test, "npm test")),
        (3.0, ended(&test, End::Failed)),
    ];
    for (at, what) in lines {
        chat.at(at, 0, what);
    }
    chat.save();
    let index = chat.index();
    let failed = index.find("x").unwrap().unwrap();
    let suspects = trail(&chat, &index, &failed).suspects.unwrap();
    assert!(
        !suspects.has_passed,
        "it never passed, so all of the turn counts"
    );
    let files: Vec<_> = suspects
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.is_named))
        .collect();
    assert_eq!(files, [("src/named.rs", true), ("src/other.rs", false)]);

    let said = index.said(&chat.store, &failed).unwrap();
    assert_eq!(said.input.unwrap()["command"], "npm test");
    let answer = said.output.unwrap();
    assert!(answer.is_error && answer.text.contains("is wrong"));
}

/// Nobody keeps the conversation of a helper. What it asked for and got is in the request after that.
#[test]
fn what_a_call_of_a_helper_said_is_in_the_next_request() {
    let chat = chat();
    let trace = Trace::open(&chat.folder, &chat.take, std::path::Path::new("/work")).unwrap();
    trace.note(turn("rn_1"));
    trace.note(request("rn_1.1", "rn_1", 1, 0, &["ms_1"]));
    trace.note(reply("rn_1.1"));
    trace.note(tool("rn_1/a", "rn_1.1", "delegate_investigation"));
    let helper = trace.helper("rn_1/a", "review", "mock/two", "read it all");
    let by = helper.by();
    let messages = [
        Message::user("Read it all"),
        calls("read_file", "c1"),
        answers("c1", "the first"),
        calls("read_file", "c1"),
        answers("c1", "the second"),
    ];
    // Each request sends on all that was said before, and two calls have the same id.
    for (step, until) in [(1, 1), (2, 3), (3, 5)] {
        let id = format!("rn_1.{step}@{by}");
        let same = if step == 1 { 0 } else { until - 2 };
        let more = &messages[same..until];
        let more = more.iter().map(|message| {
            let text = serde_json::to_value(message).unwrap().to_string();
            let mut one = added(message);
            one.4 = trace.keep(&one.0, text.as_bytes());
            one
        });
        let line = request(&id, "rn_1", step, 0, &[]);
        helper.note(with_messages(line, same, more.collect()));
        helper.note(reply(&id));
        if step < 3 {
            let call = format!("rn_1/c{step}@{by}");
            helper.note(tool(&call, &id, "read_file"));
            helper.note(ended(&call, End::Done));
        }
    }
    let index = chat.index();
    let events = all(&index).into_iter();
    let read: Vec<_> = events.filter(|event| event.name == "read_file").collect();
    let said = |n: usize| {
        let mut call = read[n].clone();
        call.of = Some("c1".into());
        let said = index.said(&chat.store, &call).unwrap();
        (said.input.is_some(), said.output.map(|answer| answer.text))
    };
    assert_eq!(said(0), (true, Some("the first".into())));
    assert_eq!(said(1), (true, Some("the second".into())));
}

#[test]
fn where_nobody_looked_at_the_files_nothing_is_suspected() {
    let mut chat = chat();
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"));
    call(&mut chat, 1.0, "rn_1/a", "npm test", End::Failed);
    chat.save();
    let index = chat.index();
    let failed = index.find("a").unwrap().unwrap();
    assert!(trail(&chat, &index, &failed).suspects.is_none());
    assert!(index.trail(&chat.store, 999).unwrap().is_none());
}
