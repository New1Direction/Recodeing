mod asked;
mod chain;
mod context;
mod detail;
mod effects;
mod findings;
mod plans;
mod profile;
mod trail;

use super::*;
use crate::event::{Crowd, Event, Kind, Lane, State};
use crate::sort::Sort;
use crate::trace::{Added, Cause, Change, End, Held, Rest, VERSION, What};
use recode_core::{
    Block, Channel, Effect, Message, MessageKind, ModelRef, RunId, StopReason, Usage,
};
use recode_store::{
    ModelCallDone, ModelCallStart, NewTake, RunOutcome, Store, ToolIntent, ToolResult,
};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A second, in microseconds.
const S: u64 = 1_000_000;

/// A conversation with a journal, and a recording whose times the test chooses.
struct Chat {
    _dir: tempfile::TempDir,
    folder: PathBuf,
    clock: Arc<AtomicU64>,
    store: Store,
    take: recode_core::TakeId,
    text: String,
}

fn chat() -> Chat {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("one");
    std::fs::create_dir_all(&folder).unwrap();
    let clock = Arc::new(AtomicU64::new(1_000));
    let shown = Arc::clone(&clock);
    let store = Store::open_in_memory()
        .unwrap()
        .with_clock(move || shown.load(Ordering::Relaxed));
    let new = NewTake::new("/work", "/work", recode_core::Gain::Warm, model());
    let take = store.create_take(&new).unwrap().id;
    Chat {
        text: format!("{{\"v\":\"{VERSION}\",\"take\":\"{take}\",\"made\":1}}\n"),
        _dir: dir,
        folder,
        clock,
        store,
        take,
    }
}

fn model() -> ModelRef {
    ModelRef::parse("mock/one").unwrap()
}

fn usage(input: u64, output: u64) -> Usage {
    Usage {
        input: Some(input),
        output: Some(output),
        ..Usage::default()
    }
}

impl Chat {
    /// What is recorded at `at` seconds.
    fn at(&mut self, at: f64, by: u32, what: What<'_>) -> &mut Self {
        let line = serde_json::to_string(&((at * S as f64).round() as u64, by, what)).unwrap();
        writeln!(self.text, "{line}").unwrap();
        self
    }

    fn save(&self) {
        std::fs::write(self.folder.join(crate::trace::FILE), &self.text).unwrap();
    }

    fn index(&self) -> Index {
        let mut index = Index::open(&self.folder, &self.take).unwrap();
        while index.catch_up(&self.store).unwrap().is_behind {}
        index
    }

    /// An index in which nothing is yet.
    fn empty(&self) -> Index {
        let folder = self.folder.join("empty");
        std::fs::create_dir_all(&folder).unwrap();
        Index::open(&folder, &self.take).unwrap()
    }

    /// A run in the journal with one request and one call for each name, all ended.
    fn journaled(&self, begins: u64, tools: &[&str]) -> RunId {
        let clock = |ms: u64| self.clock.store(ms, Ordering::Relaxed);
        let run = RunId::new();
        clock(begins);
        self.store.start_run(&self.take, &run).unwrap();
        self.store
            .append_message(&self.take, &Message::user("please look"))
            .unwrap();
        clock(begins + 100);
        let start = ModelCallStart {
            channel: Channel::Main,
            model: model(),
            request_hash: "h".into(),
        };
        let call = self.store.model_call_sent(&run, &start).unwrap();
        clock(begins + 600);
        let calls = tools.iter().map(|tool| Block::ToolCall {
            id: format!("{tool}-{begins}"),
            name: (*tool).into(),
            input: serde_json::json!({"path": "src/lib.rs"}),
        });
        let says = Block::text("The library first.");
        let reply = Message::assistant(std::iter::once(says).chain(calls).collect());
        let done = ModelCallDone {
            usage: usage(100, 20),
            stop: StopReason::ToolUse,
            cost_micro_usd: Some(7),
            served_by: None,
        };
        self.store
            .model_call_completed(call, &done, Some(&reply))
            .unwrap();
        for (n, tool) in (0u64..).zip(tools) {
            clock(begins + 700 + n * 100);
            let intent = ToolIntent {
                call_id: format!("{tool}-{begins}"),
                tool: (*tool).into(),
                input_hash: "i".into(),
                effect: Effect::ReadOnly,
            };
            self.store.tool_intent(&run, &intent).unwrap();
            clock(begins + 750 + n * 100);
            self.store
                .tool_result(&run, &intent.call_id, &ToolResult::default())
                .unwrap();
        }
        clock(begins + 2_000);
        let stop = StopReason::EndTurn;
        self.store
            .end_run(&run, &RunOutcome::Finished { stop })
            .unwrap();
        run
    }
}

fn request<'a>(id: &'a str, run: &'a str, step: u32, same: u32, added: &[&'a str]) -> What<'a> {
    What::Request {
        id: id.into(),
        run: run.into(),
        step,
        model: "mock/one".into(),
        hash: "h".into(),
        rest: Rest {
            digest: "rest".into(),
            system: None,
            parts: Vec::new(),
            tools: None,
            settings: None,
        },
        same,
        added: added
            .iter()
            .map(|id| {
                Added(
                    format!("digest of {id}").into(),
                    (*id).into(),
                    10,
                    Sort::You,
                    None,
                )
            })
            .collect(),
        window: Some(1000),
        most: Some(70),
    }
}

/// The same request with these messages after the `same` first ones of the request before it.
fn with_messages<'a>(mut request: What<'a>, same: usize, messages: Vec<Added<'a>>) -> What<'a> {
    if let What::Request { same: n, added, .. } = &mut request {
        *n = u32::try_from(same).unwrap();
        *added = messages;
    }
    request
}

fn tool<'a>(id: &'a str, request: &'a str, name: &'a str) -> What<'a> {
    What::Tool {
        id: id.into(),
        request: request.into(),
        name: name.into(),
        label: name.into(),
        effect: "read_only".into(),
        input: "input".into(),
    }
}

fn ended(id: &str, state: End) -> What<'_> {
    What::ToolEnd {
        id: id.into(),
        state,
        code: None,
        bytes: None,
        cut: false,
        since: None,
        at: None,
    }
}

fn reply(id: &str) -> What<'_> {
    What::Reply {
        id: id.into(),
        usage: usage(50, 5),
        cost: Some(3),
        stop: "tool_use".into(),
        message: Some("ms_reply".into()),
        label: "I look at both files.".into(),
    }
}

fn turn(run: &str) -> What<'_> {
    What::Turn {
        run: run.into(),
        message: Some("ms_1".into()),
        label: "find the bug".into(),
    }
}

/// One turn: a request, two calls at once of which one asks first and one starts a helper, and a last request.
fn a_turn(chat: &mut Chat) {
    let open = What::Open {
        pid: 1,
        app: "1".into(),
        root: "/work".into(),
    };
    chat.at(1.0, 0, open)
        .at(1.1, 0, turn("rn_1"))
        .at(1.2, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(
            1.5,
            0,
            What::FirstToken {
                id: "rn_1.1".into(),
            },
        )
        .at(2.0, 0, reply("rn_1.1"))
        .at(2.1, 0, tool("rn_1/a", "rn_1.1", "execute_command"))
        .at(2.1, 0, tool("rn_1/b", "rn_1.1", "delegate_task"));
    let asked = What::Asked {
        id: "rn_1/a".into(),
        about: "run it".into(),
    };
    let answered = What::Answered {
        id: "rn_1/a".into(),
        yes: true,
        by: Cause::Person,
    };
    chat.at(2.2, 0, asked).at(3.2, 0, answered);
    let helper = What::Helper {
        call: "rn_1/b".into(),
        kind: "review".into(),
        model: "mock/two".into(),
        label: "read it all".into(),
    };
    chat.at(2.3, 9, helper)
        .at(2.4, 9, request("rn_1.1@9", "rn_1", 1, 0, &["ms_h"]))
        .at(2.8, 9, reply("rn_1.1@9"))
        .at(2.9, 9, tool("rn_1/a@9", "rn_1.1@9", "read_file"))
        .at(3.0, 9, ended("rn_1/a@9", End::Failed));
    let over = What::HelperEnd {
        state: End::Failed,
        code: Some("limit".into()),
    };
    chat.at(3.1, 9, over)
        .at(3.1, 0, ended("rn_1/b", End::Failed));
    let ran = What::Command {
        id: "rn_1/a".into(),
        place: "sandbox".into(),
        about: "".into(),
        since: 3_250_000,
        at: None,
        exit: Some(0),
        cpu_us: Some(1000),
        peak: Some(4096),
    };
    chat.at(3.9, 0, ran).at(4.0, 0, ended("rn_1/a", End::Done));
    let files = What::Files {
        run: "rn_1".into(),
        after: Some("rn_1/a".into()),
        commit: None,
        changed: vec![Change(
            "a.txt".into(),
            Held::Gone,
            Held::Git("d1".into()),
            None,
            Some(0o644),
        )],
        doubt: Vec::new(),
    };
    let more = request("rn_1.2", "rn_1", 2, 1, &["ms_reply", "ms_results"]);
    chat.at(4.1, 0, files)
        .at(4.2, 0, more)
        .at(5.0, 0, reply("rn_1.2"));
    let end = What::TurnEnd {
        run: "rn_1".into(),
        state: End::Done,
        code: None,
    };
    chat.at(5.1, 0, end);
}

/// The messages that a request was sent with, all of them.
fn sent(chat: &Chat, index: &Index, request: i64) -> Vec<Sent> {
    let carried = index.carried(&chat.store, request).unwrap().unwrap();
    assert!(carried.is_recorded());
    index.messages(&carried, 0, u64::MAX).unwrap()
}

fn all(index: &Index) -> Vec<Event> {
    index.list(&Filter::default(), 0, 100_000).unwrap().events
}

fn shown(event: &Event) -> String {
    let end = event
        .end
        .map_or("...".into(), |end| format!("{}", end / 100_000));
    format!(
        "{:?} {} {}-{end} {:?}",
        event.kind,
        event.name,
        event.start / 100_000,
        event.state
    )
}

fn one<'a>(events: &'a [Event], kind: Kind, name: &str) -> &'a Event {
    let mut found = events
        .iter()
        .filter(|event| event.kind == kind && event.name == name);
    let first = found.next().unwrap_or_else(|| panic!("no {kind:?} {name}"));
    assert!(found.next().is_none(), "more than one {kind:?} {name}");
    first
}

#[test]
fn the_index_can_be_read_by_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let folder = chat.folder.clone();
    let see = |when: &str| {
        let files = std::fs::read_dir(&folder).unwrap().flatten();
        let index = files.filter(|file| file.file_name().to_str().unwrap().starts_with(FILE));
        let mut count = 0;
        for file in index {
            let mode = file.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{when}: {:?}", file.file_name());
            count += 1;
        }
        count
    };
    let mut index = Index::open(&chat.folder, &chat.take).unwrap();
    assert_eq!(see("while it is made"), 1);
    while index.catch_up(&chat.store).unwrap().is_behind {}
    chat.at(9.0, 0, turn("rn_9"));
    chat.save();
    index.catch_up(&chat.store).unwrap();
    assert!(see("with what SQLite keeps beside it") > 1);
}

#[test]
fn a_turn_becomes_spans_with_their_parents() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let events = all(&chat.index());
    let texts: Vec<String> = events.iter().map(shown).collect();
    assert_eq!(
        texts,
        [
            "Message normal 11-11 Done",
            "Turn  11-51 Done",
            "Request mock/one 12-20 Done",
            "Tool execute_command 21-40 Done",
            "Tool delegate_task 21-31 Failed",
            "Ask  22-32 Done",
            "Helper review 23-31 Failed",
            "Request mock/one 24-28 Done",
            "Tool read_file 29-30 Failed",
            "Command sandbox 32-39 Done",
            "Files  41-41 Done",
            "Request mock/one 42-50 Done",
        ]
    );
    let parent = |event: &Event| {
        let id = event.parent.unwrap();
        let parent = events.iter().find(|event| event.id == id).unwrap();
        format!("{:?} {}", parent.kind, parent.name)
    };
    let of = |kind, name| parent(one(&events, kind, name));
    assert_eq!(of(Kind::Turn, ""), "Message normal");
    assert_eq!(of(Kind::Tool, "execute_command"), "Request mock/one");
    assert_eq!(of(Kind::Ask, ""), "Tool execute_command");
    assert_eq!(of(Kind::Command, "sandbox"), "Tool execute_command");
    assert_eq!(of(Kind::Files, ""), "Tool execute_command");
    assert_eq!(of(Kind::Helper, "review"), "Tool delegate_task");
    assert_eq!(parent(&events[7]), "Helper review");
    assert_eq!(parent(&events[8]), "Request mock/one");
    assert_eq!(events[8].parent, Some(events[7].id));
    assert_eq!(parent(&events[11]), "Turn ");
    assert_eq!(events[2].label, "I look at both files.");
    assert!(events.iter().all(|event| event.turn == Some(events[1].id)));
}

#[test]
fn what_happens_at_once_has_a_row_of_its_own() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let events = all(&chat.index());
    let row = |kind, name: &str| one(&events, kind, name).row;
    assert_eq!(row(Kind::Tool, "execute_command"), 0);
    assert_eq!(row(Kind::Tool, "delegate_task"), 1);
    assert_eq!(row(Kind::Tool, "read_file"), 2);
    // The rows are free again for what comes later.
    assert_eq!((events[7].row, events[11].row), (0, 0));
    assert_eq!(events[8].lane, Lane::Tools);
}

#[test]
fn reading_piece_by_piece_gives_the_same_as_reading_it_at_once() {
    let mut chat = chat();
    a_turn(&mut chat);
    let whole = chat.text.clone();
    let lines: Vec<&str> = whole.lines().collect();
    chat.save();
    let at_once = all(&chat.index());
    std::fs::remove_file(chat.folder.join(FILE)).unwrap();
    for count in 1..=lines.len() {
        chat.text = lines[..count].join("\n") + "\n";
        chat.save();
        // Opened anew each time, as after a restart. A lock says that somebody still writes.
        let writer = std::fs::File::open(chat.folder.join(crate::trace::FILE)).unwrap();
        writer.lock().unwrap();
        chat.index();
    }
    assert_eq!(all(&chat.index()), at_once);
}

#[test]
fn a_line_that_is_there_twice_counts_once_wherever_the_reading_stops() {
    let mut chat = chat();
    a_turn(&mut chat);
    let text = chat.text.clone();
    let lines: Vec<&str> = text.lines().collect();
    chat.save();
    let expected = all(&chat.index());
    let write = |lines: &[&str]| {
        let text = lines.join("\n") + "\n";
        std::fs::write(chat.folder.join(crate::trace::FILE), text).unwrap();
    };
    for twice in 1..lines.len() {
        Index::discard(&chat.folder).unwrap();
        // The first reading ends with the line, and the second one begins with it. A lock says that somebody writes.
        write(&lines[..=twice]);
        let writer = std::fs::File::open(chat.folder.join(crate::trace::FILE)).unwrap();
        writer.lock().unwrap();
        chat.index();
        // Nor does a look in between at which nothing is new make it forget.
        chat.index();
        drop(writer);
        write(&[&lines[..=twice], &lines[twice..]].concat());
        assert_eq!(all(&chat.index()), expected, "{}", lines[twice]);
    }
}

#[test]
fn what_a_killed_process_left_open_has_an_unknown_end() {
    let mut chat = chat();
    chat.at(1.1, 0, turn("rn_1"))
        .at(1.2, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(2.0, 0, reply("rn_1.1"))
        .at(2.1, 0, tool("rn_1/a", "rn_1.1", "execute_command"))
        .at(2.5, 0, tool("rn_1/b", "rn_1.1", "read_file"));
    chat.save();
    // While somebody records, they are simply not over yet.
    let file = std::fs::File::open(chat.folder.join(crate::trace::FILE)).unwrap();
    file.lock().unwrap();
    let state = |events: &[Event], name| {
        let event = one(events, Kind::Tool, name);
        (event.state, event.end)
    };
    assert_eq!(state(&all(&chat.index()), "read_file"), (State::Open, None));
    file.unlock().unwrap();
    let events = all(&chat.index());
    let lost = (State::Unknown, Some(2_500_000));
    assert_eq!(state(&events, "read_file"), lost);
    assert_eq!(state(&events, "execute_command"), lost);
    assert_eq!(one(&events, Kind::Turn, "").state, State::Unknown);
}

#[test]
fn the_next_process_shows_where_the_one_before_it_ended() {
    let mut chat = chat();
    let open = |app: &'static str| What::Open {
        pid: 1,
        app: app.into(),
        root: "/work".into(),
    };
    chat.at(1.0, 0, open("1"))
        .at(1.1, 0, turn("rn_1"))
        .at(1.2, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(9.0, 0, open("2"))
        .at(9.1, 0, turn("rn_2"));
    chat.save();
    let events = all(&chat.index());
    let request = one(&events, Kind::Request, "mock/one");
    assert_eq!(
        (request.state, request.end),
        (State::Unknown, Some(1_200_000))
    );
    let begun = one(&events, Kind::Begin, "2");
    assert_eq!((begun.start, begun.state), (9_000_000, State::Unknown));
}

#[test]
fn a_conversation_without_a_recording_is_read_from_the_journal() {
    let chat = chat();
    let run = chat.journaled(5_000, &["read_file", "glob"]);
    let index = chat.index();
    let events = all(&index);
    let texts: Vec<String> = events.iter().map(shown).collect();
    assert_eq!(
        texts,
        [
            "Message normal 50-50 Done",
            "Turn  50-70 Done",
            "Request mock/one 51-56 Done",
            "Tool read_file 57-57 Done",
            "Tool glob 58-58 Done",
        ]
    );
    assert_eq!(events[0].label, "please look");
    assert_eq!(events[1].of.as_deref(), Some(run.as_str()));
    assert_eq!(events[1].parent, Some(events[0].id));
    assert_eq!(events[2].label, "The library first.");
    assert_eq!(events[3].label, "src/lib.rs");
    assert_eq!(events[3].parent, Some(events[2].id));
    assert_eq!(events[4].of.as_deref(), Some("glob-5000"));
    let summary = index.summary().unwrap();
    assert_eq!((summary.turns, summary.recorded), (1, 0));
}

/// A turn is in the journal a moment before its words are, and a page can ask in between.
#[test]
fn a_turn_is_shown_when_its_words_are_known() {
    for is_recorded in [false, true] {
        let mut chat = chat();
        let mut index = chat.index();
        let run = RunId::new();
        chat.store.start_run(&chat.take, &run).unwrap();
        index.catch_up(&chat.store).unwrap();
        assert_eq!(all(&index), []);
        let words = Message::user("please look");
        chat.store.append_message(&chat.take, &words).unwrap();
        if is_recorded {
            chat.at(1.0, 0, turn(run.as_str())).save();
        }
        index.catch_up(&chat.store).unwrap();
        let events = all(&index);
        assert_eq!(events.len(), 2, "{events:#?}");
        assert_eq!(events[0].kind, Kind::Message);
        let title = if is_recorded {
            "find the bug"
        } else {
            "please look"
        };
        assert_eq!([&events[0].label, &events[1].label], [title; 2]);
        assert_eq!(events[1].parent, Some(events[0].id));
    }
    // One that a person's own call began has no words.
    let chat = chat();
    let run = RunId::new();
    chat.store.start_run(&chat.take, &run).unwrap();
    let intent = ToolIntent {
        call_id: "own".into(),
        tool: "glob".into(),
        input_hash: "i".into(),
        effect: Effect::ReadOnly,
    };
    chat.store.tool_intent(&run, &intent).unwrap();
    let kinds: Vec<Kind> = all(&chat.index()).iter().map(|event| event.kind).collect();
    assert_eq!(kinds, [Kind::Turn, Kind::Tool]);
}

#[test]
fn runs_that_were_not_recorded_stand_between_those_that_were() {
    let mut chat = chat();
    let runs = [
        chat.journaled(10_000, &["read_file"]),
        chat.journaled(20_000, &["glob"]),
        chat.journaled(30_000, &["grep"]),
        chat.journaled(40_000, &["read_file"]),
    ];
    for (n, at) in [(0, 10.0), (2, 30.0)] {
        let run = runs[n].as_str();
        let id = format!("{run}.1");
        chat.at(at, 0, turn(run))
            .at(at + 0.1, 0, request(&id, run, 1, 0, &["ms_1"]))
            .at(at + 0.6, 0, reply(&id));
        let end = What::TurnEnd {
            run: run.into(),
            state: End::Done,
            code: None,
        };
        chat.at(at + 2.0, 0, end);
    }
    chat.save();
    let index = chat.index();
    let events = all(&index);
    let turns: Vec<_> = events
        .iter()
        .filter(|event| event.kind == Kind::Turn)
        .map(|event| event.of.clone().unwrap())
        .collect();
    assert_eq!(turns, runs.map(|run| run.to_string()));
    assert!(events.is_sorted_by_key(|event| event.start), "{events:#?}");
    let summary = index.summary().unwrap();
    assert_eq!((summary.turns, summary.recorded), (4, 2));
    // The recording had no line about the calls of the two recorded runs. The journal has them.
    one(&events, Kind::Tool, "grep");
    assert_eq!(all(&chat.index()), events, "nothing twice");
}

#[test]
fn the_journal_is_believed_about_tokens_and_cost() {
    let mut chat = chat();
    let run = chat.journaled(10_000, &["read_file"]);
    let id = format!("{run}.1");
    // The process was killed before it could write the reply down.
    chat.at(10.0, 0, turn(run.as_str()))
        .at(10.1, 0, request(&id, run.as_str(), 1, 0, &["ms_1"]))
        .at(
            10.3,
            0,
            What::FirstToken {
                id: id.as_str().into(),
            },
        );
    chat.save();
    let index = chat.index();
    let events = all(&index);
    let request = one(&events, Kind::Request, "mock/one");
    assert_eq!(
        (request.state, request.end),
        (State::Done, Some(10_600_000))
    );
    let numbers = index.request(request.id).unwrap().unwrap();
    assert_eq!(numbers.usage, usage(100, 20));
    assert_eq!(numbers.cost, Some(7));
    assert_eq!(numbers.first, Some(10_300_000));
    assert_eq!(numbers.stop.as_deref(), Some("tool_use"));
    assert_eq!(numbers.most, Some(70));
}

#[test]
fn an_index_that_cannot_be_read_is_made_again() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let events = all(&chat.index());
    let file = chat.folder.join(FILE);
    std::fs::write(
        &file,
        "this is no database, and long enough to be looked at",
    )
    .unwrap();
    assert_eq!(all(&chat.index()), events);
    let other = rusqlite::Connection::open(&file).unwrap();
    other
        .execute(
            "UPDATE about SET value = 'of another time' WHERE name = 'version'",
            (),
        )
        .unwrap();
    drop(other);
    assert_eq!(all(&chat.index()), events);
    // Another recording in the place of the one that was read.
    chat.text = chat.text.replacen("\"made\":1", "\"made\":2", 1);
    chat.at(6.0, 0, turn("rn_2"));
    chat.save();
    assert_eq!(all(&chat.index()).len(), events.len() + 2);
}

#[test]
fn an_index_takes_its_place_when_it_has_everything() {
    let mut chat = chat();
    let calls = 10_000;
    asked::crowded(&mut chat, calls);
    let files = || {
        let names = std::fs::read_dir(&chat.folder).unwrap();
        let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names
            .filter(|name| name.starts_with(FILE))
            .collect::<Vec<_>>()
    };
    let mut index = Index::open(&chat.folder, &chat.take).unwrap();
    assert!(index.catch_up(&chat.store).unwrap().is_behind);
    // What is in it so far can be looked at, and somebody else who comes now makes one of their own.
    let events = index.summary().unwrap().events;
    assert!((1..calls as u64).contains(&events), "{events}");
    assert!(!files().contains(&FILE.to_owned()));
    let whole = all(&chat.index());
    assert_eq!(whole.len(), calls + 3);
    while index.catch_up(&chat.store).unwrap().is_behind {}
    assert_eq!(all(&index), whole);
    drop(index);
    assert!(
        files().iter().all(|name| !name.contains(".db.")),
        "{:?}",
        files()
    );
    // One that was given up leaves nothing behind.
    Index::discard(&chat.folder).unwrap();
    drop(Index::open(&chat.folder, &chat.take).unwrap());
    assert_eq!(files(), [""; 0]);
}

#[test]
fn an_index_that_could_not_take_its_place_takes_it_later() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let events = all(&chat.index());
    Index::discard(&chat.folder).unwrap();
    let mut index = Index::open(&chat.folder, &chat.take).unwrap();
    // Nothing takes the place of a folder.
    let place = chat.folder.join(FILE);
    std::fs::create_dir(&place).unwrap();
    for _ in 0..2 {
        assert!(index.catch_up(&chat.store).is_err());
        assert_eq!(all(&index), events, "what it has can still be looked at");
    }
    std::fs::remove_dir(&place).unwrap();
    assert!(!index.catch_up(&chat.store).unwrap().is_behind);
    assert!(place.is_file());
    assert_eq!(all(&index), events);

    // It was moved, and then there was no way to open it.
    index.db = Connection::open_in_memory().unwrap();
    chat.at(6.0, 0, turn("rn_2"));
    chat.save();
    assert!(!index.catch_up(&chat.store).unwrap().is_behind);
    assert_eq!(all(&index).len(), events.len() + 2);
}

#[test]
fn a_second_look_finds_the_same_while_the_first_goes_on() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let mut index = Index::open(&chat.folder, &chat.take).unwrap();
    assert!(index.beside().unwrap().is_none(), "it is not whole yet");
    while index.catch_up(&chat.store).unwrap().is_behind {}
    let second = index.beside().unwrap().unwrap();
    assert_eq!(all(&second), all(&index));
    chat.at(60.0, 0, turn("rn_2"));
    chat.save();
    index.catch_up(&chat.store).unwrap();
    assert_eq!(all(&second), all(&index));
    drop(second);
    assert_eq!(all(&index).last().unwrap().kind, Kind::Turn);
    // Another recording takes the place of this one. While it is read, what is in the old index is of no use.
    chat.text = chat.text.replacen("\"made\":1", "\"made\":2", 1);
    asked::crowded(&mut chat, 10_000);
    assert!(index.catch_up(&chat.store).unwrap().is_behind);
    assert!(index.beside().unwrap().is_none());
}
