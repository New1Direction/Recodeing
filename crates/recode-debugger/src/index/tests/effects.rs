//! What putting the files back does not undo.

use super::*;

/// A call that began at `at` seconds, ran in `place` when it is one, and ended in `state`.
fn call(
    chat: &mut Chat,
    at: f64,
    id: &'static str,
    (name, label): (&'static str, &'static str),
    effect: &'static str,
    place: Option<&'static str>,
    state: End,
) {
    let begun = What::Tool {
        id: id.into(),
        request: "rn_1.1".into(),
        name: name.into(),
        label: label.into(),
        effect: effect.into(),
        input: "i".into(),
    };
    chat.at(at, 0, begun);
    if let Some(place) = place {
        let ran = What::Command {
            id: id.into(),
            place: place.into(),
            about: "".into(),
            since: ((at + 0.1) * S as f64) as u64,
            at: None,
            exit: Some(0),
            cpu_us: None,
            peak: None,
        };
        chat.at(at + 0.2, 0, ran);
    }
    chat.at(at + 0.3, 0, ended(id, state));
}

fn told(index: &Index, from: i64) -> Vec<(String, Reach)> {
    let beyond = index.beyond(from, 100).unwrap().into_iter();
    beyond.map(|it| (it.event.label, it.reach)).collect()
}

const WRITES: &str = "non_idempotent_effect";
const AGAIN: &str = "idempotent_effect";

#[test]
fn only_what_could_reach_further_than_the_project_is_told() {
    let mut chat = chat();
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.2, 0, reply("rn_1.1"));
    let run = ("execute_command", "make");
    let push = ("execute_command", "git push");
    let get = ("execute_command", "curl");
    let old = ("execute_command", "old");
    let mail = ("mcp__mail__send", "to the team");
    let chart = ("use_riff_tool", "make_chart");
    let trial = ("use_riff_tool", "run_trial");
    let c = &mut chat;
    call(c, 2.0, "rn_1/a", run, WRITES, Some("sandbox"), End::Done);
    call(c, 3.0, "rn_1/b", get, WRITES, Some("online"), End::Done);
    call(c, 4.0, "rn_1/c", push, WRITES, Some("outside"), End::Failed);
    call(c, 5.0, "rn_1/d", old, WRITES, None, End::Done);
    call(c, 6.0, "rn_1/e", mail, AGAIN, None, End::Done);
    call(c, 7.0, "rn_1/f", chart, WRITES, None, End::Done);
    call(c, 8.0, "rn_1/g", trial, WRITES, None, End::Done);
    let file = ("write_file", "a.txt");
    call(c, 9.0, "rn_1/h", file, AGAIN, None, End::Done);
    let look = ("mcp__mail__list", "all");
    call(c, 10.0, "rn_1/i", look, "read_only", None, End::Done);
    chat.save();
    let index = chat.index();
    let expected = [
        ("curl", Reach::Network),
        ("git push", Reach::Computer),
        ("old", Reach::Unknown),
        ("to the team", Reach::Service),
        ("run_trial", Reach::Unknown),
    ];
    let expected = expected.map(|(label, reach)| (label.to_owned(), reach));
    assert_eq!(told(&index, 0), expected);
    let events = all(&index);
    let push = events.iter().find(|event| event.label == "git push");
    let push = push.unwrap().id;
    assert_eq!(told(&index, push), expected[1..], "from an event on");
    assert_eq!(index.beyond(0, 2).unwrap().len(), 2, "at most so many");
}

#[test]
fn what_was_not_allowed_or_never_ran_did_nothing() {
    let mut chat = chat();
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.2, 0, reply("rn_1.1"));
    let deploy = ("mcp__cloud__deploy", "live");
    call(&mut chat, 2.0, "rn_1/a", deploy, WRITES, None, End::Refused);
    let begun = What::Tool {
        id: "rn_1/b".into(),
        request: "rn_1.1".into(),
        name: "mcp__cloud__deploy".into(),
        label: "live".into(),
        effect: WRITES.into(),
        input: "i".into(),
    };
    let not_run = What::ToolEnd {
        id: "rn_1/b".into(),
        state: End::Stopped,
        code: Some("not_run".into()),
        bytes: None,
        cut: false,
        since: None,
        at: None,
    };
    chat.at(3.0, 0, begun).at(3.1, 0, not_run);
    // One that was stopped while it ran may have done something.
    call(&mut chat, 4.0, "rn_1/c", deploy, WRITES, None, End::Stopped);
    chat.save();
    let index = chat.index();
    assert_eq!(told(&index, 0), [("live".to_owned(), Reach::Service)]);
    assert_eq!(index.beyond(0, 9).unwrap()[0].event.state, State::Stopped);
}
