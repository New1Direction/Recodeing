//! A group of branches: what the person asked for, how far each one is, and what it may spend.
//!
//! # Money
//!
//! The person names one ceiling for the group. `recode` sends a request only when the most that it can cost
//! ([`super::price`]) is still left, which is far more than it does cost. So the limit of a branch has two parts: its
//! share, which it can spend, and room for a request beside it. That room is needed once for each branch at work, because
//! one that ends gives it back, also while the check still runs. A branch gets its share right before it starts: what is
//! left of the ceiling without the room for as many as can work at once, divided by the branches that have not started.
//!
//! With a low ceiling fewer work at once, so that a quarter of what is there can be spent and does not only stand aside.
//!
//! The limits of those at work and what the others have cost never pass the ceiling together. When there is not enough
//! left for another limit, the next branch waits for what one at work does not spend.
//!
//! # Limits
//!
//! - Costs are list prices, as everywhere in Recodeing. When nobody knows what a branch cost, its whole limit counts.
//! - The room is for a chat that grows as most do. One that grows more is stopped with a part of its share left, and one
//!   that grows less can spend a part of the room.
//! - When nobody knows what a request can cost, a branch gets no room beside its share, and may end before it began.

use recode_core::TakeId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) const FORMAT: &str = "recode-branches@v1";
/// The most branches in a group.
pub(super) const MOST: usize = 30;

const NOT_ENOUGH: &str =
    "What is left of the limit is less than one more request can cost, so none was sent.";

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
    /// What those at work may still spend.
    Limit,
}

/// Whether a branch can start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Start {
    Now,
    /// When one at work has ended.
    Later,
    /// What is left of the ceiling is less than one request can cost.
    Never,
}

/// The most that requests of a branch can cost, in micro-dollars. As much has to be left before one is sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WorstCase {
    /// The next one.
    pub next: u64,
    /// One that the chat sends when it has grown as chats do while a task is worked on.
    pub later: u64,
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
    /// When somebody noticed that nobody works on it any more, for one whose dashboard was killed.
    #[serde(default)]
    pub left_ms: Option<u64>,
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
    /// What this try can spend.
    pub share_micro_usd: Option<u64>,
    /// The share and the room for a request beside it: what `recode` holds this try to.
    #[serde(default)]
    pub limit_micro_usd: Option<u64>,
    /// What its requests can cost at most, when that is known, and what that was at its beginning.
    #[serde(default)]
    pub worst: Option<WorstCase>,
    #[serde(default)]
    pub first_worst: Option<WorstCase>,
    /// What this try has cost, when that is known.
    pub cost_micro_usd: Option<u64>,
    /// What its chat had cost before this try.
    #[serde(default)]
    pub before_micro_usd: u64,
    /// What counts for earlier tries, and whether a limit stands for a cost among them that nobody knows.
    #[serde(default)]
    pub past_micro_usd: u64,
    #[serde(default)]
    pub has_past_unknown: bool,
    /// Whether it goes on in the chat and the folder that it has.
    #[serde(default)]
    pub goes_on: bool,
    /// Whether its agent is done, so that only the check can still be missing.
    #[serde(default)]
    pub is_made: bool,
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
            limit_micro_usd: None,
            worst: None,
            first_worst: None,
            cost_micro_usd: None,
            before_micro_usd: 0,
            past_micro_usd: 0,
            has_past_unknown: false,
            goes_on: false,
            is_made: false,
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
        self.cost_micro_usd.or(self.limit_micro_usd).unwrap_or(0)
    }

    /// Whether this try spent something that nobody knows.
    fn is_unknown(&self) -> bool {
        self.state.has_ended() && self.limit_micro_usd.is_some() && self.cost_micro_usd.is_none()
    }

    /// Whether its agent can still spend something.
    fn is_spending(&self) -> bool {
        self.state.is_at_work() && !self.is_made
    }

    /// What it takes from the ceiling: all that it may still spend while it is at work.
    fn held(&self) -> u64 {
        self.with_past(self.limit_micro_usd)
    }

    /// The same without the room for a request, which it gives back.
    fn taken(&self) -> u64 {
        self.with_past(self.share_micro_usd)
    }

    fn with_past(&self, at_work: Option<u64>) -> u64 {
        let own = match self.is_spending() {
            true => at_work.unwrap_or(0),
            false => self.counted(),
        };
        self.past_micro_usd.saturating_add(own)
    }

    /// Nothing when nobody knows it. Its agent finds out then.
    fn worst(&self) -> WorstCase {
        self.worst.unwrap_or_default()
    }

    /// What it has spent so far.
    fn spent(&self) -> u64 {
        let own = match self.is_spending() {
            true => self.cost_micro_usd.unwrap_or(0),
            false => self.counted(),
        };
        self.past_micro_usd.saturating_add(own)
    }

    /// How long it has worked, as far as somebody saw its end.
    fn worked(&self) -> u64 {
        let both = self.started_ms.zip(self.ended_ms);
        both.map_or(0, |(from, until)| until.saturating_sub(from))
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
        fresh.first_worst = self.first_worst;
        fresh.worst = match goes_on {
            true => self.worst,
            false => self.first_worst,
        };
        // Until the new folder is there, the old one is known, so that it can be taken away.
        fresh.folder.clone_from(&self.folder);
        fresh.goes_on = goes_on;
        if goes_on {
            fresh.take = self.take.take();
            (fresh.started_ms, fresh.ended_ms) = (self.started_ms, self.ended_ms);
        }
        if goes_on && self.is_made {
            fresh.is_made = true;
            fresh.said = self.said.take();
            fresh.totals = self.totals.take();
            fresh.files = self.files.take();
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

    fn sum(&self, of: impl Fn(&Branch) -> u64) -> u64 {
        self.branches.iter().map(of).fold(0, u64::saturating_add)
    }

    /// What each branch that waits can spend, when one of them starts now.
    fn even_share(&self) -> u64 {
        let (mut waiting, mut at_once, mut room) = (0_u64, 0_usize, 0);
        let can_spend = |it: &&Branch| !it.state.has_ended() && !it.is_made;
        for branch in self.branches.iter().filter(can_spend) {
            waiting += u64::from(branch.state == State::Waiting);
            at_once = self.at_once.min(at_once + 1);
            room = room.max(branch.worst().later);
        }
        let at_once = u64::try_from(at_once.max(1)).unwrap_or(1);
        let used = self.sum(|branch| branch.with_past(Some(0)));
        let left = self.ceiling_micro_usd.saturating_sub(used);
        let for_room = left.saturating_mul(3) / 4;
        let together = (for_room / room.max(1)).clamp(1, at_once);
        let aside = room.saturating_mul(together);
        let to_share = self.ceiling_micro_usd.saturating_sub(aside);
        to_share.saturating_sub(self.sum(Branch::taken)) / waiting.max(1)
    }

    /// The share and the limit of the branch `n` when it starts now.
    fn share_of(&self, n: u32) -> Result<(u64, u64), Start> {
        let branch = self.branch(n).ok_or(Start::Never)?;
        if branch.is_made {
            return Ok((0, 0));
        }
        let worst = branch.worst();
        let share = self.even_share();
        let limit = share.saturating_add(worst.later);
        let left = self
            .ceiling_micro_usd
            .saturating_sub(self.sum(Branch::held));
        if limit > 0 && limit <= left {
            return Ok((share, limit));
        }
        if self.branches.iter().any(Branch::is_spending) {
            return Err(Start::Later);
        }
        // Nobody gives anything back any more, so it gets all that there is.
        let rest = left.checked_sub(worst.next).filter(|_| left > 0);
        rest.map(|rest| (rest, left)).ok_or(Start::Never)
    }

    /// Whether the branch `n`, which waits, can start.
    pub fn can_start(&self, n: u32) -> Start {
        self.share_of(n).err().unwrap_or(Start::Now)
    }

    /// Gives the branch `n`, which waits, its share at the time `now`. When there can never be enough for it, it ends.
    pub fn take_on(&mut self, n: u32, now: u64) -> Start {
        let share = self.share_of(n);
        let Some(branch) = self.branch_mut(n) else {
            return Start::Never;
        };
        match share {
            Ok((share, limit)) => {
                branch.state = State::Preparing;
                branch.share_micro_usd = Some(share);
                branch.limit_micro_usd = Some(limit);
                // The time that it stood still does not count.
                branch.started_ms = Some(now.saturating_sub(branch.worked()));
                branch.ended_ms = None;
                Start::Now
            }
            Err(Start::Never) => {
                branch.state = State::Stopped;
                branch.error = Some(NOT_ENOUGH.to_owned());
                Start::Never
            }
            Err(start) => start,
        }
    }

    /// The lowest ceiling with which the branch `n`, which waits, could send one request.
    pub fn at_least(&self, n: u32) -> u64 {
        let next = self.branch(n).map_or(0, |branch| branch.worst().next);
        self.sum(Branch::held).saturating_add(next.max(1))
    }

    pub fn spent(&self) -> u64 {
        self.sum(Branch::spent)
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
                "limit_micro_usd": branch.limit_micro_usd,
                "least_micro_usd": branch.worst.map(|worst| worst.next),
                "room_micro_usd": branch.worst.map(|worst| worst.later),
                "started_ms": branch.started_ms,
                "ended_ms": branch.ended_ms,
                "doing": branch.doing,
                "totals": branch.totals,
                "said": branch.said,
                "files": branch.files,
                "is_made": branch.is_made,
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
mod tests;
