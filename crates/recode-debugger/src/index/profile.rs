//! Where the time, the tokens and the money of a part of a conversation went.
//!
//! # Limits
//!
//! - Tokens are what a provider reported, and what it did not report is `None`. The cost is worked out from those by the
//!   price list, as no provider says what it charged.
//! - Every request is counted once, in the conversation that sent it. A conversation that goes on from another one does
//!   not have the requests of that one.
//! - The critical path is only told of a part with at most [`MOST_EVENTS`] events.

use super::path::{Events, Path, Together};
use super::view::stored;
use super::{Index, Result, Totals};
use crate::event::{Event, Kind};
use rusqlite::params;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;

/// The longest part of which the path is told.
pub const MOST_EVENTS: u32 = 200_000;
/// How many kinds of repeated calls are told.
const MOST_REPEATED: u32 = 50;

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
    pub agents: Vec<Share>,
    pub waits: Waits,
    /// `None` when there is too much in the part.
    pub path: Option<Path>,
    pub together: Option<Together>,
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

const TOKENS: &str = "sum(r.input), sum(r.output), sum(r.cache_read), sum(r.cache_write), sum(r.reasoning), sum(r.cost), \
                      count(*) - count(r.cost), count(*) - count(coalesce(r.input, r.output))";
const FAILED: &str = "sum(e.state IN (2, 5))";
const TIME: &str = "sum(coalesce(e.until, ?3) - e.start)";

impl Index {
    /// Where the time and the money went between `from` and `until`. What goes on is counted up to `now`.
    pub fn profile(&self, from: u64, until: u64, now: u64) -> Result<Profile> {
        let part = params![stored(from), stored(until), stored(now)];
        let (mut first_word, mut writing) = (Vec::new(), Vec::new());
        let sql = "SELECT r.start, r.first, e.until FROM requests r JOIN events e ON e.id = r.event \
                   WHERE r.start >= ?1 AND r.start < ?2 AND r.first IS NOT NULL";
        let mut read = self.db.prepare_cached(sql)?;
        let mut rows = read.query(params![stored(from), stored(until)])?;
        while let Some(row) = rows.next()? {
            let (start, first, end): (u64, u64, Option<u64>) =
                (row.get(0)?, row.get(1)?, row.get(2)?);
            first_word.push(first.saturating_sub(start));
            writing.extend(end.map(|end| end.saturating_sub(first)));
        }
        let requests = |name: &str, group: &str| {
            format!(
                "SELECT {name}, count(*), {FAILED}, {TIME}, {TOKENS} FROM requests r \
                   JOIN events e ON e.id = r.event JOIN names n ON n.id = e.name \
                 WHERE r.start >= ?1 AND r.start < ?2 GROUP BY {group} ORDER BY 5 DESC, 2, 1"
            )
        };
        let models = self.shares(&requests("n.name, NULL", "e.name"), part)?;
        let mut agents = self.shares(&requests("'', e.by", "e.by"), part)?;
        for agent in &mut agents {
            if let Some(helper) = self.helper(agent.by.unwrap_or_default())? {
                agent.name = helper;
            }
        }
        let tools = format!(
            "SELECT n.name, NULL, count(*), {FAILED}, {TIME}, NULL, NULL, NULL, NULL, NULL, NULL, 0, 0 \
             FROM events e JOIN names n ON n.id = e.name \
             WHERE e.kind = 3 AND e.start >= ?1 AND e.start < ?2 GROUP BY e.name ORDER BY 5 DESC, 1"
        );
        let events = self.of_part(from, until)?;
        let (path, together) = match &events {
            Some(events) => {
                let (path, together) = self.path(events, from, until, now)?;
                (Some(path), Some(together))
            }
            None => (None, None),
        };
        Ok(Profile {
            from,
            until,
            busy: self.busy_in(from, until, now)?,
            totals: self.totals(from, until)?,
            first_word: Spread::of(first_word),
            writing: Spread::of(writing),
            models,
            tools: self.shares(&tools, part)?,
            agents,
            waits: self.waits(from, until, now)?,
            path,
            together,
            repeated: self.repeated(from, until, now)?,
        })
    }

    fn shares(&self, sql: &str, part: &[&dyn rusqlite::ToSql]) -> Result<Vec<Share>> {
        let mut read = self.db.prepare_cached(sql)?;
        let shares = read.query_map(part, |row| {
            Ok(Share {
                name: row.get(0)?,
                by: row.get(1)?,
                count: row.get(2)?,
                failed: row.get(3)?,
                time: row.get(4)?,
                input: row.get(5)?,
                output: row.get(6)?,
                cache_read: row.get(7)?,
                cache_write: row.get(8)?,
                reasoning: row.get(9)?,
                cost: row.get(10)?,
                without_cost: row.get(11)?,
                without_tokens: row.get(12)?,
            })
        })?;
        Ok(shares.collect::<rusqlite::Result<_>>()?)
    }

    /// What the helper with this number was started for.
    fn helper(&self, by: u32) -> Result<Option<String>> {
        let filter = super::Filter {
            kinds: vec![Kind::Helper],
            by: vec![by],
            ..Default::default()
        };
        let helper = if by == 0 {
            None
        } else {
            self.next(0, &filter)?
        };
        Ok(helper.map(|helper| helper.label))
    }

    fn waits(&self, from: u64, until: u64, now: u64) -> Result<Waits> {
        let part = params![stored(from), stored(until), stored(now)];
        let questions = format!(
            "SELECT count(*), coalesce({TIME}, 0) FROM events e \
             WHERE e.kind = 4 AND e.start >= ?1 AND e.start < ?2"
        );
        let mut read = self.db.prepare_cached(&questions)?;
        let (questions, question_time) =
            read.query_row(part, |row| Ok((row.get(0)?, row.get(1)?)))?;
        let queued = "SELECT count(*), coalesce(sum(c.since - e.start), 0) FROM calls c JOIN events e ON e.id = c.event \
                      WHERE c.since > e.start AND e.start >= ?1 AND e.start < ?2";
        let mut read = self.db.prepare_cached(queued)?;
        let (queued, queue_time) = read.query_row(params![stored(from), stored(until)], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(Waits {
            questions,
            question_time,
            queued,
            queue_time,
        })
    }

    fn repeated(&self, from: u64, until: u64, now: u64) -> Result<Vec<Repeated>> {
        let sql = format!(
            "SELECT n.name, e.label, count(*), {FAILED}, {TIME}, min(e.id), max(e.id), count(c.output), \
               count(DISTINCT c.output) \
             FROM calls c JOIN events e ON e.id = c.event JOIN names n ON n.id = e.name \
             WHERE e.start >= ?1 AND e.start < ?2 GROUP BY e.name, c.input HAVING count(*) > 1 \
             ORDER BY 3 DESC, 5 DESC LIMIT {MOST_REPEATED}"
        );
        let mut read = self.db.prepare_cached(&sql)?;
        let part = params![stored(from), stored(until), stored(now)];
        let repeated = read.query_map(part, |row| {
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

    fn busy_in(&self, from: u64, until: u64, now: u64) -> Result<u64> {
        let turns = self.turns_in(from, until, now)?;
        let took = turns
            .iter()
            .map(|(_, from, until)| until.saturating_sub(*from));
        Ok(took.sum())
    }

    /// All events that began in the turns between `from` and `until`. `None` when they are too many.
    fn of_part(&self, from: u64, until: u64) -> Result<Option<Vec<Event>>> {
        let first = self.db.query_row(
            "SELECT coalesce(min(event), 0) FROM turns WHERE start < ?2 AND coalesce(until, ?2) > ?1",
            params![stored(from), stored(until)],
            |row| row.get::<_, i64>(0),
        )?;
        let last = self.at(until)?.map_or(0, |event| event.id);
        if last.saturating_sub(first) > i64::from(MOST_EVENTS) {
            return Ok(None);
        }
        Ok(Some(self.between(first, last)?))
    }

    fn path(&self, events: &[Event], from: u64, until: u64, now: u64) -> Result<(Path, Together)> {
        let times = |sql: &str| -> Result<HashMap<i64, u64>> {
            let (first, last) = match events {
                [first, .., last] => (first.id, last.id),
                [only] => (only.id, only.id),
                [] => return Ok(HashMap::new()),
            };
            let mut read = self.db.prepare_cached(sql)?;
            let times = read.query_map([first, last], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(times.collect::<rusqlite::Result<_>>()?)
        };
        let first = times(
            "SELECT event, first FROM requests WHERE event BETWEEN ?1 AND ?2 AND first IS NOT NULL",
        )?;
        let since = times(
            "SELECT event, since FROM calls WHERE event BETWEEN ?1 AND ?2 AND since IS NOT NULL",
        )?;
        let known = Events::new(events, &first, &since, now);
        let mut steps = Vec::new();
        for (turn, from, until) in self.turns_in(from, until, now)?.into_iter().rev() {
            known.turn(turn, from, until, &mut steps);
        }
        let within = |event: &&Event| event.start >= from && event.start < until;
        let within: Vec<Event> = events.iter().filter(within).cloned().collect();
        Ok((Path::of(steps), Together::of(&within, &since, now)))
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
