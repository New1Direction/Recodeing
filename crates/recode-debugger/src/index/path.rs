//! What a turn waited for from its beginning to its end, and how much was done at the same time.
//!
//! The critical path is found backwards: before the end of the turn came whatever ended last, before that began came
//! whatever had ended last then, and so on. Of calls that ran at the same time only the one that took longest is in it,
//! and inside a call that started helpers it goes on with the helper that was done last. Making something faster that is
//! not in it does not make the turn faster.
//!
//! A part of a turn has that part of its path: a step that began before it or went on after it counts as far as it is
//! inside.

use crate::event::Kind;
use serde::Serialize;
use std::collections::HashMap;

/// Times that are closer than this belong together, in microseconds. What ends a wait is written down a little later.
const NEAR: u64 = 1_000;
/// How many steps are told one by one.
const MOST_STEPS: usize = 2_000;

/// What went on in a part of the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// A request had left and nothing had come back yet.
    FirstWord,
    /// The model wrote.
    Writing,
    Tool,
    /// A question was not answered yet.
    Question,
    /// Recodeing itself, between two of the others.
    Own,
}

/// A part of the path. `event` is what it is about, for Recodeing's own time what came after it, or before it when
/// nothing did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub event: i64,
    pub what: What,
    pub from: u64,
    pub until: u64,
}

/// What the turns of a part of the timeline waited for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Path {
    /// In order. When there are very many, only the longest ones.
    pub steps: Vec<Step>,
    /// How long each took together, in microseconds.
    pub sums: Vec<(What, u64)>,
}

/// Calls that the model asked for at once, and how well that went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Together {
    /// How many times it asked for more than one.
    pub groups: u64,
    pub calls: u64,
    /// How long the calls took one by one, and from the beginning of the first to the end of the last.
    pub work: u64,
    pub wall: u64,
    /// How long it all would have taken with every one running from beginning to end.
    pub room: u64,
}

/// A request, a call, a question or a helper: what the path has to know of each. There can be very many of them.
#[derive(Clone, Copy)]
pub(super) struct Work {
    pub id: i64,
    pub kind: Kind,
    pub by: u32,
    pub turn: i64,
    pub parent: i64,
    pub start: u64,
    /// When the first word of a request came, or a call that had waited began.
    pub mid: Option<u64>,
    /// `None` while it goes on.
    pub end: Option<u64>,
}

/// What went on in some turns, for finding the path.
pub(super) struct Works<'a> {
    /// Requests and calls of each actor in each turn, by when they ended.
    done: HashMap<(i64, u32), Vec<&'a Work>>,
    /// The helpers of each call.
    helpers: HashMap<i64, Vec<&'a Work>>,
    questions: HashMap<i64, Vec<&'a Work>>,
    until: u64,
}

impl<'a> Works<'a> {
    /// `until` is the end of whatever still goes on.
    pub fn new(all: &'a [Work], until: u64) -> Self {
        let mut it = Self {
            done: HashMap::new(),
            helpers: HashMap::new(),
            questions: HashMap::new(),
            until,
        };
        for work in all {
            match work.kind {
                Kind::Helper => it.helpers.entry(work.parent).or_default().push(work),
                Kind::Ask => it.questions.entry(work.parent).or_default().push(work),
                _ => it.done.entry((work.turn, work.by)).or_default().push(work),
            }
        }
        for works in it.done.values_mut().chain(it.helpers.values_mut()) {
            works.sort_by_key(|work| (work.end.unwrap_or(until), work.id));
        }
        it
    }

    fn end(&self, event: &Work) -> u64 {
        event.end.unwrap_or(self.until)
    }

    /// Whether `event` was waited for just before `at`. What still ran then was, when it is the end of the part. Later
    /// on it only ran beside one that took longer.
    fn is_before(&self, event: &Work, at: u64, is_the_end: bool) -> bool {
        event.start < at && (is_the_end || self.end(event) <= at.saturating_add(NEAR))
    }

    /// Put the path of the turn `event` between `from` and `until` into `steps`, the last one first.
    pub fn turn(&self, event: i64, from: u64, until: u64, steps: &mut Vec<Step>) {
        let before = steps.len();
        let at = self.walk((event, 0), from, until, steps);
        put(steps, event, What::Own, from, at);
        // The first one can have begun earlier. The steps have no gaps, so that is only one of them.
        while steps.len() > before
            && let Some(first) = steps.last_mut()
        {
            if first.until > from {
                first.from = first.from.max(from);
                break;
            }
            steps.pop();
        }
    }

    /// The same for one agent in a turn, and until when nothing is known of it.
    fn walk(&self, who: (i64, u32), from: u64, until: u64, steps: &mut Vec<Step>) -> u64 {
        let mut at = until;
        let mut next = None;
        let done = self.done.get(&who).into_iter().flatten().rev();
        for event in done {
            if !self.is_before(event, at, at == until) {
                continue;
            }
            let end = self.end(event).min(at);
            if end <= from || at <= from {
                break;
            }
            put(steps, next.unwrap_or(event.id), What::Own, end, at);
            let begins = match event.kind {
                Kind::Request => self.request(event, end, steps),
                _ => self.call(event, end, steps),
            };
            at = begins.max(from).min(at);
            next = Some(event.id);
        }
        let Some(next) = next else {
            return until;
        };
        put(steps, next, What::Own, from, at);
        from
    }

    fn request(&self, event: &Work, end: u64, steps: &mut Vec<Step>) -> u64 {
        let first = event.mid.unwrap_or(end).clamp(event.start, end);
        put(steps, event.id, What::Writing, first, end);
        put(steps, event.id, What::FirstWord, event.start, first);
        event.start
    }

    fn call(&self, event: &Work, end: u64, steps: &mut Vec<Step>) -> u64 {
        let begins = event.mid.unwrap_or(event.start).clamp(event.start, end);
        let mut at = end;
        // Helpers of one call can run one after another or at the same time.
        for helper in self.helpers.get(&event.id).into_iter().flatten().rev() {
            let done = self.end(helper).min(at);
            if !self.is_before(helper, at, at == end) || done <= begins {
                continue;
            }
            put(steps, event.id, What::Tool, done, at);
            let from = helper.start.max(begins);
            let unknown = self.walk((helper.turn, helper.by), from, done, steps);
            put(steps, helper.id, What::Tool, from, unknown);
            at = from;
        }
        for question in self.questions.get(&event.id).into_iter().flatten().rev() {
            let answered = self.end(question).min(at);
            if !self.is_before(question, at, at == end) || answered <= begins {
                continue;
            }
            put(steps, event.id, What::Tool, answered, at);
            let from = question.start.max(begins);
            put(steps, question.id, What::Question, from, answered);
            at = from;
        }
        put(steps, event.id, What::Tool, begins, at);
        // What it waited for is in the path itself, when that is known.
        begins
    }
}

fn put(steps: &mut Vec<Step>, event: i64, what: What, from: u64, until: u64) {
    if from < until {
        steps.push(Step {
            event,
            what,
            from,
            until,
        });
    }
}

impl Path {
    /// From steps that were found backwards.
    pub(super) fn of(mut steps: Vec<Step>) -> Self {
        let mut sums: Vec<(What, u64)> = Vec::new();
        for step in &steps {
            let took = step.until - step.from;
            match sums.iter_mut().find(|(what, _)| *what == step.what) {
                Some((_, sum)) => *sum += took,
                None => sums.push((step.what, took)),
            }
        }
        sums.sort_unstable();
        if steps.len() > MOST_STEPS {
            steps.sort_by_key(|step| std::cmp::Reverse(step.until - step.from));
            steps.truncate(MOST_STEPS);
        }
        steps.sort_by_key(|step| step.from);
        Self { steps, sums }
    }
}

impl Together {
    /// Over the calls among `works` that began in a part, which `is_in` knows, and that came from the same reply. All of
    /// them have to be in the order of their ids.
    pub(super) fn of(works: &[Work], is_in: impl Fn(&Work) -> bool, until: u64) -> Self {
        let mut groups: HashMap<i64, (u64, u64, u64, u64)> = HashMap::new();
        // Where the reply of a call is not known, the call belongs to its turn or its helper.
        let is_request = |id: i64| {
            let place = works.binary_search_by_key(&id, |work| work.id);
            place.is_ok_and(|at| works[at].kind == Kind::Request)
        };
        let calls = works.iter().filter(|work| work.kind == Kind::Tool);
        for call in calls.filter(|call| is_in(call) && is_request(call.parent)) {
            let begins = call.mid.unwrap_or(call.start);
            let end = call.end.unwrap_or(until).max(begins);
            let group = groups.entry(call.parent).or_insert((0, 0, u64::MAX, 0));
            group.0 += 1;
            group.1 += end - begins;
            group.2 = group.2.min(begins);
            group.3 = group.3.max(end);
        }
        let mut it = Self::default();
        for (calls, work, from, until) in groups.into_values().filter(|group| group.0 > 1) {
            it.groups += 1;
            it.calls += calls;
            it.work += work;
            it.wall += until - from;
            it.room += calls * (until - from);
        }
        it
    }
}
