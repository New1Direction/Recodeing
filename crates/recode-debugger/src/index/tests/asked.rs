//! What the index answers when it is asked.

use super::*;

/// Many short calls in one turn, some of them failed.
pub(super) fn crowded(chat: &mut Chat, calls: usize) {
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"));
    for n in 0..calls {
        let id = format!("rn_1/c{n}");
        let at = 2.0 + n as f64 / 100.0;
        let state = if n % 100 == 99 {
            End::Failed
        } else {
            End::Done
        };
        chat.at(at, 0, tool(&id, "rn_1.1", "read_file"))
            .at(at + 0.005, 0, ended(&id, state));
    }
    chat.save();
}

#[test]
fn a_window_has_what_is_in_it_and_what_reaches_into_it() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let window = index.window(2 * S + 950_000, 3 * S + 50_000, 1000).unwrap();
    let names: Vec<String> = window.events.iter().map(shown).collect();
    assert_eq!(
        names,
        [
            "Turn  11-51 Done",
            "Tool execute_command 21-40 Done",
            "Tool delegate_task 21-31 Failed",
            "Ask  22-32 Done",
            "Helper review 23-31 Failed",
            "Tool read_file 29-30 Failed",
        ]
    );
    assert!(window.crowds.is_empty());
}

#[test]
fn a_crowded_window_is_summed_up_and_loses_nothing() {
    let mut chat = chat();
    crowded(&mut chat, 5_000);
    let index = chat.index();
    let window = index.window(0, 100 * S, 500).unwrap();
    assert!(window.events.len() < 20, "{}", window.events.len());
    assert!(window.crowds.len() <= 500, "{}", window.crowds.len());
    let sum = |of: fn(&Crowd) -> u64| window.crowds.iter().map(of).sum::<u64>();
    assert_eq!(sum(|crowd| crowd.count), 5_000);
    assert_eq!(sum(|crowd| crowd.failed), 50);
    assert_eq!(sum(|crowd| crowd.busy), 5_000 * 5_000);
    // Closer up, each call is there by itself.
    let close = index.window(10 * S, 11 * S, 500).unwrap();
    assert!(close.crowds.is_empty());
    assert!(
        (100..110).contains(&close.events.len()),
        "{}",
        close.events.len()
    );
}

#[test]
fn failures_are_found_in_both_directions() {
    let mut chat = chat();
    crowded(&mut chat, 1_000);
    let index = chat.index();
    let of = |event: Option<Event>| event.and_then(|event| event.of);
    let failed = Filter {
        states: vec![State::Failed, State::Unknown],
        ..Filter::default()
    };
    let first = index.next(0, &failed).unwrap().unwrap();
    // The turn was cut off, and is a failure too.
    assert_eq!(first.kind, Kind::Turn);
    let second = index.next(first.id, &failed).unwrap().unwrap();
    assert_eq!(second.of.as_deref(), Some("c99"));
    let third = index.next(second.id, &failed).unwrap().unwrap();
    assert_eq!(third.of.as_deref(), Some("c199"));
    assert_eq!(
        of(index.previous(third.id, &failed).unwrap()).as_deref(),
        Some("c99")
    );
    assert_eq!(index.previous(first.id, &failed).unwrap(), None);
    let last = index.next(second.id + 10_000, &failed).unwrap();
    assert_eq!(last, None);
}

#[test]
fn a_list_is_filtered_and_comes_in_pages() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let names = |filter: Filter| -> Vec<String> {
        let list = index.list(&filter, 0, 100).unwrap();
        assert_eq!(list.next, None);
        list.events.iter().map(shown).collect()
    };
    let of_helper = Filter {
        by: vec![9],
        ..Filter::default()
    };
    assert_eq!(names(of_helper).len(), 3);
    let failed_tools = Filter {
        kinds: vec![Kind::Tool],
        states: vec![State::Failed],
        ..Filter::default()
    };
    assert_eq!(
        names(failed_tools),
        [
            "Tool delegate_task 21-31 Failed",
            "Tool read_file 29-30 Failed"
        ]
    );
    let text = Filter {
        text: "READ_".into(),
        ..Filter::default()
    };
    assert_eq!(names(text), ["Tool read_file 29-30 Failed"]);
    let named = Filter {
        names: vec!["delegate_task".into()],
        ..Filter::default()
    };
    assert_eq!(names(named), ["Tool delegate_task 21-31 Failed"]);
    let first = index.list(&Filter::default(), 0, 5).unwrap();
    assert_eq!(first.events.len(), 5);
    let rest = index
        .list(&Filter::default(), first.next.unwrap(), 100)
        .unwrap();
    assert_eq!(rest.events.len(), 7);
    assert!(rest.events[0].id > first.events[4].id);
}

#[test]
fn a_list_is_read_backwards_too() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let ids = |events: &[Event]| -> Vec<i64> { events.iter().map(|event| event.id).collect() };
    let whole = ids(&index.list(&Filter::default(), 0, 100).unwrap().events);
    let last = index.list_before(&Filter::default(), i64::MAX, 5).unwrap();
    assert_eq!(ids(&last.events), whole[whole.len() - 5..]);
    let rest = index
        .list_before(&Filter::default(), last.next.unwrap(), 100)
        .unwrap();
    assert_eq!(ids(&rest.events), whole[..whole.len() - 5]);
    assert_eq!(rest.next, None);
    let tools = Filter {
        kinds: vec![Kind::Tool],
        ..Filter::default()
    };
    let forwards = ids(&index.list(&tools, 0, 100).unwrap().events);
    let one = index.list_before(&tools, i64::MAX, 1).unwrap();
    assert_eq!(ids(&one.events), forwards[forwards.len() - 1..]);
    let before = index.list_before(&tools, one.events[0].id, 100).unwrap();
    assert_eq!(ids(&before.events), forwards[..forwards.len() - 1]);
}

#[test]
fn a_call_and_a_message_are_found_by_the_names_the_conversation_has_for_them() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    assert_eq!(index.find("a").unwrap().unwrap().name, "execute_command");
    assert_eq!(index.find("ms_1").unwrap().unwrap().kind, Kind::Message);
    assert_eq!(index.find("ms_reply").unwrap().unwrap().kind, Kind::Request);
    assert_eq!(index.find("no such thing").unwrap(), None);
}

/// What the agent had said when its request broke off is saved as a message of its own, in the middle of the turn.
#[test]
fn an_answer_that_broke_off_is_not_taken_for_words_of_the_person() {
    let mut chat = chat();
    let steering = Message::user("look there, too").with_kind(MessageKind::PunchIn);
    let half = Message::assistant(vec![Block::text("The first half")]);
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]));
    for (at, message, kind) in [(1.2, &steering, "punch_in"), (1.3, &half, "normal")] {
        chat.store.append_message(&chat.take, message).unwrap();
        let said = What::Message {
            id: message.id.as_str().into(),
            kind: kind.into(),
            label: message.text().into(),
        };
        chat.at(at, 0, said);
    }
    chat.save();
    let index = chat.index();
    let events = all(&index);
    let said = events.iter().filter(|event| event.kind == Kind::Message);
    let said: Vec<_> = said
        .map(|event| (event.lane, event.name.as_str(), event.label.as_str()))
        .collect();
    let wanted = [
        (Lane::You, "normal", "find the bug"),
        (Lane::You, "punch_in", "look there, too"),
        (Lane::Agent, "unfinished_reply", "The first half"),
    ];
    assert_eq!(said, wanted);
    let found = index.find(half.id.as_str()).unwrap().unwrap();
    assert_eq!(found.name, "unfinished_reply");
}

#[test]
fn of_calls_with_the_same_id_the_last_one_is_found_as_the_conversation_shows_it() {
    let mut chat = chat();
    a_turn(&mut chat);
    let ends = What::TurnEnd {
        run: "rn_2".into(),
        state: End::Done,
        code: None,
    };
    chat.at(6.0, 0, turn("rn_2"))
        .at(6.1, 0, request("rn_2.1", "rn_2", 1, 0, &["ms_2"]))
        .at(6.2, 0, reply("rn_2.1"))
        .at(6.3, 0, tool("rn_2/b", "rn_2.1", "read_file"))
        .at(6.4, 0, ended("rn_2/b", End::Done))
        .at(6.5, 0, ends);
    chat.save();
    let index = chat.index();
    let found = |id: &str| index.find(id).unwrap().unwrap();
    assert_eq!(found("b").name, "read_file");
    // What a helper called so is not in the conversation, and the helper itself is no call.
    assert_eq!(
        (found("a").name.as_str(), found("a").by),
        ("execute_command", 0)
    );
    drop(index);
    let mut chat = super::chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let started = index.find("b").unwrap().unwrap();
    assert_eq!(
        (started.name.as_str(), started.kind),
        ("delegate_task", Kind::Tool)
    );
}

#[test]
fn how_much_there_is_is_known_without_the_rest() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let summary = index.summary().unwrap();
    let size = index.size().unwrap();
    assert_eq!(size.events, all(&index).len() as u64);
    assert_eq!(size.events, summary.events);
    assert_eq!(size.failures, summary.failures);
    assert!(size.failures > 0);
    assert_eq!(size.lanes, summary.lanes);
    assert!(!size.is_open);
    assert_eq!(size.last, 5_100_000);
    assert_eq!(chat.empty().size().unwrap(), Size::default());
}

#[test]
fn a_request_has_the_messages_it_was_sent_with() {
    let mut chat = chat();
    a_turn(&mut chat);
    // After a cut the conversation goes on from a summary.
    chat.at(6.0, 0, turn("rn_2"))
        .at(
            6.1,
            0,
            request("rn_2.1", "rn_2", 1, 0, &["ms_summary", "ms_results"]),
        )
        .at(6.2, 0, request("rn_2.2", "rn_2", 2, 2, &["ms_more"]))
        .at(6.3, 0, request("rn_2.3", "rn_2", 3, 1, &["ms_other"]));
    chat.save();
    let index = chat.index();
    let requests: Vec<i64> = all(&index)
        .iter()
        .filter(|event| event.kind == Kind::Request)
        .map(|event| event.id)
        .collect();
    let sent = |n: usize| -> Vec<String> {
        let sent = super::sent(&chat, &index, requests[n]);
        sent.iter().map(|sent| sent.message.clone()).collect()
    };
    assert_eq!(sent(0), ["ms_1"]);
    assert_eq!(sent(1), ["ms_h"], "a helper has a conversation of its own");
    assert_eq!(sent(2), ["ms_1", "ms_reply", "ms_results"]);
    assert_eq!(sent(3), ["ms_summary", "ms_results"]);
    assert_eq!(sent(4), ["ms_summary", "ms_results", "ms_more"]);
    assert_eq!(sent(5), ["ms_summary", "ms_other"]);
    let first = &super::sent(&chat, &index, requests[0])[0];
    assert_eq!(
        (first.body.digest.as_str(), first.body.bytes),
        ("digest of ms_1", 10)
    );
}

#[test]
fn totals_are_of_the_part_that_was_asked_for() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let whole = index.totals(0, u64::MAX).unwrap();
    assert_eq!(whole.requests, 3);
    assert_eq!((whole.input, whole.output), (Some(150), Some(15)));
    assert_eq!((whole.cost, whole.without_cost), (Some(9), 0));
    assert_eq!(whole.cache_read, None, "nobody reported it");
    assert_eq!(whole.cpu, Some(1000));
    assert_eq!(whole.peak, Some(4096));
    let part = index.totals(2 * S, 3 * S).unwrap();
    assert_eq!((part.requests, part.input), (1, Some(50)));
    let nothing = index.totals(100 * S, 200 * S).unwrap();
    assert_eq!(
        (nothing.requests, nothing.input, nothing.cost),
        (0, None, None)
    );
}

#[test]
fn a_request_without_a_price_makes_the_cost_a_lower_bound() {
    let mut chat = chat();
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.2, 0, reply("rn_1.1"))
        .at(1.3, 0, request("rn_1.2", "rn_1", 2, 1, &[]));
    let failed = What::RequestFailed {
        id: "rn_1.2".into(),
        code: "server_error".into(),
        cost: None,
    };
    chat.at(1.4, 0, failed);
    chat.save();
    let totals = chat.index().totals(0, u64::MAX).unwrap();
    assert_eq!((totals.cost, totals.without_cost), (Some(3), 1));
}

#[test]
fn what_could_not_be_recorded_is_said() {
    let mut chat = chat();
    chat.at(1.0, 0, turn("rn_1"));
    chat.text.push_str("[2000000,0,{\"tool\":{\"id\n");
    chat.text.push_str("[2000000,0,{\"teleported\":{}}]\n");
    chat.at(3.0, 0, What::Lost { count: 4 })
        .at(4.0, 0, What::Full);
    chat.save();
    let index = chat.index();
    let summary = index.summary().unwrap();
    assert_eq!((summary.lost, summary.damaged, summary.unknown), (4, 1, 1));
    assert!(summary.is_full);
    // What a later version wrote is no failure.
    assert_eq!(
        gaps(&index),
        [
            "1000 damaged Unknown: A line of the recording is damaged",
            "1000 later Done: An event of a later version, which is not known here",
            "3000 lost Unknown: 4 events could not be recorded",
            "4000 full Unknown: The recording is full, so nothing more is recorded",
        ]
    );
}

/// What is missing, in the order of the steps: the millisecond, its name, how it counts, and what is said of it.
fn gaps(index: &Index) -> Vec<String> {
    let all = all(index).into_iter();
    let gaps = all.filter(|event| event.kind == Kind::Gap);
    gaps.map(|it| {
        format!(
            "{} {} {:?}: {}",
            it.start / 1_000,
            it.name,
            it.state,
            it.label
        )
    })
    .collect()
}

#[test]
fn what_is_damaged_at_the_beginning_or_the_end_has_its_place_too() {
    let mut chat = chat();
    chat.text = chat.text.replace("\"made\":1", "\"made\":500000");
    chat.text.push_str("##\n###\n");
    chat.at(1.0, 0, turn("rn_1"));
    chat.save();
    let mut index = chat.index();
    let first = "500 damaged Unknown: 2 lines of the recording are damaged";
    assert_eq!(gaps(&index), [first]);

    chat.text.push_str("####\n");
    chat.save();
    index.catch_up(&chat.store).unwrap();
    let last = "1000 damaged Unknown: A line of the recording is damaged";
    assert_eq!(gaps(&index), [first, last]);
    index.catch_up(&chat.store).unwrap();
    assert_eq!(gaps(&index), [first, last], "each is told once");
}

#[test]
fn the_time_nothing_happened_is_known() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.at(5_000.0, 0, turn("rn_2"));
    let end = What::TurnEnd {
        run: "rn_2".into(),
        state: End::Done,
        code: None,
    };
    chat.at(5_003.0, 0, end);
    chat.save();
    let summary = chat.index().summary().unwrap();
    assert_eq!(
        summary.busy,
        [(1_100_000, 5_100_000), (5_000 * S, 5_003 * S)]
    );
}

#[test]
fn a_line_that_is_there_twice_counts_once() {
    let mut chat = chat();
    a_turn(&mut chat);
    let once = {
        chat.save();
        all(&chat.index())
    };
    let lines: Vec<String> = chat.text.lines().map(String::from).collect();
    let (head, events) = lines.split_first().unwrap();
    let twice: Vec<String> = events
        .iter()
        .flat_map(|line| [line.clone(), line.clone()])
        .collect();
    chat.text = format!("{head}\n{}\n", twice.join("\n"));
    chat.save();
    std::fs::remove_file(chat.folder.join(FILE)).unwrap();
    let seen = all(&chat.index());
    assert_eq!(
        seen.iter().map(shown).collect::<Vec<_>>(),
        once.iter().map(shown).collect::<Vec<_>>()
    );
}

/// A command says the same as the call that ran it, and a turn the same as what failed in it.
#[test]
fn each_failure_is_told_once_from_both_sides() {
    let mut chat = chat();
    let command = |id: &'static str, at: f64| What::Command {
        id: id.into(),
        place: "sandbox".into(),
        about: "npm test".into(),
        since: (at * S as f64).round() as u64,
        at: None,
        exit: Some(1),
        cpu_us: None,
        peak: None,
    };
    let end = |run: &'static str, state| What::TurnEnd {
        run: run.into(),
        state,
        code: None,
    };
    // The call failed with its command, and the turn went on.
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.1, 0, reply("rn_1.1"))
        .at(1.2, 0, tool("rn_1/a", "rn_1.1", "execute_command"))
        .at(1.4, 0, command("rn_1/a", 1.3))
        .at(1.5, 0, ended("rn_1/a", End::Failed))
        .at(1.6, 0, end("rn_1", End::Done));
    // Only the command failed, and the turn after it.
    chat.at(2.0, 0, turn("rn_2"))
        .at(2.0, 0, request("rn_2.1", "rn_2", 1, 0, &["ms_1"]))
        .at(2.1, 0, reply("rn_2.1"))
        .at(2.2, 0, tool("rn_2/b", "rn_2.1", "execute_command"))
        .at(2.4, 0, command("rn_2/b", 2.3))
        .at(2.5, 0, ended("rn_2/b", End::Done))
        .at(2.6, 0, end("rn_2", End::Failed));
    // The turn failed on its own.
    chat.at(3.0, 0, turn("rn_3"))
        .at(3.1, 0, end("rn_3", End::Failed));
    // The process was killed.
    chat.at(4.0, 0, turn("rn_4"))
        .at(4.0, 0, request("rn_4.1", "rn_4", 1, 0, &["ms_1"]));
    chat.save();
    let index = chat.index();
    let events = all(&index);
    let bad = |event: &&Event| matches!(event.state, State::Failed | State::Unknown);
    assert_eq!(events.iter().filter(bad).count(), 7);
    let named = |event: Event| (event.id, format!("{:?} {}", event.kind, event.name));
    let mut told = Vec::new();
    while let Some(event) = index
        .next_failure(told.last().map_or(0, |(id, _)| *id))
        .unwrap()
    {
        told.push(named(event));
    }
    let names: Vec<&str> = told.iter().map(|(_, name)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Tool execute_command",
            "Command sandbox",
            "Turn ",
            "Request mock/one"
        ]
    );
    for from in 0..=events.len() as i64 + 1 {
        let next = index.next_failure(from).unwrap().map(named);
        assert_eq!(next, told.iter().find(|(id, _)| *id > from).cloned());
        let previous = index.previous_failure(from).unwrap().map(named);
        assert_eq!(previous, told.iter().rfind(|(id, _)| *id < from).cloned());
    }
}
