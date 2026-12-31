//! What is known about a single call, command or request.

use super::*;
use crate::bodies::digest;
use crate::trace::{Kept, Trace};

#[test]
fn a_call_that_waited_and_ended_early_has_its_true_times() {
    let mut chat = chat();
    let late = |id: &'static str, state, since, at| What::ToolEnd {
        id: id.into(),
        state,
        code: (state == End::Failed).then(|| "not_found".into()),
        bytes: Some(7),
        cut: true,
        since,
        at,
    };
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.2, 0, reply("rn_1.1"))
        .at(2.0, 0, tool("rn_1/a", "rn_1.1", "read_file"))
        .at(2.0, 0, tool("rn_1/b", "rn_1.1", "read_file"))
        .at(
            9.0,
            0,
            late("rn_1/a", End::Done, Some(2_500_000), Some(3_000_000)),
        )
        // A time after the line itself cannot be right.
        .at(9.1, 0, late("rn_1/b", End::Failed, None, Some(99_000_000)));
    chat.save();
    let index = chat.index();
    let events = all(&index);
    let calls: Vec<_> = events
        .iter()
        .filter(|event| event.kind == Kind::Tool)
        .collect();
    assert_eq!(calls[0].end, Some(3_000_000));
    assert_eq!(calls[1].end, Some(9_100_000));
    let first = index.call(calls[0].id).unwrap().unwrap();
    assert_eq!(
        (first.since, first.bytes, first.code),
        (Some(2_500_000), Some(7), None)
    );
    assert_eq!(first.effect, Effect::ReadOnly);
    let second = index.call(calls[1].id).unwrap().unwrap();
    assert_eq!(
        (second.since, second.code.as_deref()),
        (None, Some("not_found"))
    );
    assert_eq!(first.input, second.input, "the two were the same call");
    let request = one(&events, Kind::Request, "mock/one");
    assert!(
        index.call(request.id).unwrap().is_none(),
        "a request is no call"
    );
}

#[test]
fn an_event_says_when_its_second_part_began() {
    let mut chat = chat();
    let first = What::FirstToken {
        id: "rn_1.1".into(),
    };
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]));
    chat.save();
    // Somebody still writes, so what is open goes on.
    let writer = std::fs::File::open(chat.folder.join(crate::trace::FILE)).unwrap();
    writer.lock().unwrap();
    let mut index = chat.index();
    chat.at(1.5, 0, first);
    chat.save();
    let changed = index.catch_up(&chat.store).unwrap();
    let request = one(&all(&index), Kind::Request, "mock/one").clone();
    assert_eq!(request.mid, Some(1_500_000), "the first word");
    assert!(changed.events.contains(&request.id), "{changed:?}");

    let waited = What::ToolEnd {
        id: "rn_1/a".into(),
        state: End::Done,
        code: None,
        bytes: None,
        cut: false,
        since: Some(2_500_000),
        at: None,
    };
    chat.at(2.0, 0, reply("rn_1.1"))
        .at(2.1, 0, tool("rn_1/a", "rn_1.1", "read_file"))
        .at(2.1, 0, tool("rn_1/b", "rn_1.1", "find_files"))
        .at(3.0, 0, waited)
        .at(3.1, 0, ended("rn_1/b", End::Done));
    chat.save();
    index.catch_up(&chat.store).unwrap();
    let events = all(&index);
    assert_eq!(one(&events, Kind::Tool, "read_file").mid, Some(2_500_000));
    assert_eq!(one(&events, Kind::Tool, "find_files").mid, None);
}

#[test]
fn what_a_turn_left_open_ends_with_it() {
    let mut chat = chat();
    let end = What::TurnEnd {
        run: "rn_1".into(),
        state: End::Stopped,
        code: Some("cancelled".into()),
    };
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.2, 0, reply("rn_1.1"))
        .at(2.0, 0, tool("rn_1/a", "rn_1.1", "execute_command"))
        .at(3.0, 0, end)
        // The process lived on, and was killed in the middle of the next turn.
        .at(4.0, 0, turn("rn_2"))
        .at(4.1, 0, request("rn_2.1", "rn_2", 1, 0, &["ms_1"]));
    chat.save();
    let events = all(&chat.index());
    let call = one(&events, Kind::Tool, "execute_command");
    assert_eq!((call.end, call.state), (Some(3_000_000), State::Stopped));
    let unknown = events.iter().filter(|event| event.state == State::Unknown);
    let unknown: Vec<_> = unknown.map(|event| event.kind).collect();
    assert_eq!(
        unknown,
        [Kind::Turn, Kind::Request],
        "only what nobody ended"
    );
}

#[test]
fn it_is_known_whether_a_process_was_cut_off() {
    let begins = |cut: bool, piece_by_piece: bool| {
        let mut chat = chat();
        let open = |pid| What::Open {
            pid,
            app: "1".into(),
            root: "/work".into(),
        };
        let end = What::TurnEnd {
            run: "rn_1".into(),
            state: End::Done,
            code: None,
        };
        chat.at(1.0, 0, open(1)).at(1.1, 0, turn("rn_1"));
        if !cut {
            chat.at(2.0, 0, end);
        }
        if piece_by_piece {
            chat.save();
            drop(chat.index());
        }
        chat.at(5.0, 0, open(2)).at(5.1, 0, turn("rn_2"));
        chat.save();
        let events = all(&chat.index());
        let begin = one(&events, Kind::Begin, "1");
        (begin.state, begin.label.contains("cut off"))
    };
    for piece_by_piece in [false, true] {
        assert_eq!(begins(true, piece_by_piece), (State::Unknown, true));
        assert_eq!(begins(false, piece_by_piece), (State::Done, false));
    }
}

#[test]
fn a_command_says_what_it_used() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let events = all(&index);
    let command = index.command(one(&events, Kind::Command, "sandbox").id);
    let command = command.unwrap().unwrap();
    assert_eq!(
        (command.exit, command.cpu, command.peak),
        (Some(0), Some(1000), Some(4096))
    );
    assert!(index.command(events[0].id).unwrap().is_none());
}

#[test]
fn the_texts_of_a_request_can_be_read_back() {
    let chat = chat();
    let texts = [
        &br#"[{"role":"system"}]"#[..],
        br#"[{"name":"read_file"}]"#,
        br#"{"role":"user"}"#,
    ];
    let [system, tools, told] = texts.map(digest);
    {
        let trace = Trace::open(&chat.folder, &chat.take, std::path::Path::new("/work")).unwrap();
        let kept = |digest: &str, text: &[u8]| {
            Kept(
                digest.to_owned().into(),
                text.len() as u64,
                trace.keep(digest, text),
            )
        };
        trace.note(turn("rn_1"));
        let with = |id: &'static str, same, added, rest| What::Request {
            id: id.into(),
            run: "rn_1".into(),
            step: 1,
            model: "mock/one".into(),
            hash: "h".into(),
            rest,
            same,
            added,
            window: None,
            most: None,
        };
        let rest = Rest {
            digest: "all of it".into(),
            system: Some(kept(&system, texts[0])),
            parts: vec!["core".into()],
            tools: Some(kept(&tools, texts[1])),
            settings: Some(serde_json::json!({"model": "mock/one"})),
        };
        let at = trace.keep(&told, texts[2]);
        let added = vec![Added(
            told.clone().into(),
            "ms_1".into(),
            texts[2].len() as u64,
            Sort::You,
            at,
        )];
        trace.note(with("rn_1.1", 0, added, rest));
        let same = Rest {
            digest: "all of it".into(),
            system: None,
            parts: Vec::new(),
            tools: None,
            settings: None,
        };
        trace.note(with("rn_1.2", 1, Vec::new(), same));
    }
    let index = chat.index();
    let requests: Vec<_> = all(&index)
        .into_iter()
        .filter(|event| event.kind == Kind::Request)
        .collect();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let rest = index.rest(request.id).unwrap().unwrap();
        assert_eq!(rest.digest, "all of it");
        assert_eq!(rest.parts, ["core"]);
        assert_eq!(rest.settings.as_deref(), Some(r#"{"model":"mock/one"}"#));
        assert_eq!(index.text(&rest.system.unwrap()).unwrap(), texts[0]);
        assert_eq!(index.text(&rest.tools.unwrap()).unwrap(), texts[1]);
        let sent = sent(&chat, &index, request.id);
        assert_eq!(index.text(&sent[0].body).unwrap(), texts[2]);
    }
    // Without the file there is nothing to show, and that is no error.
    std::fs::remove_file(chat.folder.join(crate::bodies::FILE)).unwrap();
    let request = one(&all(&index)[..3], Kind::Request, "mock/one").id;
    let rest = index.rest(request).unwrap().unwrap();
    assert_eq!(index.text(&rest.system.unwrap()), None);
}

#[test]
fn a_request_that_only_the_journal_knows_has_no_texts() {
    let chat = chat();
    chat.journaled(1000, &["read_file"]);
    let index = chat.index();
    let events = all(&index);
    let request = one(&events, Kind::Request, "mock/one").id;
    assert!(index.rest(request).unwrap().is_none());
    let carried = index.carried(&chat.store, request).unwrap().unwrap();
    assert!(!carried.is_recorded());
    let call = index.call(one(&events, Kind::Tool, "read_file").id);
    assert_eq!(call.unwrap().unwrap().since, None);
}
