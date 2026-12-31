//! What a request carried, and how two of them differ.

use super::*;
use crate::bodies::digest;
use crate::sort::{GUIDANCE_MARKERS, Sort};
use crate::trace::{Kept, Trace};
use recode_core::{Effect, MessageKind, SystemPart, ToolSource, ToolSpec};
use serde_json::json;

/// What a message is known by when it is sent before the conversation has given it a time.
fn added(message: &Message) -> Added<'static> {
    let text = serde_json::to_vec(&serde_json::to_value(message).unwrap()).unwrap();
    let id = message.id.to_string().into();
    let length = text.len() as u64;
    Added(digest(&text).into(), id, length, Sort::of(message), None)
}

fn note(text: &str) -> Message {
    Message::user(text).with_kind(MessageKind::Harness)
}

fn calls(tool: &str, id: &str) -> Message {
    let thought = Block::Thinking {
        text: "a private thought".into(),
    };
    let call = Block::ToolCall {
        id: id.into(),
        name: tool.into(),
        input: json!({"path": "src/lib.rs"}),
    };
    Message::assistant(vec![thought, Block::text("I will look."), call])
}

fn answers(id: &str, text: &str) -> Message {
    let answer = Block::tool_result_text(id, text, false);
    Message::tool_results(vec![answer]).with_kind(MessageKind::ToolResults)
}

fn offered(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: format!("What {name} does"),
        input_schema: json!({"type": "object"}),
        effect: Effect::ReadOnly,
        source: ToolSource::Builtin,
        deferred: false,
    }
}

/// The messages of a request, its instructions with their names, its tools, and its effort.
type Asked<'a> = (
    &'a [&'a Message],
    &'a [(&'a str, &'a str)],
    &'a [&'a str],
    &'a str,
);

/// Records these requests for the run `rn_1`.
fn recorded(chat: &mut Chat, requests: &[Asked<'_>]) {
    let trace = Trace::open(&chat.folder, &chat.take, std::path::Path::new("/work")).unwrap();
    trace.note(turn("rn_1"));
    for ((messages, instructions, tools, effort), step) in requests.iter().zip(1u32..) {
        let kept = |text: Vec<u8>| {
            let name = digest(&text);
            let at = trace.keep(&name, &text);
            Kept(name.into(), text.len() as u64, at)
        };
        let parts = instructions.iter();
        let system: Vec<_> = parts.map(|(_, text)| SystemPart::stable(*text)).collect();
        let tools: Vec<_> = tools.iter().map(|name| offered(name)).collect();
        let id = format!("rn_1.{step}");
        trace.note(What::Request {
            id: (&id).into(),
            run: "rn_1".into(),
            step,
            model: "mock/one".into(),
            hash: "h".into(),
            rest: Rest {
                digest: format!("rest {step}").into(),
                system: Some(kept(serde_json::to_vec(&system).unwrap())),
                parts: instructions
                    .iter()
                    .map(|(name, _)| (*name).into())
                    .collect(),
                tools: Some(kept(serde_json::to_vec(&tools).unwrap())),
                settings: Some(json!({"model": "one", "effort": effort})),
            },
            same: 0,
            added: messages.iter().map(|message| added(message)).collect(),
            window: Some(1000),
            most: None,
        });
        trace.note(What::Reply {
            id: (&id).into(),
            usage: usage(50, 5),
            cost: None,
            stop: "tool_use".into(),
            message: None,
            label: "".into(),
        });
    }
}

fn requests(index: &Index) -> Vec<i64> {
    let events = all(index).into_iter();
    let requests = events.filter(|event| event.kind == Kind::Request);
    requests.map(|event| event.id).collect()
}

#[test]
fn a_request_is_told_message_by_message() {
    let mut chat = chat();
    let rules = note(&format!("{}\nUse tabs.", GUIDANCE_MARKERS[0]));
    let messages = [
        rules,
        Message::user("Find the bug"),
        calls("read_file", "c1"),
        answers("c1", "fn main() {}"),
        note("The effort is lower now."),
    ];
    for message in &messages {
        chat.store.append_message(&chat.take, message).unwrap();
    }
    let all: Vec<&Message> = messages.iter().collect();
    let instructions = [("core", "You are Recode."), ("root", "Project root: /work")];
    let tools = ["read_file", "write_file"];
    recorded(&mut chat, &[(&all, &instructions, &tools, "low")]);
    let trace = Trace::open(&chat.folder, &chat.take, std::path::Path::new("/work")).unwrap();
    trace.note(tool("rn_1/c1", "rn_1.1", "read_file"));
    let What::ToolEnd { id, state, .. } = ended("rn_1/c1", End::Done) else {
        unreachable!()
    };
    trace.note(What::ToolEnd {
        id,
        state,
        code: None,
        bytes: Some(12),
        cut: true,
        since: None,
        at: None,
    });
    drop(trace);
    let index = chat.index();
    let carried = index.carried(&chat.store, requests(&index)[0]);
    let carried = carried.unwrap().unwrap();
    assert!(carried.is_recorded);
    let groups: Vec<_> = carried
        .groups()
        .iter()
        .map(|it| (it.sort, it.count))
        .collect();
    assert_eq!(
        groups,
        [
            (Sort::You, 1),
            (Sort::Reply, 1),
            (Sort::Results, 1),
            (Sort::Guidance, 1),
            (Sort::Note, 1)
        ]
    );
    let bytes: u64 = carried.groups().iter().map(|group| group.bytes).sum();
    let sent: u64 = all.iter().map(|message| added(message).2).sum();
    assert_eq!(bytes, sent);

    let items = index.items(&chat.store, &carried, 0, 10, 8).unwrap();
    // The conversation has given each a time since, and still it is known to be what was sent.
    assert!(items.iter().all(|item| item.source == Source::Sent));
    assert_eq!(
        items[2].pieces,
        [
            Piece::Thought { bytes: 17 },
            Piece::Text {
                text: "I will l".into(),
                bytes: 12
            },
            Piece::Call {
                id: "c1".into(),
                event: items_event(&index, "c1"),
                tool: "read_file".into(),
                text: r#"{"path":"#.into(),
                bytes: 21
            },
        ]
    );
    assert_eq!(
        items[3].pieces,
        [Piece::Result {
            id: "c1".into(),
            event: items_event(&index, "c1"),
            tool: Some("read_file".into()),
            is_error: false,
            is_cut: Some(true),
            text: "fn main(".into(),
            bytes: 12,
            pictures: 0,
        }]
    );
    let told = serde_json::to_string(&items).unwrap();
    assert!(!told.contains("private thought"), "{told}");
    let some = index.items(&chat.store, &carried, 3, 1, 8).unwrap();
    assert_eq!((some.len(), some[0].place), (1, 3));

    let given = index.given(carried.rest.as_ref().unwrap());
    let parts = given.instructions.unwrap();
    assert_eq!(
        (parts[1].name.as_str(), parts[1].text.as_str()),
        instructions[1]
    );
    let tools = given.tools.unwrap();
    assert_eq!(tools[1].name, "write_file");
    assert_eq!(tools[1].about, "What write_file does");
    assert_eq!(given.settings.unwrap()["effort"], "low");
}

fn items_event(index: &Index, call: &str) -> Option<i64> {
    let event = index.find(call).unwrap().unwrap();
    assert_eq!(event.kind, Kind::Tool);
    Some(event.id)
}

#[test]
fn a_message_that_was_sent_in_another_form_is_not_said_to_be_it() {
    let mut chat = chat();
    let said = answers("c1", "a long text that was made shorter for the model");
    let mut shorter = said.clone();
    shorter.blocks = vec![Block::tool_result_text("c1", "a long text", false)];
    let lost = Message::user("never saved");
    chat.store.append_message(&chat.take, &said).unwrap();
    recorded(&mut chat, &[(&[&shorter, &lost], &[], &[], "low")]);
    let index = chat.index();
    let carried = index.carried(&chat.store, requests(&index)[0]);
    let items = index.items(&chat.store, &carried.unwrap().unwrap(), 0, 10, 100);
    let items = items.unwrap();
    assert_eq!(items[0].source, Source::Differs);
    assert_eq!(items[1].source, Source::Missing);
    assert!(items[1].pieces.is_empty());
}

#[test]
fn a_request_that_nobody_recorded_is_put_together_from_the_conversation() {
    let chat = chat();
    let rules = note(&format!("{}\nUse tabs.", GUIDANCE_MARKERS[1]));
    chat.store.append_message(&chat.take, &rules).unwrap();
    chat.journaled(2_000, &["read_file"]);
    chat.journaled(10_000, &["search_code"]);
    chat.clock.store(13_000, Ordering::Relaxed);
    let summary = Message::user("In short").with_kind(MessageKind::BounceSummary);
    let from = Some(4);
    let bounce = chat
        .store
        .bounce(&chat.take, &summary, from, Some(900), Some(90));
    bounce.unwrap();
    chat.journaled(20_000, &[]);
    let index = chat.index();
    let requests = requests(&index);
    let sorts = |request: i64| -> Vec<Sort> {
        let carried = index.carried(&chat.store, request).unwrap().unwrap();
        assert!(!carried.is_recorded && carried.rest.is_none());
        let items = index.items(&chat.store, &carried, 0, 100, 100).unwrap();
        assert!(items.iter().all(|item| item.source == Source::Saved));
        assert!(items.iter().all(|item| !item.pieces.is_empty()));
        items.iter().map(|item| item.sort).collect()
    };
    assert_eq!(sorts(requests[0]), [Sort::Guidance, Sort::You]);
    assert_eq!(
        sorts(requests[1]),
        [Sort::Guidance, Sort::You, Sort::Reply, Sort::You]
    );
    // The summary is there first, and what it stands for is not.
    assert_eq!(
        sorts(requests[2]),
        [Sort::Summary, Sort::You, Sort::Reply, Sort::You]
    );
    let turns = all(&index)
        .into_iter()
        .find(|event| event.kind == Kind::Turn);
    let turn = turns.unwrap().id;
    assert_eq!(
        index.carried(&chat.store, turn).unwrap(),
        None,
        "it is no request"
    );
}

#[test]
fn the_reply_to_a_request_can_be_read() {
    let chat = chat();
    let run = chat.journaled(1_000, &["read_file"]);
    let index = chat.index();
    let events = all(&index);
    let request = one(&events, Kind::Request, "mock/one");
    let pieces = |event: &Event| index.message(&chat.store, event, 100).unwrap();
    let call = Piece::Call {
        id: "read_file-1000".into(),
        event: Some(one(&events, Kind::Tool, "read_file").id),
        tool: "read_file".into(),
        text: r#"{"path":"src/lib.rs"}"#.into(),
        bytes: 21,
    };
    let first = |text: &str, bytes| Piece::Text {
        text: text.into(),
        bytes,
    };
    let words = |text: &str| first(text, text.len() as u64);
    assert_eq!(
        pieces(request),
        Some(vec![words("The library first."), call])
    );
    let asked = one(&events, Kind::Message, "normal");
    assert_eq!(pieces(asked), Some(vec![words("please look")]));
    let cut = index.message(&chat.store, asked, 6).unwrap();
    assert_eq!(
        cut,
        Some(vec![first("please", 11)]),
        "no more than was asked"
    );
    let turn = one(&events, Kind::Turn, "");
    assert_eq!(turn.of.as_deref(), Some(run.as_str()));
    assert_eq!(pieces(turn), None, "a turn is no message");
}

/// A helper with one request, which `reply` answers, and a second one that carries that reply.
fn a_helper_with_two_requests(chat: &mut Chat, reply: &Message) {
    let trace = Trace::open(&chat.folder, &chat.take, std::path::Path::new("/work")).unwrap();
    trace.note(turn("rn_1"));
    trace.note(request("rn_1.1", "rn_1", 1, 0, &["ms_1"]));
    trace.note(tool("rn_1/a", "rn_1.1", "delegate_task"));
    let helper = trace.helper("rn_1/a", "review", "mock/two", "look");
    let task = Message::user("Look at the tests");
    let sent = [vec![&task], vec![reply]];
    for (step, messages) in (1u32..).zip(sent) {
        let added = messages.into_iter().map(|message| {
            let text = serde_json::to_vec(message).unwrap();
            let name = digest(&text);
            let at = helper.keep(&name, &text);
            let id = message.id.to_string().into();
            Added(name.into(), id, text.len() as u64, Sort::of(message), at)
        });
        let id = format!("rn_1.{step}@{}", helper.by());
        let What::Request { rest, .. } = request("", "", 1, 0, &[]) else {
            unreachable!()
        };
        helper.note(What::Request {
            id: (&id).into(),
            run: "rn_1".into(),
            step,
            model: "mock/two".into(),
            hash: "h".into(),
            rest,
            same: step - 1,
            added: added.collect(),
            window: None,
            most: None,
        });
        helper.note(What::Reply {
            id: id.into(),
            usage: usage(1, 1),
            cost: None,
            stop: "tool_use".into(),
            message: Some(if step == 1 {
                reply.id.to_string().into()
            } else {
                "ms_the_last_one".into()
            }),
            label: "".into(),
        });
    }
}

#[test]
fn what_a_helper_replied_is_in_its_next_request() {
    let mut chat = chat();
    let reply = Message::assistant(vec![Block::text("I will look.")]);
    a_helper_with_two_requests(&mut chat, &reply);
    let index = chat.index();
    let requests = requests(&index);
    let event = |at: usize| index.event(requests[at]).unwrap().unwrap();
    let pieces = index.message(&chat.store, &event(1), 100).unwrap();
    let words = Piece::Text {
        text: "I will look.".into(),
        bytes: 12,
    };
    assert_eq!(pieces, Some(vec![words]));
    let last = index.message(&chat.store, &event(2), 100).unwrap();
    assert_eq!(last, None, "nobody kept its last one");
}

#[test]
fn what_a_helper_was_told_comes_from_the_recording() {
    let mut chat = chat();
    {
        let trace = Trace::open(&chat.folder, &chat.take, std::path::Path::new("/work")).unwrap();
        trace.note(turn("rn_1"));
        trace.note(request("rn_1.1", "rn_1", 1, 0, &["ms_1"]));
        trace.note(tool("rn_1/a", "rn_1.1", "delegate_task"));
        let helper = trace.helper("rn_1/a", "review", "mock/two", "look");
        let task = Message::user("Look at the tests");
        let text = serde_json::to_vec(&task).unwrap();
        let name = digest(&text);
        let at = helper.keep(&name, &text);
        let task = Added(
            name.into(),
            task.id.to_string().into(),
            text.len() as u64,
            Sort::You,
            at,
        );
        let id = format!("rn_1.1@{}", helper.by());
        let What::Request { rest, .. } = request("", "", 1, 0, &[]) else {
            unreachable!()
        };
        helper.note(What::Request {
            id: id.into(),
            run: "rn_1".into(),
            step: 1,
            model: "mock/two".into(),
            hash: "h".into(),
            rest,
            same: 0,
            added: vec![task],
            window: None,
            most: None,
        });
    }
    chat.text.clear();
    let index = chat.index();
    let requests = requests(&index);
    let carried = index.carried(&chat.store, requests[1]).unwrap().unwrap();
    assert_ne!(carried.by, 0);
    let items = index.items(&chat.store, &carried, 0, 10, 100).unwrap();
    assert_eq!(items[0].source, Source::Sent);
    assert_eq!(
        items[0].pieces,
        [Piece::Text {
            text: "Look at the tests".into(),
            bytes: 17
        }]
    );
}

#[test]
fn two_requests_are_compared() {
    let mut chat = chat();
    let first = Message::user("Find the bug");
    let reply = calls("read_file", "c1");
    let answer = answers("c1", "a very long text of a file");
    let mut shorter = answer.clone();
    shorter.blocks = vec![Block::tool_result_text("c1", "a text", false)];
    // The same message, sent by a process that read it back from the conversation.
    let mut stamped = first.clone();
    stamped.meta.created_ms = 1_798_000_000_000;
    let summary = Message::user("In short").with_kind(MessageKind::BounceSummary);
    let core = ("core", "You are Recode.");
    let memory = ("memory_index", "Recent: nothing");
    let other = ("memory_index", "Recent: a bug");
    let requests: [Asked<'_>; 3] = [
        (
            &[&first, &reply, &answer],
            &[core, memory],
            &["read_file", "patch"],
            "low",
        ),
        (
            &[&stamped, &reply, &shorter],
            &[core, other],
            &["read_file", "delegate_task"],
            "high",
        ),
        (&[&summary, &shorter], &[core], &["read_file"], "high"),
    ];
    recorded(&mut chat, &requests);
    let index = chat.index();
    let ids = self::requests(&index);
    let both = |request: i64| {
        let carried = index.carried(&chat.store, request).unwrap().unwrap();
        let given = index.given(carried.rest.as_ref().unwrap());
        (carried, given)
    };
    let difference = |before: i64, now: i64| {
        let (before, now) = (both(before), both(now));
        Difference::between((&before.0, &before.1), (&now.0, &now.1))
    };
    let next = difference(ids[0], ids[1]);
    assert_eq!((next.same, next.changed.as_slice()), (2, &[(2, 2)][..]));
    assert!(next.added.is_empty() && next.gone.is_empty() && !next.is_summarized);
    assert_eq!(
        next.instructions,
        [("memory_index".to_owned(), Became::Changed)]
    );
    assert_eq!(
        next.tools,
        [
            ("delegate_task".to_owned(), Became::Added),
            ("patch".to_owned(), Became::Gone)
        ]
    );
    let effort = ("effort".to_owned(), json!("low"), json!("high"));
    assert_eq!(next.settings, [effort]);
    let last = difference(ids[1], ids[2]);
    assert_eq!((last.same, last.added.as_slice()), (1, &[0][..]));
    assert_eq!(last.gone, [0, 1]);
    assert!(last.is_summarized);
    assert_eq!(
        last.instructions,
        [("memory_index".to_owned(), Became::Gone)]
    );

    let events = all(&index);
    let event = |id: i64| events.iter().find(|event| event.id == id).unwrap();
    assert_eq!(index.request_before(event(ids[1])).unwrap(), Some(ids[0]));
    assert_eq!(index.request_before(event(ids[0])).unwrap(), None);
}

/// Two chats that begin with the same message, and in each of which the model read the same file by itself.
#[test]
fn two_chats_are_compared_by_what_their_messages_say() {
    let first = Message::user("Find the bug");
    let reads = |id: &str, thought: &str| {
        let mut asks = calls("read_file", id);
        asks.blocks[0] = Block::Thinking {
            text: thought.into(),
        };
        (asks, answers(id, "a text"))
    };
    let (asks, has) = reads("c1", "This first.");
    let (asks_too, has_too) = reads("toolu_22", "Something else.");
    let again = |_: u32| note("Go on");
    let (again, again_too, once_more) = (again(1), again(2), again(3));
    let failed = Message::tool_results(vec![Block::tool_result_text("toolu_3", "a text", true)]);
    let failed = failed.with_kind(MessageKind::ToolResults);
    let other = answers("toolu_4", "another text");
    // Nobody has the words of these, so nobody can say that they are the same.
    let (lost, lost_too) = (Message::user("lost"), Message::user("lost"));

    let (mut one, mut two) = (chat(), chat());
    let of_one = [&first, &asks, &has, &again, &lost];
    let of_two = [
        &first, &failed, &asks_too, &has_too, &other, &again_too, &once_more, &lost_too,
    ];
    let mut told = Vec::new();
    for (chat, messages) in [(&mut one, &of_one[..]), (&mut two, &of_two[..])] {
        for message in &messages[..messages.len() - 1] {
            chat.store.append_message(&chat.take, message).unwrap();
        }
        recorded(chat, &[(messages, &[], &[], "low")]);
        let index = chat.index();
        let carried = index.carried(&chat.store, requests(&index)[0]);
        told.push((index, carried.unwrap().unwrap()));
    }
    let [(index, before), (other_index, now)] = &told[..] else {
        unreachable!()
    };
    let none = Given::default();
    let mut it = Difference::between((before, &none), (now, &none));
    assert_eq!((it.same, it.added.len(), it.gone.len()), (1, 7, 4));
    let had = index.says(&one.store, before, &it.gone);
    let has = other_index.says(&two.store, now, &it.added);
    it.pair(&had, &has);
    // The call and its answer, and one of the two notes.
    assert_eq!(it.alike, [(1, 2), (2, 3), (3, 5)]);
    assert_eq!(it.gone, [4]);
    assert_eq!(it.added, [1, 4, 6, 7]);
    assert_eq!(it.same, 1);
}
