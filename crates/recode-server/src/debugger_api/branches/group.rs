//! A group of branches: what the person asked for, how far each one is, and what it may spend.
//!
//! # Money
//!
//! The person names one ceiling for the group. A branch gets its share right before it starts: what is left of the ceiling,
//! divided by the branches that have not started. What is left is the ceiling without what earlier ones spent and without
//! the shares of those at work. So all shares together never pass the ceiling.
//!
//! # Limits
//!
//! - Costs are list prices, as everywhere in Recodeing. When nobody knows what a branch cost, its whole share counts.

use recode_core::TakeId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) const FORMAT: &str = "recode-branches@v1";
/// The most branches in a group.
pub(super) const MOST: usize = 30;

/// From which files the branches begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Files {
    /// As they were at the step.
    Then,
    Now,
}

/// What the branches begin before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    /// A message of the person, whose place the instruction takes.
    Message,
    /// A request to the model. The instruction comes after everything that it carried.
    Request,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum GroupState {
    /// The files that all branches begin with are written.
    Preparing,
    Working,
    Done,
    Stopped,
    Failed,
    /// Recodeing ended while it was at work.
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Waiting,
    /// Its folder and its chat are made.
    Preparing,
    Working,
    Checking,
    Done,
    Failed,
    Stopped,
    Interrupted,
}

impl State {
    /// Whether something works on it at this moment.
    pub fn is_at_work(self) -> bool {
        matches!(self, Self::Preparing | Self::Working | Self::Checking)
    }

    pub fn has_ended(self) -> bool {
        !self.is_at_work() && self != Self::Waiting
    }
}

/// What a group waits for before the next branch can start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Waits {
    /// The computer is short of memory.
    Memory,
    /// The disk is nearly full.
    Disk,
    /// Other agents of this dashboard are at work.
    Room,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Group {
    pub format: String,
    pub id: String,
    /// The folder of the project, without links.
    pub project: PathBuf,
    /// The chat that the branches come from.
    pub take: TakeId,
    pub event: i64,
    pub turn: i64,
    pub kind: Kind,
    /// The last message of the chat that the branches have. `None` when they begin without any.
    pub upto: Option<String>,
    pub made_ms: u64,
    pub files: Files,
    pub is_exact: bool,
    /// Whether the person said that files may be missing.
    #[serde(default)]
    pub with_gaps: bool,
    pub ceiling_micro_usd: u64,
    pub at_once: usize,
    pub check: Option<String>,
    pub state: GroupState,
    pub error: Option<String>,
    /// Installed dependencies that the branches have.
    #[serde(default)]
    pub along: Vec<PathBuf>,
    /// Files that belong to the project and that the branches do not have.
    #[serde(default)]
    pub missing: Vec<String>,
    /// Whether the store has the files that the branches begin with.
    #[serde(default)]
    pub has_begun: bool,
    pub branches: Vec<Branch>,
    #[serde(skip)]
    pub waits: Option<Waits>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Branch {
    pub n: u32,
    pub name: String,
    pub instruction: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub without: Vec<String>,
    pub state: State,
    pub error: Option<String>,
    pub take: Option<TakeId>,
    /// Its chats of earlier tries.
    #[serde(default)]
    pub earlier: Vec<TakeId>,
    pub folder: Option<PathBuf>,
    /// The most that this try may spend.
    pub share_micro_usd: Option<u64>,
    /// What this try has cost, when that is known.
    pub cost_micro_usd: Option<u64>,
    /// What its chat had cost before this try.
    #[serde(default)]
    pub before_micro_usd: u64,
    /// What counts for earlier tries, and whether a share stands for a cost among them that nobody knows.
    #[serde(default)]
    pub past_micro_usd: u64,
    #[serde(default)]
    pub has_past_unknown: bool,
    /// Whether it goes on in the chat and the folder that it has.
    #[serde(default)]
    pub goes_on: bool,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    #[serde(skip)]
    pub doing: Option<Value>,
    pub totals: Option<Value>,
    pub said: Option<String>,
    pub files: Option<Value>,
    pub verdict: Option<Value>,
    pub kept: Option<Value>,
}

impl Branch {
    pub fn new(n: u32, name: String, instruction: String) -> Self {
        Self {
            n,
            name,
            instruction,
            model: None,
            effort: None,
            without: Vec::new(),
            state: State::Waiting,
            error: None,
            take: None,
            earlier: Vec::new(),
            folder: None,
            share_micro_usd: None,
            cost_micro_usd: None,
            before_micro_usd: 0,
            past_micro_usd: 0,
            has_past_unknown: false,
            goes_on: false,
            started_ms: None,
            ended_ms: None,
            doing: None,
            totals: None,
            said: None,
            files: None,
            verdict: None,
            kept: None,
        }
    }

    /// What this try counts for once it has ended.
    fn counted(&self) -> u64 {
        self.cost_micro_usd.or(self.share_micro_usd).unwrap_or(0)
    }

    /// Whether this try spent something that nobody knows.
    fn is_unknown(&self) -> bool {
        self.state.has_ended() && self.share_micro_usd.is_some() && self.cost_micro_usd.is_none()
    }

    /// What it takes from the ceiling: its share while it is at work.
    fn held(&self) -> u64 {
        let own = match self.state.is_at_work() {
            true => self.share_micro_usd.unwrap_or(0),
            false => self.counted(),
        };
        self.past_micro_usd.saturating_add(own)
    }

    /// What it has spent so far.
    fn spent(&self) -> u64 {
        let own = match self.state.is_at_work() {
            true => self.cost_micro_usd.unwrap_or(0),
            false => self.counted(),
        };
        self.past_micro_usd.saturating_add(own)
    }

    /// Have it wait for another try. What the last one cost stays counted.
    pub fn wait_again(&mut self, goes_on: bool) {
        self.has_past_unknown |= self.is_unknown();
        let earlier = self.take.clone().filter(|_| !goes_on);
        let mut fresh = Self::new(self.n, self.name.clone(), self.instruction.clone());
        fresh.model.clone_from(&self.model);
        fresh.effort.clone_from(&self.effort);
        fresh.without.clone_from(&self.without);
        fresh.earlier = std::mem::take(&mut self.earlier);
        fresh.earlier.extend(earlier);
        fresh.past_micro_usd = self.past_micro_usd.saturating_add(self.counted());
        fresh.has_past_unknown = self.has_past_unknown;
        // Until the new folder is there, the old one is known, so that it can be taken away.
        fresh.folder.clone_from(&self.folder);
        fresh.goes_on = goes_on;
        if goes_on {
            fresh.take = self.take.take();
        }
        *self = fresh;
    }
}

impl Group {
    pub fn branch(&self, n: u32) -> Option<&Branch> {
        self.branches.iter().find(|branch| branch.n == n)
    }

    pub fn branch_mut(&mut self, n: u32) -> Option<&mut Branch> {
        self.branches.iter_mut().find(|branch| branch.n == n)
    }

    /// Whether nothing of it waits or works any more, as far as is written down.
    pub fn has_ended(&self) -> bool {
        let is_over = !matches!(self.state, GroupState::Preparing | GroupState::Working);
        is_over && self.branches.iter().all(|it| it.state.has_ended())
    }

    /// What the next branch may spend.
    pub fn next_share(&self) -> u64 {
        let held = self.branches.iter().map(Branch::held);
        let held = held.fold(0, u64::saturating_add);
        let waiting = self.branches.iter();
        let waiting = waiting.filter(|branch| branch.state == State::Waiting);
        let waiting = u64::try_from(waiting.count()).unwrap_or(u64::MAX).max(1);
        self.ceiling_micro_usd.saturating_sub(held) / waiting
    }

    pub fn spent(&self) -> u64 {
        let spent = self.branches.iter().map(Branch::spent);
        spent.fold(0, u64::saturating_add)
    }

    /// How it ended, once nothing waits or works any more.
    pub fn ended(&self) -> GroupState {
        let has = |state| self.branches.iter().any(|branch| branch.state == state);
        if has(State::Interrupted) {
            GroupState::Interrupted
        } else if has(State::Stopped) {
            GroupState::Stopped
        } else if has(State::Done) {
            GroupState::Done
        } else {
            GroupState::Failed
        }
    }

    /// Nobody works on it any more, and nobody saw how it ended. `cost` says what a chat has cost, when that is known.
    pub fn interrupt(&mut self, cost: impl Fn(&TakeId) -> Option<u64>) {
        for branch in &mut self.branches {
            match (branch.state, &branch.take) {
                // Its agent had not begun.
                (State::Preparing, _) => branch.cost_micro_usd = Some(0),
                // What was written down is how far it was then.
                (State::Working, take) => {
                    let cost = take.as_ref().and_then(&cost);
                    let before = branch.before_micro_usd;
                    branch.cost_micro_usd = cost.map(|cost| cost.saturating_sub(before));
                }
                _ => {}
            }
            if !branch.state.has_ended() {
                branch.state = State::Interrupted;
            }
            branch.doing = None;
        }
        self.state = GroupState::Interrupted;
        self.waits = None;
    }

    /// As the page gets it.
    pub fn shown(&self) -> Value {
        let branches = self.branches.iter().map(|branch| {
            json!({
                "n": branch.n,
                "name": branch.name,
                "instruction": branch.instruction,
                "model": branch.model,
                "effort": branch.effort,
                "without": branch.without,
                "state": branch.state,
                "error": branch.error,
                "take": branch.take,
                "folder": branch.folder,
                "share_micro_usd": branch.share_micro_usd,
                "started_ms": branch.started_ms,
                "ended_ms": branch.ended_ms,
                "doing": branch.doing,
                "totals": branch.totals,
                "said": branch.said,
                "files": branch.files,
                "verdict": branch.verdict,
                "kept": branch.kept,
            })
        });
        json!({
            "id": self.id,
            "take": self.take,
            "event": self.event,
            "turn": self.turn,
            "kind": self.kind,
            "made_ms": self.made_ms,
            "files": self.files,
            "is_exact": self.is_exact,
            "ceiling_micro_usd": self.ceiling_micro_usd,
            "spent_micro_usd": self.spent(),
            "has_unknown_cost": self
                .branches
                .iter()
                .any(|branch| branch.has_past_unknown || branch.is_unknown()),
            "at_once": self.at_once,
            "check": self.check,
            "state": self.state,
            "error": self.error,
            "waits": self.waits,
            "branches": branches.collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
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
            branches: (1..=count).map(branch).collect(),
            waits: None,
        }
    }

    /// Starts the next branch that waits, with the share that it gets.
    fn start(group: &mut Group) -> Option<u32> {
        let share = group.next_share();
        let mut waiting = group.branches.iter_mut();
        let next = waiting.find(|branch| branch.state == State::Waiting)?;
        (next.state, next.share_micro_usd) = (State::Working, Some(share));
        Some(next.n)
    }

    fn end(group: &mut Group, n: u32, cost: Option<u64>) {
        let branch = group.branch_mut(n).unwrap();
        (branch.state, branch.cost_micro_usd) = (State::Done, cost);
    }

    #[test]
    fn all_shares_together_never_pass_the_ceiling() {
        // Any number that is no round one, so that dividing leaves something over.
        for (ceiling, count, at_once) in [(1_000_003, 30, 4), (7, 30, 3), (2_000_000, 1, 1)] {
            let mut group = group(ceiling, count);
            let mut at_work = Vec::new();
            let mut spent_or_held = Vec::new();
            for turn in 0_u64.. {
                while at_work.len() < at_once {
                    let Some(n) = start(&mut group) else { break };
                    at_work.push(n);
                }
                let held: u64 = group.branches.iter().map(Branch::held).sum();
                spent_or_held.push(held);
                let Some(n) = at_work.pop() else { break };
                let share = group.branch(n).unwrap().share_micro_usd.unwrap();
                // Some spend all of it, some nothing, and of some nobody knows.
                let cost = [Some(share), Some(0), Some(share / 3), None];
                end(&mut group, n, cost[usize::try_from(turn % 4).unwrap()]);
            }
            assert!(spent_or_held.iter().all(|held| *held <= ceiling));
            assert!(group.spent() <= ceiling);
            assert!(group.branches.iter().all(|it| it.state == State::Done));
        }
    }

    #[test]
    fn what_a_branch_left_over_goes_to_the_others() {
        let mut group = group(900, 3);
        assert_eq!(start(&mut group), Some(1));
        assert_eq!(group.branch(1).unwrap().share_micro_usd, Some(300));
        end(&mut group, 1, Some(100));
        assert_eq!(start(&mut group), Some(2));
        assert_eq!(group.branch(2).unwrap().share_micro_usd, Some(400));
        end(&mut group, 2, None);
        assert_eq!(group.next_share(), 400, "nobody knows, so all of it counts");
        assert_eq!(group.spent(), 500);
        assert_eq!(group.shown()["has_unknown_cost"], true);
    }

    #[test]
    fn what_an_earlier_try_cost_stays_counted() {
        let mut group = group(1_000, 1);
        start(&mut group);
        let take = TakeId::new();
        group.branches[0].take = Some(take.clone());
        end(&mut group, 1, Some(300));
        group.branches[0].wait_again(false);
        assert_eq!(group.branches[0].earlier, [take]);
        assert_eq!((group.spent(), group.next_share()), (300, 700));
        start(&mut group);
        end(&mut group, 1, None);
        assert_eq!((group.spent(), group.next_share()), (1_000, 0));
        group.branches[0].wait_again(true);
        assert_eq!(group.next_share(), 0);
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
            "the share stands for what nobody knows"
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
}
