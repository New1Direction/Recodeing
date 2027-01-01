//! What went wrong, found by itself.

use super::*;
use crate::index::{Finding, Wrong};

const LATER: u64 = 1_000 * S;

fn findings(index: &mut Index) -> Vec<Finding> {
    while index.search(LATER).unwrap() {}
    index.findings(0, 1_000, LATER).unwrap()
}

/// What was found, each with the name of the event and how much of it there was.
fn told(index: &mut Index) -> Vec<(Wrong, String, u64)> {
    let found = findings(index);
    let one = |finding: Finding| {
        let event = index.event(finding.event).unwrap().unwrap();
        let of = event.of.unwrap_or(event.name);
        (finding.wrong, of, finding.amount)
    };
    found.into_iter().map(one).collect()
}

fn over(run: &str, state: End) -> What<'_> {
    What::TurnEnd {
        run: run.into(),
        state,
        code: None,
    }
}

fn begins(chat: &mut Chat) {
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"));
}

fn call(chat: &mut Chat, at: f64, id: &'static str, label: &'static str, end: What<'_>) {
    let begun = What::Tool {
        id: id.into(),
        request: "rn_1.1".into(),
        name: "execute_command".into(),
        label: label.into(),
        effect: "non_idempotent_effect".into(),
        input: label.into(),
    };
    chat.at(at, 0, begun).at(at + 0.5, 0, end);
}

#[test]
fn a_turn_in_which_all_went_well_has_none() {
    let mut chat = chat();
    begins(&mut chat);
    call(
        &mut chat,
        1.0,
        "rn_1/a",
        "npm test",
        ended("rn_1/a", End::Done),
    );
    chat.at(2.0, 0, over("rn_1", End::Done));
    chat.save();
    assert_eq!(told(&mut chat.index()), []);
}

#[test]
fn failed_calls_checks_and_helpers_are_told_apart() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    assert_eq!(
        told(&mut chat.index()),
        [
            (Wrong::Helper, "mock/two".into(), 1),
            (Wrong::Call, "a".into(), 1),
        ]
    );

    let mut chat = super::chat();
    begins(&mut chat);
    for (n, (id, label, state)) in [
        ("rn_1/a", "npm test", End::Failed),
        ("rn_1/b", "ls nowhere", End::Failed),
        ("rn_1/c", "npm test", End::Done),
    ]
    .into_iter()
    .enumerate()
    {
        call(&mut chat, 1.0 + n as f64, id, label, ended(id, state));
    }
    chat.at(9.0, 0, over("rn_1", End::Done));
    chat.save();
    let mut index = chat.index();
    let found = findings(&mut index);
    let event = |id: &str| index.find(id).unwrap().unwrap().id;
    assert_eq!((found[0].wrong, found[0].event), (Wrong::Check, event("a")));
    assert_eq!(found[0].settled, Some(event("c")), "it passed later");
    assert_eq!((found[1].wrong, found[1].event), (Wrong::Call, event("b")));
    assert_eq!(found[1].settled, None);
    assert_eq!(found.len(), 2);
}

#[test]
fn the_same_failure_again_and_again_is_one_finding() {
    let mut chat = chat();
    begins(&mut chat);
    for (n, id) in ["rn_1/a", "rn_1/b", "rn_1/c"].into_iter().enumerate() {
        call(
            &mut chat,
            1.0 + n as f64,
            id,
            "make it",
            ended(id, End::Failed),
        );
    }
    // Others that fail one after the other, each with something else.
    for (n, id) in ["rn_1/d", "rn_1/e", "rn_1/f", "rn_1/g"]
        .into_iter()
        .enumerate()
    {
        let label = ["one", "two", "three", "four"][n];
        call(&mut chat, 5.0 + n as f64, id, label, ended(id, End::Failed));
    }
    chat.at(20.0, 0, over("rn_1", End::Done));
    chat.save();
    let mut index = chat.index();
    let event = |index: &Index, id: &str| index.find(id).unwrap().unwrap().id;
    let again: Vec<_> = findings(&mut index)
        .into_iter()
        .filter(|finding| finding.wrong != Wrong::Call)
        .map(|finding| (finding.wrong, finding.event, finding.other, finding.amount))
        .collect();
    assert_eq!(
        again,
        [
            (
                Wrong::Repeated,
                event(&index, "c"),
                Some(event(&index, "a")),
                3
            ),
            (
                Wrong::InARow,
                event(&index, "g"),
                Some(event(&index, "a")),
                7
            ),
        ]
    );
}

#[test]
fn what_never_ended_and_what_was_cut_off_is_told() {
    let mut chat = chat();
    begins(&mut chat);
    let deploy = |id: &'static str| What::Tool {
        id: id.into(),
        request: "rn_1.1".into(),
        name: "deploy".into(),
        label: id.into(),
        effect: "non_idempotent_effect".into(),
        input: id.into(),
    };
    let asked = What::Asked {
        id: "rn_1/c".into(),
        about: "deploy it".into(),
    };
    chat.at(1.0, 0, deploy("rn_1/a"))
        // One that only reads can be stopped at any time, and one that waits for an answer has not begun.
        .at(1.0, 0, tool("rn_1/b", "rn_1.1", "read_file"))
        .at(1.0, 0, deploy("rn_1/c"))
        .at(1.1, 0, asked)
        .at(2.0, 0, over("rn_1", End::Stopped));
    chat.save();
    assert_eq!(
        told(&mut chat.index()),
        [
            (Wrong::Interrupted, "rn_1".into(), 1),
            (Wrong::NoResult, "a".into(), 1),
        ]
    );
}

/// Whoever stops the agent knows why its request ended: nothing was wrong with it.
#[test]
fn a_request_that_was_stopped_with_the_turn_is_no_failure() {
    let mut chat = chat();
    begins(&mut chat);
    let cut = What::RequestFailed {
        id: "rn_1.2".into(),
        code: "cancelled".into(),
        cost: None,
    };
    chat.at(2.0, 0, request("rn_1.2", "rn_1", 2, 1, &[]))
        .at(3.0, 0, cut)
        .at(3.0, 0, over("rn_1", End::Stopped));
    chat.save();
    let mut index = chat.index();
    assert_eq!(
        told(&mut index),
        [(Wrong::Interrupted, "rn_1".into(), 1)],
        "one press of a button is one thing that happened"
    );
    let events = all(&index);
    let last = events.iter().rfind(|event| event.kind == Kind::Request);
    let last = last.unwrap();
    assert_eq!((last.state, last.label.as_str()), (State::Stopped, ""));
}

/// The same when only the journal tells of it, and it does not call it a failure later either.
#[test]
fn a_stopped_request_is_no_failure_in_the_journal_either() {
    let chat = chat();
    let run = RunId::new();
    chat.store.start_run(&chat.take, &run).unwrap();
    let start = ModelCallStart {
        channel: Channel::Main,
        model: model(),
        request_hash: "h".into(),
    };
    let call = chat.store.model_call_sent(&run, &start).unwrap();
    let failure = recode_store::ModelCallFailure {
        code: "cancelled".into(),
        message: "model request failed".into(),
        retryable: false,
        cost_micro_usd: None,
    };
    chat.store.model_call_failed(call, &failure).unwrap();
    let stop = StopReason::Cancelled;
    let end = RunOutcome::Finished { stop };
    chat.store.end_run(&run, &end).unwrap();
    let mut index = chat.index();
    let wrong: Vec<_> = findings(&mut index).iter().map(|one| one.wrong).collect();
    assert_eq!(wrong, [Wrong::Interrupted]);
}

#[test]
fn a_request_that_waits_and_waits_is_stalled() {
    let mut chat = chat();
    let first = What::FirstToken {
        id: "rn_1.1".into(),
    };
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(90.0, 0, first)
        .at(91.0, 0, reply("rn_1.1"))
        .at(92.0, 0, over("rn_1", End::Done));
    chat.save();
    let found = told(&mut chat.index());
    assert_eq!(found, [(Wrong::Stalled, "ms_reply".into(), 90 * S)]);

    // One that still waits is only stalled once enough time has passed.
    let mut chat = super::chat();
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]));
    chat.save();
    let writes = std::fs::File::options()
        .append(true)
        .open(chat.folder.join(crate::trace::FILE))
        .unwrap();
    writes.lock().unwrap();
    let mut index = chat.index();
    assert!(!index.search(10 * S).unwrap());
    assert_eq!(index.findings(0, 10, 10 * S).unwrap(), []);
    let late = index.findings(0, 10, 70 * S).unwrap();
    assert_eq!((late[0].wrong, late[0].amount), (Wrong::Stalled, 70 * S));
}

#[test]
fn an_edit_that_somebody_else_got_in_the_way_of_is_a_conflict() {
    let mut chat = chat();
    begins(&mut chat);
    let refused = What::ToolEnd {
        id: "rn_1/a".into(),
        state: End::Failed,
        code: Some("changed_since_read".into()),
        bytes: None,
        cut: false,
        since: None,
        at: None,
    };
    call(&mut chat, 1.0, "rn_1/a", "a.rs", refused);
    chat.at(2.0, 0, over("rn_1", End::Done));
    chat.save();
    assert_eq!(told(&mut chat.index()), [(Wrong::Conflict, "a".into(), 1)]);
}

#[test]
fn messages_that_are_gone_without_a_summary_are_a_loss() {
    for has_summary in [false, true] {
        let mut chat = chat();
        let mut last = request("rn_1.2", "rn_1", 2, 1, &["ms_4"]);
        if let (What::Request { added, .. }, true) = (&mut last, has_summary) {
            added[0].3 = Sort::Summary;
        }
        chat.at(0.0, 0, turn("rn_1"))
            .at(
                0.0,
                0,
                request("rn_1.1", "rn_1", 1, 0, &["ms_1", "ms_2", "ms_3"]),
            )
            .at(1.0, 0, reply("rn_1.1"))
            .at(1.0, 0, last)
            .at(2.0, 0, reply("rn_1.2"))
            .at(2.0, 0, over("rn_1", End::Done));
        chat.save();
        let mut index = chat.index();
        let found = findings(&mut index);
        if has_summary {
            assert_eq!(found, []);
        } else {
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].wrong, found[0].amount), (Wrong::Forgotten, 2));
        }
    }
}

#[test]
fn a_request_that_costs_far_more_than_the_others_is_told() {
    let mut chat = chat();
    chat.at(0.0, 0, turn("rn_1"));
    let ids: Vec<String> = (1..=9).map(|n| format!("rn_1.{n}")).collect();
    for (n, id) in (1u32..).zip(&ids) {
        let cost = if n == 8 { 400_000 } else { 10_000 };
        let said = What::Reply {
            id: id.clone().into(),
            usage: usage(50, 5),
            cost: Some(cost),
            stop: "tool_use".into(),
            message: None,
            label: "".into(),
        };
        let at = f64::from(n);
        chat.at(at, 0, request(id, "rn_1", n, n.min(2) - 1, &["ms_1"]))
            .at(at + 0.5, 0, said);
    }
    chat.at(20.0, 0, over("rn_1", End::Done));
    chat.save();
    let mut index = chat.index();
    let found = findings(&mut index);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].wrong, found[0].amount), (Wrong::Cost, 400_000));
    assert_eq!(index.request(found[0].event).unwrap().unwrap().step, 8);
}

#[test]
fn a_turn_is_searched_once_and_an_open_one_each_time() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let mut index = chat.index();
    let first = findings(&mut index);
    assert!(!index.search(LATER).unwrap());
    assert_eq!(index.findings(0, 1_000, LATER).unwrap(), first);
    // In parts.
    let part = index.findings(0, 1, LATER).unwrap();
    let rest = index.findings(part[0].id, 1_000, LATER).unwrap();
    assert_eq!([part, rest].concat(), first);
}

#[test]
fn a_failed_check_is_told_apart_from_another_call_in_every_language() {
    for (command, wrong) in [
        ("cd app && node --test", Wrong::Check),
        ("./gradlew test", Wrong::Check),
        ("Swift Test", Wrong::Check),
        ("bundle exec rspec", Wrong::Check),
        ("cargo test", Wrong::Check),
        ("node server.mjs", Wrong::Call),
        ("git checkout main", Wrong::Call),
    ] {
        let mut chat = super::chat();
        begins(&mut chat);
        call(
            &mut chat,
            1.0,
            "rn_1/a",
            command,
            ended("rn_1/a", End::Failed),
        );
        chat.at(9.0, 0, over("rn_1", End::Done));
        chat.save();
        let found = findings(&mut chat.index());
        assert_eq!((found.len(), found[0].wrong), (1, wrong), "{command}");
    }
}
