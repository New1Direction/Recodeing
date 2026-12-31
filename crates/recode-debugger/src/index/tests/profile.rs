//! Where the time and the money went.

use super::*;
use crate::index::Doing;

/// The path of the whole conversation: what went on, on which event, and for how many tenths of a second.
fn path(index: &Index, until: u64) -> Vec<(Doing, String, u64)> {
    let profile = index.profile(0, u64::MAX, until).unwrap();
    let step = |step: crate::index::Step| {
        let event = index.event(step.event).unwrap().unwrap();
        let tenths = (step.until - step.from + S / 20) / (S / 10);
        (
            step.what,
            format!("{:?} {}", event.kind, event.name),
            tenths,
        )
    };
    profile.path.unwrap().steps.into_iter().map(step).collect()
}

#[test]
fn the_path_follows_what_took_longest() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let index = chat.index();
    let model = "Request mock/one".to_owned();
    let command = "Tool execute_command".to_owned();
    // The helper was done before the command, so nothing that it did is in the path.
    assert_eq!(
        path(&index, 0),
        [
            (Doing::Own, model.clone(), 1),
            (Doing::FirstWord, model.clone(), 3),
            (Doing::Writing, model.clone(), 5),
            (Doing::Own, command.clone(), 1),
            (Doing::Tool, command.clone(), 1),
            (Doing::Question, "Ask ".into(), 10),
            (Doing::Tool, command, 8),
            (Doing::Own, model.clone(), 2),
            (Doing::FirstWord, model, 8),
            (Doing::Own, "Request mock/one".into(), 1),
        ]
    );
    let profile = index.profile(0, u64::MAX, 0).unwrap();
    let steps = profile.path.unwrap();
    let sum: u64 = steps.sums.iter().map(|(_, time)| time).sum();
    assert_eq!(sum, 4 * S, "it is as long as the turn");
    assert_eq!(profile.busy, 4 * S);
    let mut at = S + S / 10;
    for step in &steps.steps {
        assert_eq!(step.from, at, "without a gap");
        at = step.until;
    }
}

/// A turn that waits for two helpers, of which the second takes longer.
fn helpers(chat: &mut Chat) {
    let helper = |name: &'static str| What::Helper {
        call: "rn_1/a".into(),
        kind: name.into(),
        model: "mock/two".into(),
        label: name.into(),
    };
    let done = || What::HelperEnd {
        state: End::Done,
        code: None,
    };
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"))
        .at(1.0, 0, tool("rn_1/a", "rn_1.1", "delegate_task"))
        .at(1.0, 7, helper("quick"))
        .at(1.0, 8, helper("slow"))
        .at(1.0, 7, request("rn_1.1@7", "rn_1", 1, 0, &["ms_h"]))
        .at(1.0, 8, request("rn_1.1@8", "rn_1", 1, 0, &["ms_i"]))
        .at(2.0, 7, reply("rn_1.1@7"))
        .at(2.0, 7, done())
        .at(3.0, 8, reply("rn_1.1@8"))
        .at(3.0, 8, tool("rn_1/x@8", "rn_1.1@8", "read_file"))
        .at(5.0, 8, ended("rn_1/x@8", End::Done))
        .at(5.0, 8, done())
        .at(6.0, 0, ended("rn_1/a", End::Done));
}

#[test]
fn inside_a_call_the_path_goes_on_with_the_slowest_helper() {
    let mut chat = chat();
    helpers(&mut chat);
    chat.save();
    let index = chat.index();
    let steps = path(&index, 7 * S);
    let steps: Vec<_> = steps.iter().map(|it| (it.0, it.1.as_str(), it.2)).collect();
    assert_eq!(
        steps[..4],
        [
            (Doing::FirstWord, "Request mock/one", 10),
            (Doing::FirstWord, "Request mock/one", 20),
            (Doing::Tool, "Tool read_file", 20),
            (Doing::Tool, "Tool delegate_task", 10),
        ]
    );
    let profile = index.profile(0, u64::MAX, 7 * S).unwrap();
    let agents: Vec<_> = profile
        .agents
        .iter()
        .map(|agent| (agent.name.as_str(), agent.by, agent.count, agent.cost))
        .collect();
    assert_eq!(
        agents,
        [
            ("slow", Some(8), 1, Some(3)),
            ("", Some(0), 1, Some(3)),
            ("quick", Some(7), 1, Some(3))
        ]
    );
    // Each request is counted once.
    assert_eq!(profile.totals.cost, Some(9));
}

#[test]
fn calls_of_one_reply_are_judged_together() {
    let mut chat = chat();
    let waited = What::ToolEnd {
        id: "rn_1/c".into(),
        state: End::Done,
        code: None,
        bytes: None,
        cut: false,
        since: Some(4 * S),
        at: None,
    };
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"))
        .at(1.0, 0, tool("rn_1/a", "rn_1.1", "read_file"))
        .at(1.0, 0, tool("rn_1/b", "rn_1.1", "read_file"))
        .at(1.0, 0, tool("rn_1/c", "rn_1.1", "patch"))
        .at(2.0, 0, ended("rn_1/a", End::Done))
        .at(4.0, 0, ended("rn_1/b", End::Done))
        .at(5.0, 0, waited)
        .at(5.0, 0, request("rn_1.2", "rn_1", 2, 1, &["ms_2"]))
        .at(6.0, 0, reply("rn_1.2"))
        .at(6.0, 0, tool("rn_1/d", "rn_1.2", "read_file"))
        .at(7.0, 0, ended("rn_1/d", End::Failed));
    chat.save();
    let index = chat.index();
    let profile = index.profile(0, u64::MAX, 7 * S).unwrap();
    let together = profile.together.unwrap();
    assert_eq!(
        (together.groups, together.calls),
        (1, 3),
        "one call is no group"
    );
    assert_eq!(
        (together.work, together.wall, together.room),
        (5 * S, 4 * S, 12 * S)
    );
    assert_eq!((profile.waits.queued, profile.waits.queue_time), (1, 3 * S));
    let steps = path(&index, 7 * S);
    let tools: Vec<_> = steps.iter().filter(|step| step.0 == Doing::Tool).collect();
    assert_eq!(tools.len(), 3, "{tools:?}");
    assert_eq!((tools[0].1.as_str(), tools[0].2), ("Tool read_file", 30));
    assert_eq!((tools[1].1.as_str(), tools[1].2), ("Tool patch", 10));
    let tools: Vec<_> = profile
        .tools
        .iter()
        .map(|tool| (tool.name.as_str(), tool.count, tool.failed, tool.time / S))
        .collect();
    assert_eq!(tools, [("read_file", 3, 1, 5), ("patch", 1, 0, 4)]);
}

#[test]
fn what_nobody_reported_stays_unknown_and_a_part_has_its_own_sums() {
    let mut chat = chat();
    let silent = What::Reply {
        id: "rn_2.1".into(),
        usage: Usage::default(),
        cost: None,
        stop: "end_turn".into(),
        message: None,
        label: "".into(),
    };
    let first = What::FirstToken {
        id: "rn_1.1".into(),
    };
    let over = |run: &'static str| What::TurnEnd {
        run: run.into(),
        state: End::Done,
        code: None,
    };
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.5, 0, first)
        .at(2.0, 0, reply("rn_1.1"))
        .at(2.0, 0, over("rn_1"))
        .at(60.0, 0, turn("rn_2"))
        .at(60.0, 0, request("rn_2.1", "rn_2", 1, 1, &["ms_2"]))
        .at(61.0, 0, silent)
        .at(61.0, 0, over("rn_2"));
    chat.save();
    let index = chat.index();
    let all = index.profile(0, u64::MAX, 0).unwrap();
    assert_eq!(all.busy, 2 * S, "the time between turns does not count");
    assert_eq!((all.totals.input, all.totals.without_cost), (Some(50), 1));
    assert_eq!(
        (all.totals.without_tokens, all.models[0].without_tokens),
        (1, 1)
    );
    let first_word = all.first_word.unwrap();
    assert_eq!((first_word.count, first_word.median), (1, S / 2));
    let last = index.profile(59 * S, 62 * S, 0).unwrap();
    assert_eq!((last.totals.requests, last.totals.input), (1, None));
    assert_eq!((last.models[0].input, last.models[0].cost), (None, None));
    assert_eq!((last.first_word, last.writing), (None, None));
    let half = index.profile(60 * S, 60 * S + S / 2, 0).unwrap();
    assert_eq!(half.busy, S / 2);
    let nothing = index.profile(10 * S, 20 * S, 0).unwrap();
    assert_eq!(nothing.busy, 0);
    assert!(nothing.models.is_empty() && nothing.path.unwrap().steps.is_empty());
}

#[test]
fn the_same_call_again_is_found() {
    let chat = chat();
    chat.journaled(1_000, &["read_file", "search_code"]);
    chat.journaled(5_000, &["read_file"]);
    let index = chat.index();
    let profile = index.profile(0, u64::MAX, 0).unwrap();
    let repeated: Vec<_> = profile
        .repeated
        .iter()
        .map(|it| {
            (
                it.tool.as_str(),
                it.label.as_str(),
                it.count,
                it.is_same_answer,
            )
        })
        .collect();
    // The journal has no digest of these answers, so nobody knows whether they are the same.
    assert_eq!(repeated, [("read_file", "src/lib.rs", 2, None)]);
}

#[test]
fn answers_of_the_same_call_are_compared() {
    for (second, is_same) in [("one", true), ("two", false)] {
        let chat = chat();
        let run = RunId::new();
        chat.store.start_run(&chat.take, &run).unwrap();
        for (id, output) in [("a", "one"), ("b", second)] {
            let intent = ToolIntent {
                call_id: id.into(),
                tool: "read_file".into(),
                input_hash: "i".into(),
                effect: Effect::ReadOnly,
            };
            chat.store.tool_intent(&run, &intent).unwrap();
            let result = ToolResult {
                output_hash: Some(output.into()),
                ..ToolResult::default()
            };
            chat.store.tool_result(&run, id, &result).unwrap();
        }
        let profile = chat.index().profile(0, u64::MAX, 0).unwrap();
        assert_eq!(profile.repeated[0].is_same_answer, Some(is_same));
    }
}

#[test]
fn how_much_room_it_takes_is_told() {
    let mut chat = chat();
    a_turn(&mut chat);
    chat.save();
    let disk = chat.index().disk();
    assert_eq!(disk.recording, chat.text.len() as u64);
    assert!(disk.index > 0);
    assert_eq!((disk.texts, disk.contents), (0, 0));
}
