//! Where the time and the money went.

use super::*;
use crate::index::profile::MOST_AGENTS;
use crate::index::{Doing, Share};
use std::collections::BTreeMap;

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

/// Three calls at once, of which one waits for another, and then a single one.
fn at_once(chat: &mut Chat) {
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
}

/// Two calls at once, of which the second began a moment later and was done in less than a thousandth of a second.
fn a_moment_later(chat: &mut Chat) {
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.2, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"))
        .at(1.0, 0, tool("rn_1/a", "rn_1.1", "search_code"))
        .at(1.0002, 0, tool("rn_1/b", "rn_1.1", "read_file"))
        .at(1.0005, 0, ended("rn_1/b", End::Done))
        .at(3.0, 0, ended("rn_1/a", End::Done));
}

/// The same with a third call, which began while the first one still ran and took longer.
fn one_beside_another(chat: &mut Chat) {
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"))
        .at(1.0, 0, tool("rn_1/a", "rn_1.1", "search_code"))
        .at(2.0, 0, tool("rn_1/b", "rn_1.1", "patch"))
        .at(3.0, 0, ended("rn_1/a", End::Done))
        .at(5.0, 0, ended("rn_1/b", End::Done));
}

#[test]
fn what_ran_beside_a_longer_call_is_not_in_the_path() {
    let steps_of = |story: fn(&mut Chat)| {
        let mut chat = chat();
        story(&mut chat);
        chat.save();
        path(&chat.index(), 5 * S)
    };
    let search = |tenths| (Doing::Tool, "Tool search_code".to_owned(), tenths);
    assert_eq!(steps_of(a_moment_later)[2..], [search(20)]);
    // The search still ran when the patch began, so the patch did not wait for it.
    assert_eq!(
        steps_of(one_beside_another)[1..],
        [
            (Doing::Own, "Tool patch".to_owned(), 10),
            (Doing::Tool, "Tool patch".to_owned(), 30),
        ]
    );
}

#[test]
fn a_helper_that_never_asked_for_anything_was_waited_for_too() {
    let mut chat = chat();
    let helper = What::Helper {
        call: "rn_1/a".into(),
        kind: "review".into(),
        model: "mock/two".into(),
        label: "read it all".into(),
    };
    let over = What::HelperEnd {
        state: End::Failed,
        code: Some("limit".into()),
    };
    chat.at(0.0, 0, turn("rn_1"))
        .at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.0, 0, reply("rn_1.1"))
        .at(1.0, 0, tool("rn_1/a", "rn_1.1", "delegate_task"))
        .at(1.5, 7, helper)
        .at(3.0, 7, over)
        .at(3.5, 0, ended("rn_1/a", End::Failed));
    chat.save();
    let steps = path(&chat.index(), 4 * S);
    let steps: Vec<_> = steps.iter().map(|it| (it.0, it.1.as_str(), it.2)).collect();
    assert_eq!(
        steps[1..4],
        [
            (Doing::Tool, "Tool delegate_task", 5),
            (Doing::Tool, "Helper review", 15),
            (Doing::Tool, "Tool delegate_task", 5),
        ]
    );
}

/// Also when the part begins or ends in the middle of a step, and when it is as short as a piece of one.
#[test]
fn a_part_of_the_time_has_that_part_of_the_path() {
    let seen = |steps: &[crate::index::Step], from: u64, until: u64| -> Vec<_> {
        let steps = steps
            .iter()
            .filter(|step| step.from < until && step.until > from);
        // What Recodeing did between two steps belongs to the later one, which a part that ends before it does not have.
        let event = |step: &crate::index::Step| (step.what != Doing::Own).then_some(step.event);
        steps
            .map(|step| {
                (
                    step.what,
                    event(step),
                    step.from.max(from),
                    step.until.min(until),
                )
            })
            .collect()
    };
    // Which of two calls the turn waited for in the end is not known before one of them ended.
    type Story = fn(&mut Chat);
    let stories: [(Story, u64); 5] = [
        (a_turn, 0),
        (helpers, 0),
        (at_once, 0),
        (a_moment_later, 0),
        (one_beside_another, 3 * S),
    ];
    for (story, known) in stories {
        let mut chat = chat();
        story(&mut chat);
        chat.save();
        let index = chat.index();
        let whole = index
            .profile(0, u64::MAX, 7 * S)
            .unwrap()
            .path
            .unwrap()
            .steps;
        let tenths = |at: u64| at * S / 10;
        for from in (0..70).step_by(3).map(tenths) {
            for until in (1..72).map(tenths).filter(|until| *until > from) {
                let part = index.profile(from, until, 7 * S).unwrap();
                let path = part.path.unwrap();
                let when = format!("from {from} until {until}");
                if until >= known {
                    assert_eq!(
                        seen(&path.steps, 0, u64::MAX),
                        seen(&whole, from, until),
                        "{when}"
                    );
                }
                let sum: u64 = path.sums.iter().map(|(_, time)| time).sum();
                assert_eq!(sum, part.busy, "{when}");
            }
        }
    }
}

#[test]
fn calls_of_one_reply_are_judged_together() {
    let mut chat = chat();
    at_once(&mut chat);
    chat.save();
    let index = chat.index();
    let profile = index.profile(0, u64::MAX, 7 * S).unwrap();
    let together = profile.together;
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

#[test]
fn of_very_many_agents_the_longest_are_told_and_the_rest_are_summed_up() {
    let mut chat = chat();
    chat.at(0.0, 0, turn("rn_1"));
    // The main agent is always told, also when its one request was the shortest of all.
    chat.at(0.0, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(0.1, 0, reply("rn_1.1"))
        .at(0.1, 0, tool("rn_1/a", "rn_1.1", "delegate_task"));
    let count = MOST_AGENTS as u32 + 30;
    for by in 1..=count {
        let took = 1.0 + f64::from(by);
        let id = format!("rn_1.1@{by}");
        let label = format!("task {by}");
        let helper = What::Helper {
            call: "rn_1/a".into(),
            kind: "review".into(),
            model: "mock/two".into(),
            label: label.into(),
        };
        chat.at(1.0, by, helper)
            .at(1.0, by, request(&id, "rn_1", 1, 0, &["ms_h"]))
            .at(took, by, reply(&id));
    }
    chat.save();
    let index = chat.index();
    let profile = index.profile(0, u64::MAX, 200 * S).unwrap();
    assert_eq!(profile.agents.len(), MOST_AGENTS);
    assert_eq!(profile.agents[0].name, format!("task {count}"));
    assert!(profile.agents.iter().any(|agent| agent.by == Some(0)));
    let more = profile.more_agents.unwrap();
    assert_eq!(more.agents, 31);
    let told: u64 = profile.agents.iter().map(|agent| agent.time).sum();
    let all: u64 = (1..=u64::from(count)).map(|by| by * S).sum();
    assert_eq!(told + more.share.time, all + S / 10);
    let told: u64 = profile.agents.iter().map(|agent| agent.count).sum();
    assert_eq!(told + more.share.count, profile.totals.requests);
    let told: u64 = profile.agents.iter().filter_map(|agent| agent.cost).sum();
    assert_eq!(Some(told + more.share.cost.unwrap()), profile.totals.cost);
}

/// How many there were of each, how many failed, how long they took, and what the requests among them used.
#[derive(Debug, Default, PartialEq)]
struct Sum {
    count: u64,
    failed: u64,
    time: u64,
    input: Option<u64>,
    output: Option<u64>,
    cost: Option<u64>,
    without_tokens: u64,
    without_cost: u64,
}

fn sums(shares: &[Share], name: impl Fn(&Share) -> String) -> BTreeMap<String, Sum> {
    let of = |share: &Share| Sum {
        count: share.count,
        failed: share.failed,
        time: share.time,
        input: share.input,
        output: share.output,
        cost: share.cost,
        without_tokens: share.without_tokens,
        without_cost: share.without_cost,
    };
    shares
        .iter()
        .map(|share| (name(share), of(share)))
        .collect()
}

fn plus(sum: &mut Option<u64>, more: Option<u64>) {
    *sum = more.map_or(*sum, |more| Some(sum.unwrap_or(0) + more));
}

/// The queries read only the ids between which a part lies. Whatever part is asked for, that has to give what a look at
/// every single event gives. Gives how many parts were compared.
fn every_part_has_what_began_in_it(index: &Index, now: u64) -> u32 {
    let events = all(index);
    let mut times: Vec<u64> = events.iter().map(|event| event.start).collect();
    times.extend(events.iter().map(|event| event.start + 1));
    times.extend([0, u64::MAX]);
    let mut looked = 0;
    for from in &times {
        for until in times.iter().filter(|until| *until > from) {
            let within = |event: &&Event| (*from..*until).contains(&event.start);
            let of = |kind: Kind| {
                events
                    .iter()
                    .filter(within)
                    .filter(move |it| it.kind == kind)
            };
            let expected = |kind: Kind, name: fn(&Event) -> String| {
                let mut sums = BTreeMap::<String, Sum>::new();
                for event in of(kind) {
                    let sum = sums.entry(name(event)).or_default();
                    sum.count += 1;
                    sum.failed += u64::from(matches!(event.state, State::Failed | State::Unknown));
                    sum.time += event.end.unwrap_or(now) - event.start;
                    let Some(numbers) = index.request(event.id).unwrap() else {
                        continue;
                    };
                    let Usage { input, output, .. } = numbers.usage;
                    plus(&mut sum.input, input);
                    plus(&mut sum.output, output);
                    plus(&mut sum.cost, numbers.cost);
                    sum.without_tokens += u64::from(input.is_none() && output.is_none());
                    sum.without_cost += u64::from(numbers.cost.is_none());
                }
                sums
            };
            let it = index.profile(*from, *until, now).unwrap();
            let name = |share: &Share| share.name.clone();
            let part = format!("{from} to {until}");
            let tools = expected(Kind::Tool, |event| event.name.clone());
            assert_eq!(sums(&it.tools, name), tools, "{part}");
            let models = expected(Kind::Request, |event| event.name.clone());
            assert_eq!(sums(&it.models, name), models, "{part}");
            let agents = expected(Kind::Request, |event| event.by.to_string());
            let by = |share: &Share| share.by.unwrap().to_string();
            assert_eq!(sums(&it.agents, by), agents, "{part}");
            let requests = models.values().map(|sum| sum.count).sum::<u64>();
            assert_eq!(it.totals.requests, requests, "{part}");
            // What waited: calls for others, and questions for the person.
            let late = |event: &&Event| event.mid.is_some_and(|mid| mid > event.start);
            let queued: Vec<u64> = of(Kind::Tool)
                .filter(late)
                .map(|event| event.mid.unwrap() - event.start)
                .collect();
            let asked: Vec<u64> = of(Kind::Ask)
                .map(|event| event.end.unwrap_or(now) - event.start)
                .collect();
            let waits = (it.waits.questions, it.waits.question_time);
            assert_eq!(waits, (asked.len() as u64, asked.iter().sum()), "{part}");
            let waits = (it.waits.queued, it.waits.queue_time);
            assert_eq!(waits, (queued.len() as u64, queued.iter().sum()), "{part}");
            // Calls that the same reply asked for.
            let mut groups = BTreeMap::<i64, u64>::new();
            for event in of(Kind::Tool) {
                let parent = events.iter().find(|one| Some(one.id) == event.parent);
                if parent.is_some_and(|parent| parent.kind == Kind::Request) {
                    *groups.entry(event.parent.unwrap()).or_default() += 1;
                }
            }
            groups.retain(|_, calls| *calls > 1);
            let together = it.together;
            assert_eq!(
                (together.groups, together.calls),
                (groups.len() as u64, groups.values().sum()),
                "{part}"
            );
            looked += 1;
        }
    }
    looked
}

#[test]
fn a_part_has_exactly_what_began_in_it() {
    let mut chat = chat();
    let run = chat.journaled(10_000, &["grep", "read_file"]);
    chat.journaled(20_000, &["glob"]);
    let run = run.as_str();
    a_turn(&mut chat);
    // The recording knows nothing of the calls of this turn. The journal adds them at its end, after what began later.
    let (one, two) = (format!("{run}.1"), format!("{run}.7"));
    chat.at(10.0, 0, turn(run))
        .at(10.1, 0, request(&one, run, 1, 0, &["ms_1"]))
        .at(10.6, 0, reply(&one))
        .at(11.5, 0, request(&two, run, 7, 0, &["ms_1"]));
    let end = What::TurnEnd {
        run: run.into(),
        state: End::Done,
        code: None,
    };
    chat.at(12.0, 0, end);
    chat.save();
    let index = chat.index();
    let events = all(&index);
    assert!(!events.is_sorted_by_key(|event| event.start), "{events:#?}");
    assert!(every_part_has_what_began_in_it(&index, 30 * S) > 500);
}

/// The same for what is rarer: a reply that tells only half of its tokens, a call that could begin at once although it is
/// noted when it did, and what a killed process left open.
#[test]
fn a_part_has_what_is_only_half_known_too() {
    let mut chat = chat();
    at_once(&mut chat);
    let half = What::Reply {
        id: "rn_1.3".into(),
        usage: Usage {
            output: Some(7),
            ..Usage::default()
        },
        cost: None,
        stop: "tool_use".into(),
        message: None,
        label: "".into(),
    };
    let at_its_time = What::ToolEnd {
        id: "rn_1/e".into(),
        state: End::Done,
        code: None,
        bytes: None,
        cut: false,
        since: Some(9 * S),
        at: None,
    };
    chat.at(8.0, 0, request("rn_1.3", "rn_1", 3, 1, &["ms_3"]))
        .at(9.0, 0, half)
        .at(9.0, 0, tool("rn_1/e", "rn_1.3", "read_file"))
        .at(10.0, 0, at_its_time)
        .at(10.0, 0, request("rn_1.4", "rn_1", 4, 1, &["ms_4"]))
        .at(10.5, 0, tool("rn_1/f", "rn_1.4", "patch"));
    chat.save();
    let index = chat.index();
    assert_eq!(all(&index).last().unwrap().state, State::Unknown);
    let whole = index.profile(0, u64::MAX, 11 * S).unwrap();
    assert_eq!((whole.waits.queued, whole.models[0].failed), (1, 1));
    assert_eq!(whole.models[0].without_tokens, 1, "only the last one");
    assert!(every_part_has_what_began_in_it(&index, 11 * S) > 100);
}

#[test]
fn calls_whose_reply_nobody_knows_are_no_group() {
    let mut chat = chat();
    // The lines of the requests are lost.
    chat.at(0.0, 0, turn("rn_1"))
        .at(1.0, 0, tool("rn_1/a", "rn_1.1", "read_file"))
        .at(2.0, 0, ended("rn_1/a", End::Done))
        .at(3.0, 0, tool("rn_1/b", "rn_1.2", "delegate_task"));
    let helper = What::Helper {
        call: "rn_1/b".into(),
        kind: "review".into(),
        model: "mock/two".into(),
        label: "read it all".into(),
    };
    chat.at(3.0, 7, helper)
        .at(4.0, 7, tool("rn_1/c@7", "rn_1.1@7", "read_file"))
        .at(5.0, 7, ended("rn_1/c@7", End::Done))
        .at(6.0, 7, tool("rn_1/d@7", "rn_1.2@7", "read_file"))
        .at(7.0, 7, ended("rn_1/d@7", End::Done))
        .at(8.0, 0, ended("rn_1/b", End::Done));
    chat.save();
    let together = chat.index().profile(0, u64::MAX, 9 * S).unwrap().together;
    assert_eq!((together.groups, together.calls), (0, 0));
}

/// What a helper still said when its turn was over belongs to that turn, and what the agent does meanwhile to the next.
#[test]
fn a_late_helper_does_not_change_whose_turn_it_is() {
    let mut chat = chat();
    let end = |run: &'static str| What::TurnEnd {
        run: run.into(),
        state: End::Done,
        code: None,
    };
    chat.at(1.0, 0, turn("rn_1"))
        .at(1.1, 0, request("rn_1.1", "rn_1", 1, 0, &["ms_1"]))
        .at(1.5, 0, reply("rn_1.1"))
        .at(1.6, 0, tool("rn_1/a", "rn_1.1", "delegate_task"));
    let helper = What::Helper {
        call: "rn_1/a".into(),
        kind: "review".into(),
        model: "mock/two".into(),
        label: "read it all".into(),
    };
    chat.at(1.7, 9, helper)
        .at(1.8, 9, request("rn_1.1@9", "rn_1", 1, 0, &["ms_h"]))
        .at(1.9, 0, ended("rn_1/a", End::Done))
        .at(2.0, 0, end("rn_1"))
        .at(3.0, 0, turn("rn_2"))
        .at(3.1, 9, reply("rn_1.1@9"))
        .at(3.2, 9, tool("rn_1/b@9", "rn_1.1@9", "read_file"))
        .at(3.2, 9, tool("rn_1/c@9", "rn_1.1@9", "read_file"))
        .at(3.4, 0, request("rn_2.1", "rn_2", 1, 0, &["ms_2"]))
        .at(3.5, 9, ended("rn_1/b@9", End::Done))
        .at(3.7, 9, ended("rn_1/c@9", End::Done))
        .at(3.9, 9, request("rn_1.2@9", "rn_1", 2, 1, &["ms_i"]))
        .at(4.0, 0, end("rn_2"))
        .at(5.0, 9, reply("rn_1.2@9"))
        .at(5.1, 9, tool("rn_1/d@9", "rn_1.2@9", "read_file"))
        .at(5.1, 9, tool("rn_1/e@9", "rn_1.2@9", "patch"))
        .at(5.4, 9, ended("rn_1/d@9", End::Done))
        .at(5.5, 9, ended("rn_1/e@9", End::Done));
    chat.save();
    let index = chat.index();
    let turn = |run: &str| index.find(run).unwrap().unwrap().id;
    for event in all(&index) {
        let own = if event.by == 0 && event.start >= 3 * S {
            "rn_2"
        } else {
            "rn_1"
        };
        assert_eq!(event.turn, Some(turn(own)), "{event:?}");
    }
    assert!(every_part_has_what_began_in_it(&index, 7 * S) > 300);
}

#[test]
fn of_a_very_long_path_the_longest_steps_are_told() {
    let mut chat = chat();
    let turns = 700;
    for n in 0..turns {
        let (run, request_id) = (format!("rn_{n}"), format!("rn_{n}.1"));
        let at = f64::from(n) * 10.0;
        let first = What::FirstToken {
            id: request_id.clone().into(),
        };
        let end = What::TurnEnd {
            run: run.clone().into(),
            state: End::Done,
            code: None,
        };
        // Each turn takes a little longer to write than the one before it.
        let written = at + 2.0 + f64::from(n) / 1_000.0;
        chat.at(at, 0, turn(&run))
            .at(at + 0.1, 0, request(&request_id, &run, 1, 0, &["ms_1"]))
            .at(at + 1.0, 0, first)
            .at(written, 0, reply(&request_id))
            .at(written + 0.2, 0, end);
    }
    chat.save();
    let index = chat.index();
    let profile = index.profile(0, u64::MAX, u64::MAX).unwrap();
    let path = profile.path.unwrap();
    let sum: u64 = path.sums.iter().map(|(_, time)| time).sum();
    assert_eq!(sum, profile.busy, "the sums are of all steps");
    let count = |what: Doing| path.steps.iter().filter(|step| step.what == what).count();
    assert_eq!(path.steps.len(), 2_000);
    assert_eq!((count(Doing::Writing), count(Doing::FirstWord)), (700, 700));
    assert_eq!(count(Doing::Own), 600, "the shortest are left out");
    assert!(path.steps.is_sorted_by_key(|step| step.from));
}
