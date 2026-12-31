use super::*;

fn group(ceiling_micro_usd: u64, count: u32) -> Group {
    let branch = |n| Branch::new(n, format!("Branch {n}"), "do it".into());
    Group {
        format: FORMAT.into(),
        id: "bg_1".into(),
        project: "/project".into(),
        take: TakeId::new(),
        event: 3,
        turn: 2,
        kind: Kind::Request,
        upto: None,
        made_ms: 1,
        files: Files::Then,
        is_exact: true,
        with_gaps: false,
        ceiling_micro_usd,
        at_once: 4,
        check: None,
        state: GroupState::Working,
        error: None,
        along: Vec::new(),
        missing: Vec::new(),
        has_begun: false,
        left_ms: None,
        branches: (1..=count).map(branch).collect(),
        waits: None,
    }
}

/// Starts the next branch that waits, when there is room for it. The first of all to be told that there is not enough ends.
fn start(group: &mut Group) -> Option<u32> {
    loop {
        let waiting = |branch: &&Branch| branch.state == State::Waiting;
        let n = group.branches.iter().find(waiting)?.n;
        match group.take_on(n, 1) {
            Start::Now => return Some(n),
            Start::Later => return None,
            Start::Never => assert_eq!(group.branch(n).unwrap().state, State::Stopped),
        }
    }
}

fn end(group: &mut Group, n: u32, cost: Option<u64>) {
    let branch = group.branch_mut(n).unwrap();
    (branch.state, branch.cost_micro_usd) = (State::Done, cost);
}

/// As `group`, with branches whose next request can cost up to `next`, and a later one up to `later`.
fn group_of(ceiling: u64, count: u32, next: u64, later: u64) -> Group {
    let mut group = group(ceiling, count);
    for branch in &mut group.branches {
        branch.worst = Some(WorstCase { next, later });
        branch.first_worst = branch.worst;
    }
    group
}

fn limit(group: &Group, n: u32) -> u64 {
    group.branch(n).unwrap().limit_micro_usd.unwrap()
}

fn share(group: &Group, n: u32) -> u64 {
    group.branch(n).unwrap().share_micro_usd.unwrap()
}

#[test]
fn all_limits_together_never_pass_the_ceiling() {
    // Any number that is no round one, so that dividing leaves something over.
    for (ceiling, count, at_once, next, later) in [
        (1_000_003, 30, 4, 0, 0),
        (7, 30, 3, 0, 0),
        (2_000_000, 1, 1, 0, 0),
        (4_500_007, 30, 4, 290_001, 290_001),
        (4_500_007, 30, 4, 290_001, 515_001),
        (600_000, 30, 30, 290_001, 515_001),
        (290_001, 5, 2, 290_001, 515_001),
    ] {
        let mut group = group_of(ceiling, count, next, later);
        let mut at_work = Vec::new();
        let mut held = Vec::new();
        for turn in 0_u64.. {
            while at_work.len() < at_once {
                let Some(n) = start(&mut group) else { break };
                assert!(limit(&group, n) >= next, "it can send a request");
                at_work.push(n);
            }
            held.push(group.branches.iter().map(Branch::held).sum::<u64>());
            let Some(n) = at_work.pop() else { break };
            let limit = limit(&group, n);
            // Some spend all of it, some nothing, and of some nobody knows.
            let cost = [Some(limit), Some(0), Some(limit / 3), None];
            end(&mut group, n, cost[usize::try_from(turn % 4).unwrap()]);
        }
        assert!(held.iter().all(|held| *held <= ceiling), "{held:?}");
        assert!(group.spent() <= ceiling);
        assert!(group.branches.iter().all(|it| it.state.has_ended()));
    }
}

#[test]
fn every_branch_can_spend_its_share_and_has_room_for_a_request_beside_it() {
    // Each of four at once has 0.30 set aside for its next request, and the rest is divided by thirty.
    let mut group = group_of(4_500_000, 30, 300_000, 300_000);
    let begun: Vec<u32> = (0..4).filter_map(|_| start(&mut group)).collect();
    assert_eq!(begun, [1, 2, 3, 4]);
    for n in begun {
        assert_eq!((share(&group, n), limit(&group, n)), (110_000, 410_000));
    }
    // Whatever each of them spends of its share, the others get theirs.
    for n in 1..=30 {
        let share = share(&group, n);
        assert!(share >= 110_000, "branch {n} gets {share}");
        end(&mut group, n, Some(share));
        start(&mut group);
    }
    assert!(group.branches.iter().all(|it| it.state == State::Done));
}

#[test]
fn as_many_work_at_once_as_the_person_wants_when_there_is_enough() {
    for (ceiling, count, at_once) in [(1_000_000, 2, 2), (1_660_000, 5, 4), (4_160_000, 30, 4)] {
        let mut group = group_of(ceiling, count, 100_000, 200_000);
        let begun = (0..at_once).filter_map(|_| start(&mut group)).count();
        assert_eq!(begun, at_once, "of {count} with {ceiling}");
    }
}

/// The page says beforehand what each can spend, so it divides in the same way (`debugger-fork.js`).
#[test]
fn the_first_share_is_what_the_page_says() {
    #[derive(Deserialize)]
    struct Case {
        ceiling: u64,
        count: u32,
        at_once: usize,
        room: u64,
        share: u64,
        why: String,
    }
    let cases = include_str!("../../../../tests/debugger-limits.json");
    for case in serde_json::from_str::<Vec<Case>>(cases).unwrap() {
        let mut group = group_of(case.ceiling, case.count, 1, case.room);
        group.at_once = case.at_once;
        assert_eq!(group.even_share(), case.share, "{}", case.why);
        if case.share > 0 {
            start(&mut group);
            assert_eq!(share(&group, 1), case.share, "{}", case.why);
        }
    }
}

#[test]
fn one_waits_for_what_the_others_do_not_spend() {
    let mut group = group_of(450_000, 2, 290_000, 290_000);
    assert_eq!(start(&mut group), Some(1));
    assert_eq!((share(&group, 1), limit(&group, 1)), (80_000, 370_000));
    // What is left is less than one request can cost, until the first one gives back what it did not spend.
    assert_eq!(group.take_on(2, 1), Start::Later);
    assert_eq!(group.branch(2).unwrap().state, State::Waiting);
    end(&mut group, 1, Some(20_000));
    assert_eq!(start(&mut group), Some(2));
    assert_eq!((share(&group, 2), limit(&group, 2)), (140_000, 430_000));
}

#[test]
fn there_is_room_for_a_chat_that_grows_while_the_limit_allows_it() {
    let mut group = group_of(300_000, 3, 100_000, 250_000);
    assert_eq!(start(&mut group), Some(1));
    assert_eq!((share(&group, 1), limit(&group, 1)), (16_666, 266_666));
    // It needed some of the room that it had. What is left is enough for a chat that does not grow as much.
    end(&mut group, 1, Some(120_000));
    assert_eq!(start(&mut group), Some(2));
    assert_eq!((share(&group, 2), limit(&group, 2)), (80_000, 180_000));
    end(&mut group, 2, Some(100_000));
    assert_eq!(start(&mut group), None);
    assert_eq!(group.branch(3).unwrap().state, State::Stopped);
}

#[test]
fn with_less_than_a_request_can_cost_the_rest_does_not_begin() {
    let mut group = group_of(300_000, 3, 290_000, 290_000);
    assert_eq!(start(&mut group), Some(1));
    end(&mut group, 1, Some(20_000));
    assert_eq!(start(&mut group), None);
    for n in [2, 3] {
        let branch = group.branch(n).unwrap();
        assert_eq!(branch.state, State::Stopped);
        assert_eq!(branch.error.as_deref(), Some(NOT_ENOUGH));
        assert_eq!(branch.limit_micro_usd, None, "it cost nothing");
    }
    assert_eq!(group.spent(), 20_000);
    assert_eq!(group.shown()["has_unknown_cost"], false);
}

#[test]
fn what_a_branch_left_over_goes_to_the_others() {
    let mut group = group(900, 3);
    assert_eq!(start(&mut group), Some(1));
    assert_eq!(share(&group, 1), 300);
    end(&mut group, 1, Some(100));
    assert_eq!(start(&mut group), Some(2));
    assert_eq!(share(&group, 2), 400);
    end(&mut group, 2, None);
    assert_eq!(start(&mut group), Some(3));
    assert_eq!(share(&group, 3), 400, "nobody knows, so all of it counts");
    assert_eq!(group.spent(), 500);
    assert_eq!(group.shown()["has_unknown_cost"], true);
}

#[test]
fn what_an_earlier_try_cost_stays_counted() {
    let mut group = group_of(1_000, 1, 100, 100);
    start(&mut group);
    assert_eq!((share(&group, 1), limit(&group, 1)), (900, 1_000));
    let take = TakeId::new();
    group.branches[0].take = Some(take.clone());
    end(&mut group, 1, Some(300));
    // Its chat is longer now.
    let longer = Some(WorstCase {
        next: 250,
        later: 300,
    });
    group.branches[0].worst = longer;
    group.branches[0].wait_again(false);
    assert_eq!(group.branches[0].earlier, [take]);
    assert_eq!(group.branches[0].worst, group.branches[0].first_worst);
    start(&mut group);
    assert_eq!((group.spent(), limit(&group, 1)), (300, 700));
    group.branches[0].worst = longer;
    end(&mut group, 1, None);
    assert_eq!(group.spent(), 1_000);
    group.branches[0].wait_again(true);
    assert_eq!(group.branches[0].worst, longer);
    assert_eq!(group.at_least(1), 1_250);
    assert_eq!(group.take_on(1, 1), Start::Never);
    assert_eq!(group.shown()["has_unknown_cost"], true);
}

#[test]
fn of_an_interrupted_branch_counts_what_its_chat_says() {
    let mut group = group(1_000, 4);
    for (n, state) in [
        (1, State::Working),
        (2, State::Working),
        (3, State::Preparing),
    ] {
        start(&mut group);
        let branch = group.branch_mut(n).unwrap();
        branch.take = Some(TakeId::new());
        branch.state = state;
        // What was seen of it last, while a request was on its way.
        branch.cost_micro_usd = Some(1);
        branch.before_micro_usd = 100;
    }
    let first = group.branches[0].take.clone();
    group.interrupt(|take| (Some(take) == first.as_ref()).then_some(130));
    let costs = group.branches.iter().map(|branch| branch.cost_micro_usd);
    assert_eq!(costs.collect::<Vec<_>>(), [Some(30), None, Some(0), None]);
    assert_eq!(
        group.spent(),
        30 + 250,
        "the limit stands for what nobody knows"
    );
    assert!(
        group
            .branches
            .iter()
            .all(|it| it.state == State::Interrupted)
    );
    assert_eq!(group.state, GroupState::Interrupted);
}

#[test]
fn how_a_group_ended_is_told_by_its_branches() {
    let ended = |states: &[State]| {
        let mut group = group(1, u32::try_from(states.len()).unwrap());
        for (branch, state) in group.branches.iter_mut().zip(states) {
            branch.state = *state;
        }
        group.ended()
    };
    assert_eq!(ended(&[State::Done, State::Failed]), GroupState::Done);
    assert_eq!(ended(&[State::Failed, State::Failed]), GroupState::Failed);
    assert_eq!(ended(&[State::Done, State::Stopped]), GroupState::Stopped);
    let states = [State::Stopped, State::Interrupted];
    assert_eq!(ended(&states), GroupState::Interrupted);
}

/// Its agent is done, and what is still to come is the check.
fn made(group: &mut Group, n: u32, cost: u64) {
    let branch = group.branch_mut(n).unwrap();
    (branch.state, branch.is_made) = (State::Checking, true);
    branch.cost_micro_usd = Some(cost);
}

#[test]
fn a_branch_that_is_only_checked_holds_no_money() {
    let mut group = group_of(450_000, 2, 290_000, 290_000);
    assert_eq!(start(&mut group), Some(1));
    assert_eq!(group.take_on(2, 1), Start::Later);
    made(&mut group, 1, 20_000);
    assert_eq!(group.spent(), 20_000);
    assert_eq!(start(&mut group), Some(2), "while the first one is checked");
    assert_eq!((share(&group, 2), limit(&group, 2)), (140_000, 430_000));
}

#[test]
fn a_check_that_was_stopped_goes_on_without_money_and_with_all_that_was_made() {
    let mut group = group_of(450_000, 2, 290_000, 290_000);
    group.take_on(1, 1_000);
    group.branches[0].take = Some(TakeId::new());
    group.branches[0].folder = Some("/branch".into());
    made(&mut group, 1, 450_000);
    let branch = &mut group.branches[0];
    (branch.state, branch.ended_ms) = (State::Stopped, Some(4_000));
    branch.said = Some("Done.".into());
    branch.totals = Some(json!({ "cost_micro_usd": 450_000 }));
    branch.files = Some(json!({ "changed": 1 }));
    branch.verdict = Some(json!({ "state": "unknown" }));
    let before = branch.clone();
    branch.wait_again(true);
    let branch = &group.branches[0];
    assert_eq!((branch.state, branch.is_made), (State::Waiting, true));
    assert_eq!(
        (
            &branch.said,
            &branch.totals,
            &branch.files,
            &branch.take,
            &branch.folder
        ),
        (
            &before.said,
            &before.totals,
            &before.files,
            &before.take,
            &before.folder
        )
    );
    assert_eq!(branch.verdict, None);
    // Nothing is left of the ceiling. The other one cannot begin with that, and this one can.
    assert_eq!(group.can_start(2), Start::Never);
    assert_eq!(group.take_on(1, 60_000), Start::Now);
    assert_eq!(limit(&group, 1), 0);
    assert_eq!(group.spent(), 450_000);
    // It worked for three seconds. How long it stood still does not count.
    assert_eq!(
        (group.branches[0].started_ms, group.branches[0].ended_ms),
        (Some(57_000), None)
    );
    group.branches[0].cost_micro_usd = Some(0);
    group.branches[0].state = State::Stopped;
    group.branches[0].wait_again(false);
    let branch = &group.branches[0];
    assert!(!branch.is_made && branch.files.is_none() && branch.started_ms.is_none());
    assert_eq!(group.spent(), 450_000, "what it cost stays counted");
}

#[test]
fn a_check_that_was_interrupted_is_still_to_come() {
    let mut group = group_of(450_000, 1, 290_000, 290_000);
    group.take_on(1, 1);
    made(&mut group, 1, 30);
    group.interrupt(|_| panic!("what it cost is known"));
    let shown = &group.shown()["branches"][0];
    assert_eq!(
        (&shown["state"], &shown["is_made"]),
        (&json!("interrupted"), &json!(true))
    );
    assert_eq!(group.spent(), 30);
}
