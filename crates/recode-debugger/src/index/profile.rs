//! Where the time, the tokens and the money of a part of a conversation went.
//!
//! # Limits
//!
//! - Tokens are what a provider reported, and what it did not report is `None`. The cost is worked out from those by the
//!   price list, as no provider says what it charged.
//! - Every request is counted once, in the conversation that sent it. A conversation that goes on from another one does
//!   not have the requests of that one.
//! - The critical path is not told when more than [`MOST_EVENTS`] events of one turn are in the part.

use super::path::{Path, Together, Work, Works};
use super::view::{Between, stored};
use super::write::ROWS;
use super::{Index, Result, Totals};
use crate::event::{Kind, Lane, State};
use rusqlite::{OptionalExtension as _, ToSql, params};
use serde::Serialize;
use std::collections::HashMap;
use std::fs;

/// With more events of one turn than this in a part, its path is not told.
pub const MOST_EVENTS: u32 = 200_000;
/// How many kinds of repeated calls are told.
const MOST_REPEATED: u32 = 50;
/// How many agents are told one by one.
pub(super) const MOST_AGENTS: usize = 100;
/// What a helper was started for, by its number.
pub(super) const HELPER_LABEL: &str = "SELECT label FROM events WHERE kind = 6 AND by = ?1";
/// Of events `e`: whether one began in a part ([`Between::values`]), how many failed, and how long they took together up
/// to `now` ([`Between::values_at`]).
const IN_PART: &str = "e.id BETWEEN ?1 AND ?2 AND e.start >= ?3 AND e.start < ?4";
const FAILED: &str = "sum(e.state IN (2, 5))";
const TIME: &str = "sum(max(coalesce(e.until, ?5) - e.start, 0))";
/// The events `e` with ids from ?1 to ?2, and those with lower ids that went on at the time ?2. In each row of the
/// timeline that can only be the last one that had begun by then.
const BEGAN: &str = "events e WHERE e.id BETWEEN ?1 AND ?2";
const STILL_GOING_ON: &str = "tracks t JOIN events e ON e.id = \
    (SELECT id FROM events WHERE track = t.track AND start < ?2 ORDER BY start DESC, id DESC LIMIT 1) \
    WHERE e.id < ?1 AND coalesce(e.until, ?2 + 1) > ?2";
/// Of a call `e`: when it really began, and when it ended.
const BEGINS: &str = "coalesce(e.mid, e.start)";
const ENDS: &str = "max(coalesce(e.until, ?5), coalesce(e.mid, e.start))";

/// Several durations, in microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Spread {
    pub count: u64,
    pub median: u64,
    pub p95: u64,
    pub sum: u64,
}

/// What one tool, model or agent had of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Share {
    pub name: String,
    /// The number of the agent.
    pub by: Option<u32>,
    pub count: u64,
    pub failed: u64,
    /// How long they took one by one, in microseconds.
    pub time: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
    /// In micro-dollars, by the price list. At least this much, when there are requests [`Self::without_cost`].
    pub cost: Option<u64>,
    pub without_cost: u64,
    /// Requests of which nobody said how many tokens they had. The sums above are without them.
    pub without_tokens: u64,
}

/// What agents had of it that are too many to be told one by one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct More {
    pub agents: u64,
    #[serde(flatten)]
    pub share: Share,
}

/// How long calls waited, in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Waits {
    /// For an answer of the person.
    pub questions: u64,
    pub question_time: u64,
    /// For other calls that had to be done first.
    pub queued: u64,
    pub queue_time: u64,
}

/// The same call made more than once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Repeated {
    pub tool: String,
    pub label: String,
    pub count: u64,
    pub failed: u64,
    pub time: u64,
    /// The first and the last of them.
    pub first: i64,
    pub last: i64,
    /// Whether all of them were given the same answer. `None` when that is not known of all.
    pub is_same_answer: Option<bool>,
}

/// Everything about a part of the timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Profile {
    pub from: u64,
    pub until: u64,
    /// How long turns went on in it.
    pub busy: u64,
    pub totals: Totals,
    /// From a request to the first word of its reply, and from there to the end of it.
    pub first_word: Option<Spread>,
    pub writing: Option<Spread>,
    pub models: Vec<Share>,
    pub tools: Vec<Share>,
    /// Those that took longest first. The main agent is always one of them.
    pub agents: Vec<Share>,
    pub more_agents: Option<More>,
    pub waits: Waits,
    /// `None` when there is too much in the part.
    pub path: Option<Path>,
    pub together: Together,
    pub repeated: Vec<Repeated>,
}

/// How much room what belongs to a conversation takes on the disk, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Disk {
    /// What happened when.
    pub recording: u64,
    /// Instructions, and what helpers were told and found.
    pub texts: u64,
    /// Versions of the project's files.
    pub contents: u64,
    /// Can be made again at any time.
    pub index: u64,
}

/// The sum of two numbers of which either can be unknown. What is known counts.
fn both(one: Option<u64>, other: Option<u64>) -> Option<u64> {
    match (one, other) {
        (Some(one), Some(other)) => Some(one + other),
        (one, other) => one.or(other),
    }
}

impl Share {
    /// Add up what `other` had of it. The name stays.
    fn add(&mut self, other: &Self) {
        self.count += other.count;
        self.failed += other.failed;
        self.time += other.time;
        self.input = both(self.input, other.input);
        self.output = both(self.output, other.output);
        self.cache_read = both(self.cache_read, other.cache_read);
        self.cache_write = both(self.cache_write, other.cache_write);
        self.reasoning = both(self.reasoning, other.reasoning);
        self.cost = both(self.cost, other.cost);
        self.without_cost += other.without_cost;
        self.without_tokens += other.without_tokens;
    }
}

impl More {
    /// Takes the agents out of `all` that are not told one by one.
    fn of(all: &mut Vec<Share>) -> Option<Self> {
        let main = all.iter().position(|agent| agent.by == Some(0));
        if let Some(main) = main.filter(|at| *at >= MOST_AGENTS) {
            all.swap(MOST_AGENTS - 1, main);
        }
        let rest = all.split_off(MOST_AGENTS.min(all.len()));
        let mut more = Self {
            agents: rest.len() as u64,
            share: Share::default(),
        };
        rest.iter().for_each(|agent| more.share.add(agent));
        (more.agents > 0).then_some(more)
    }
}

impl Spread {
    fn of(mut all: Vec<u64>) -> Option<Self> {
        all.sort_unstable();
        let at = |part: usize| {
            all.get((all.len() * part).div_ceil(100).max(1) - 1)
                .copied()
        };
        Some(Self {
            count: all.len() as u64,
            median: at(50)?,
            p95: at(95)?,
            sum: all.iter().sum(),
        })
    }
}

/// What the requests of a part had of it.
#[derive(Default)]
struct Asked {
    /// How long each took to the first word of its reply, and from there to the end.
    first_word: Vec<u64>,
    writing: Vec<u64>,
    /// By the number of the model's name.
    models: HashMap<i64, Share>,
    agents: HashMap<u32, Share>,
}

/// Those that took longest first.
fn in_order(shares: impl Iterator<Item = Share>) -> Vec<Share> {
    let mut shares: Vec<Share> = shares.collect();
    shares.sort_unstable_by(|a, b| {
        let of_same = || (a.by, &a.name).cmp(&(b.by, &b.name));
        b.time.cmp(&a.time).then_with(of_same)
    });
    shares
}

impl Index {
    /// Where the time and the money went between `from` and `until`. What goes on is counted up to `now`.
    pub fn profile(&self, from: u64, until: u64, now: u64) -> Result<Profile> {
        let part = self.ids_between(from, until)?;
        let turns = self.turns_in(from, until, now)?;
        let asked = self.asked(&part, now)?;
        let mut models = Vec::new();
        for (name, share) in asked.models {
            let mut read = self
                .db
                .prepare_cached("SELECT name FROM names WHERE id = ?1")?;
            let name = read.query_row([name], |row| row.get(0))?;
            models.push(Share { name, ..share });
        }
        let agents = asked.agents.into_iter().map(|(by, share)| Share {
            by: Some(by),
            ..share
        });
        let mut agents = in_order(agents);
        let more_agents = More::of(&mut agents);
        for agent in &mut agents {
            if let Some(helper) = self.helper(agent.by.unwrap_or_default())? {
                agent.name = helper;
            }
        }
        let busy = turns
            .iter()
            .map(|(_, from, until)| until.saturating_sub(*from));
        Ok(Profile {
            from,
            until,
            busy: busy.sum(),
            totals: self.totals(from, until)?,
            first_word: Spread::of(asked.first_word),
            writing: Spread::of(asked.writing),
            models: in_order(models.into_iter()),
            tools: self.tools(&part, now)?,
            agents,
            more_agents,
            waits: self.waits(&part, now)?,
            path: self.path(&part, &turns, now)?,
            together: self.together(&part, now)?,
            repeated: self.repeated(&part, now)?,
        })
    }

    /// Looks once at each request that began in the part.
    fn asked(&self, part: &Between, now: u64) -> Result<Asked> {
        let mut read = self.db.prepare_cached(
            "SELECT e.name, e.by, e.state, r.start, e.until, r.first, r.input, r.output, r.cache_read, r.cache_write, \
               r.reasoning, r.cost \
             FROM requests r JOIN events e ON e.id = r.event \
             WHERE r.event BETWEEN ?1 AND ?2 AND r.start >= ?3 AND r.start < ?4",
        )?;
        let mut rows = read.query(part.values())?;
        let mut asked = Asked::default();
        while let Some(row) = rows.next()? {
            let state = State::from_number(row.get(2)?);
            let (start, end): (u64, Option<u64>) = (row.get(3)?, row.get(4)?);
            if let Some(first) = row.get::<_, Option<u64>>(5)? {
                asked.first_word.push(first.saturating_sub(start));
                asked
                    .writing
                    .extend(end.map(|end| end.saturating_sub(first)));
            }
            let mut one = Share {
                count: 1,
                failed: u64::from(matches!(state, Some(State::Failed | State::Unknown))),
                time: end.unwrap_or(now).saturating_sub(start),
                input: row.get(6)?,
                output: row.get(7)?,
                cache_read: row.get(8)?,
                cache_write: row.get(9)?,
                reasoning: row.get(10)?,
                cost: row.get(11)?,
                ..Share::default()
            };
            one.without_cost = u64::from(one.cost.is_none());
            one.without_tokens = u64::from(one.input.or(one.output).is_none());
            asked.models.entry(row.get(0)?).or_default().add(&one);
            asked.agents.entry(row.get(1)?).or_default().add(&one);
        }
        Ok(asked)
    }

    fn tools(&self, part: &Between, now: u64) -> Result<Vec<Share>> {
        let mut read = self.db.prepare_cached(&format!(
            "SELECT n.name, count(*), {FAILED}, {TIME} FROM events e JOIN names n ON n.id = e.name \
             WHERE e.kind = 3 AND {IN_PART} GROUP BY e.name"
        ))?;
        let tools = read.query_map(part.values_at(now), |row| {
            Ok(Share {
                name: row.get(0)?,
                count: row.get(1)?,
                failed: row.get(2)?,
                time: row.get(3)?,
                ..Share::default()
            })
        })?;
        let tools: Vec<Share> = tools.collect::<rusqlite::Result<_>>()?;
        Ok(in_order(tools.into_iter()))
    }

    /// What the helper with this number was started for.
    fn helper(&self, by: u32) -> Result<Option<String>> {
        let mut read = self.db.prepare_cached(HELPER_LABEL)?;
        Ok(read.query_row([by], |row| row.get(0)).optional()?)
    }

    fn waits(&self, part: &Between, now: u64) -> Result<Waits> {
        // There are few questions, and they have rows of their own.
        let first = Lane::Approvals.number() * ROWS;
        let mut read = self.db.prepare_cached(&format!(
            "SELECT count(*), coalesce({TIME}, 0) FROM events e \
             WHERE e.track >= {first} AND e.track < {first} + {ROWS} AND e.kind = 4 AND {IN_PART}"
        ))?;
        let two = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?));
        let (questions, question_time) = read.query_row(part.values_at(now), two)?;
        let mut read = self.db.prepare_cached(&format!(
            "SELECT count(*), coalesce(sum(c.since - e.start), 0) FROM calls c CROSS JOIN events e ON e.id = c.event \
             WHERE c.since IS NOT NULL AND c.event BETWEEN ?1 AND ?2 AND c.since > e.start AND {IN_PART}"
        ))?;
        let (queued, queue_time) = read.query_row(part.values(), two)?;
        Ok(Waits {
            questions,
            question_time,
            queued,
            queue_time,
        })
    }

    fn repeated(&self, part: &Between, now: u64) -> Result<Vec<Repeated>> {
        let mut read = self.db.prepare_cached(&format!(
            "SELECT n.name, e.label, count(*), {FAILED}, {TIME}, min(e.id), max(e.id), count(c.output), \
               count(DISTINCT c.output) \
             FROM calls c JOIN events e ON e.id = c.event JOIN names n ON n.id = e.name \
             WHERE c.event BETWEEN ?1 AND ?2 AND {IN_PART} GROUP BY e.name, c.input HAVING count(*) > 1 \
             ORDER BY 3 DESC, 5 DESC LIMIT {MOST_REPEATED}"
        ))?;
        let repeated = read.query_map(part.values_at(now), |row| {
            let count = row.get(2)?;
            let (known, different): (u64, u64) = (row.get(7)?, row.get(8)?);
            Ok(Repeated {
                tool: row.get(0)?,
                label: row.get(1)?,
                count,
                failed: row.get(3)?,
                time: row.get(4)?,
                first: row.get(5)?,
                last: row.get(6)?,
                is_same_answer: (known == count || different > 1).then_some(different == 1),
            })
        })?;
        Ok(repeated.collect::<rusqlite::Result<_>>()?)
    }

    /// The turns that have something between `from` and `until`: each with its beginning and its end in there.
    fn turns_in(&self, from: u64, until: u64, now: u64) -> Result<Vec<(i64, u64, u64)>> {
        let mut read = self.db.prepare_cached(
            "SELECT event, max(start, ?1), min(coalesce(until, ?3), ?2) FROM turns \
             WHERE start < ?2 AND coalesce(until, ?3) > ?1 ORDER BY event",
        )?;
        let part = params![stored(from), stored(until), stored(now)];
        let turns = read.query_map(part, |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(turns.collect::<rusqlite::Result<_>>()?)
    }

    /// The path through `turns`, one turn after another, so that a long conversation takes no more memory than a short
    /// one. `None` when too much of a turn is in the part.
    fn path(&self, part: &Between, turns: &[(i64, u64, u64)], now: u64) -> Result<Option<Path>> {
        let mut path = Path::default();
        for (turn, from, until) in turns {
            // While a turn goes on, nothing of the next one has begun.
            let last = self.last_of(*turn)?.min(part.last);
            let first = part.first.max(*turn);
            if last.saturating_sub(first) > i64::from(MOST_EVENTS) {
                return Ok(None);
            }
            // Only the first turn can have begun before the part.
            let mut works = if part.first > *turn {
                self.works(STILL_GOING_ON, params![first, stored(*from)])?
            } else {
                Vec::new()
            };
            works.extend(self.works(BEGAN, params![first, last])?);
            path.add(Works::new(&works, now).turn(*turn, *from, *until));
        }
        Ok(Some(path.finished()))
    }

    fn works(&self, which: &str, values: &[&dyn ToSql]) -> Result<Vec<Work>> {
        let mut read = self.db.prepare_cached(&format!(
            "SELECT e.id, e.kind, e.by, coalesce(e.turn, 0), coalesce(e.parent, 0), e.start, e.mid, e.until \
             FROM {which} AND e.kind IN (2, 3, 4, 6) ORDER BY e.id"
        ))?;
        let works = read.query_map(values, |row| {
            Ok(Work {
                id: row.get(0)?,
                kind: Kind::from_number(row.get(1)?).unwrap_or(Kind::Tool),
                by: row.get(2)?,
                turn: row.get(3)?,
                parent: row.get(4)?,
                start: row.get(5)?,
                mid: row.get(6)?,
                end: row.get(7)?,
            })
        })?;
        Ok(works.collect::<rusqlite::Result<_>>()?)
    }

    /// How well the calls went that began in the part and that the same reply asked for. Where nobody knows the reply of
    /// a call, it belongs to its turn or its helper, and is alone.
    fn together(&self, part: &Between, now: u64) -> Result<Together> {
        let mut read = self.db.prepare_cached(&format!(
            "SELECT count(*), coalesce(sum(calls), 0), coalesce(sum(work), 0), coalesce(sum(until - since), 0), \
               coalesce(sum(calls * (until - since)), 0) \
             FROM (SELECT count(*) AS calls, sum({ENDS} - {BEGINS}) AS work, min({BEGINS}) AS since, max({ENDS}) AS until \
                   FROM events e JOIN events p ON p.id = e.parent AND p.kind = 2 \
                   WHERE e.kind = 3 AND {IN_PART} GROUP BY e.parent HAVING count(*) > 1)"
        ))?;
        Ok(read.query_row(part.values_at(now), |row| {
            Ok(Together {
                groups: row.get(0)?,
                calls: row.get(1)?,
                work: row.get(2)?,
                wall: row.get(3)?,
                room: row.get(4)?,
            })
        })?)
    }

    /// How much room the recording and what belongs to it take.
    pub fn disk(&self) -> Disk {
        let length = |name: &str| {
            let about = fs::metadata(self.folder.join(name));
            about.map_or(0, |about| about.len())
        };
        Disk {
            recording: length(crate::trace::FILE),
            texts: length(crate::bodies::FILE),
            contents: length(crate::contents::FILE),
            index: length(super::FILE) + length(&format!("{}-wal", super::FILE)),
        }
    }
}
