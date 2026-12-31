//! Looking at the events: a part of the timeline, a filtered list, one event, and sums.

use super::write::{CROWD, LEVELS, ROWS, mark};
use super::{Body, Index, Result};
use crate::event::{Crowd, Event, Kind, Lane, State};
use crate::sort::Sort;
use recode_core::Usage;
use rusqlite::types::{ToSql, Value};
use rusqlite::{OptionalExtension as _, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

const COLUMNS: &str = "e.id, e.kind, e.track, e.by, e.turn, e.parent, e.start, e.until, e.state, n.name, e.label, e.of, \
                       e.mid \
                       FROM events e JOIN names n ON n.id = e.name";
/// The last event of the conversation's own agent that is known by an id. In this order, the index gives it first.
pub(super) const LAST_OF_ITS_OWN: &str =
    "e.mark = ? AND e.of = ? AND e.by = 0 ORDER BY e.turn DESC, e.id DESC LIMIT 1";
/// Whether an event went wrong on its own: a command says the same as the call that ran it, and a turn the same as what
/// failed in it. The events of a turn come after it and before the next one, so the next failure tells whether it has one.
pub(super) const FAILED_ITSELF: &str = "e.state IN (2, 5) \
     AND NOT (e.kind = 5 AND coalesce((SELECT state FROM events WHERE id = e.parent), 1) IN (2, 5)) \
     AND NOT (e.kind = 0 AND e.id IS (SELECT turn FROM events WHERE id > e.id AND state IN (2, 5) ORDER BY id LIMIT 1))";
/// How many ids a search looks at before it checks the time.
const SEARCHED_AT_ONCE: i64 = 20_000;
/// How long a search may take before it says where to go on.
const SEARCH_TIME: Duration = Duration::from_millis(40);
/// Pauses shorter than this do not split what is shown as one piece of work, in microseconds.
const SHORT_PAUSE: u64 = 5_000_000;
const MOST_PIECES: usize = 1_000;

/// Which events are wanted. An empty list means all.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub kinds: Vec<Kind>,
    pub states: Vec<State>,
    /// Who did it, by number.
    pub by: Vec<u32>,
    /// The tool, the model, or the kind of the message or helper.
    pub names: Vec<String>,
    /// A part of the name or label. Capitals do not matter.
    pub text: String,
}

/// Events in the order they began.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct List {
    pub events: Vec<Event>,
    /// The id to go on after. `None` at the end.
    pub next: Option<i64>,
}

/// The ids between which everything is that began in a part of the timeline, and the times of that part.
pub(super) struct Between {
    pub first: i64,
    pub last: i64,
    from: i64,
    until: i64,
}

impl Between {
    /// For `WHERE id BETWEEN ?1 AND ?2 AND start >= ?3 AND start < ?4`.
    pub fn values(&self) -> [i64; 4] {
        [self.first, self.last, self.from, self.until]
    }

    /// The same with `now` as the fifth.
    pub fn values_at(&self, now: u64) -> [i64; 5] {
        let [first, last, from, until] = self.values();
        [first, last, from, until, stored(now)]
    }
}

/// A part of the timeline.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Window {
    pub events: Vec<Event>,
    /// Rows where there is too much for one event at a time.
    pub crowds: Vec<Crowd>,
}

/// A request in numbers. What nobody reported is `None`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Numbers {
    pub step: u32,
    /// When the first word of the reply came.
    pub first: Option<u64>,
    pub usage: Usage,
    /// In micro-dollars, by the price list.
    pub cost: Option<u64>,
    pub hash: String,
    pub stop: Option<String>,
    pub code: Option<String>,
    /// How many tokens the model can take in.
    pub context: Option<u64>,
    /// How many tokens the request could count as at most when it was sent.
    #[serde(skip)]
    pub most: Option<u64>,
}

/// A message as a request carried it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sent {
    /// The same in two requests when it is the same message in the same place.
    pub link: i64,
    pub message: String,
    pub sort: Sort,
    pub body: Body,
}

/// Sums over everything that began in a part of the timeline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    pub requests: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
    /// In micro-dollars. At least this much, when there are requests [`Self::without_cost`].
    pub cost: Option<u64>,
    pub without_cost: u64,
    /// Requests of which nobody said how many tokens they had. The sums are without them.
    pub without_tokens: u64,
    /// Processor time of processes that calls started, in microseconds, and the most memory one of them had, in bytes.
    pub cpu: Option<u64>,
    pub peak: Option<u64>,
}

/// Somebody who did something: the main agent or a helper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Agent {
    pub by: u32,
    pub event: i64,
    pub kind: String,
    pub label: String,
    pub state: State,
}

/// How many events have a name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Name {
    pub kind: Kind,
    pub name: String,
    pub count: u64,
    pub failed: u64,
}

/// How much is in the index, which is known at once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Size {
    pub events: u64,
    pub failures: u64,
    /// How many rows each lane has.
    pub lanes: Vec<(Lane, u32)>,
    pub is_open: bool,
    /// The time of the last thing that was recorded. 0 when nothing was.
    pub last: u64,
}

/// What is in the index.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Summary {
    pub events: u64,
    pub failures: u64,
    pub turns: u64,
    /// How many of the turns were recorded. Of the others only the journal is known.
    pub recorded: u64,
    /// How many rows each lane has.
    pub lanes: Vec<(Lane, u32)>,
    pub names: Vec<Name>,
    /// The helpers, the last ones first when there are very many.
    pub agents: Vec<Agent>,
    /// From when to when something happened. What is between two of these is a long pause.
    pub busy: Vec<(u64, u64)>,
    pub is_open: bool,
    /// Events that are known to be missing, lines that are damaged, and lines of a later version.
    pub lost: u64,
    pub damaged: u64,
    pub unknown: u64,
    pub is_full: bool,
}

fn event(row: &Row<'_>) -> rusqlite::Result<Event> {
    let track: i64 = row.get(2)?;
    Ok(Event {
        id: row.get(0)?,
        kind: Kind::from_number(row.get(1)?).unwrap_or(Kind::Gap),
        lane: Lane::from_number(track / ROWS).unwrap_or(Lane::Agent),
        row: u32::try_from(track % ROWS).unwrap_or(0),
        by: row.get(3)?,
        turn: row.get(4)?,
        parent: row.get(5)?,
        start: row.get(6)?,
        end: row.get(7)?,
        state: State::from_number(row.get(8)?).unwrap_or(State::Unknown),
        name: row.get(9)?,
        label: row.get(10)?,
        of: row.get(11)?,
        mid: row.get(12)?,
    })
}

/// A time as SQLite can hold it.
pub(super) fn stored(time: u64) -> i64 {
    i64::try_from(time).unwrap_or(i64::MAX)
}

impl Filter {
    /// The conditions, each with an `AND` before it, and their values.
    fn conditions(&self) -> (String, Vec<Value>) {
        let mut sql = String::new();
        let mut values = Vec::new();
        let mut among = |column: &str, mut numbers: Vec<i64>| {
            numbers.sort_unstable();
            numbers.dedup();
            if !numbers.is_empty() {
                let list: Vec<String> = numbers.iter().map(i64::to_string).collect();
                // The words of the index of failures, which is only used for the same ones.
                let _ = write!(sql, " AND {column} IN ({})", list.join(", "));
            }
        };
        among(
            "e.kind",
            self.kinds.iter().map(|kind| kind.number()).collect(),
        );
        among(
            "e.state",
            self.states.iter().map(|state| state.number()).collect(),
        );
        among("e.by", self.by.iter().map(|by| i64::from(*by)).collect());
        if !self.names.is_empty() {
            let marks = vec!["?"; self.names.len()].join(", ");
            let _ = write!(
                sql,
                " AND e.name IN (SELECT id FROM names WHERE name IN ({marks}))"
            );
            values.extend(self.names.iter().cloned().map(Value::Text));
        }
        let text = self.text.trim();
        if !text.is_empty() {
            let escaped = text.replace('\\', "\\\\").replace('%', "\\%");
            let like = format!("%{}%", escaped.replace('_', "\\_"));
            sql.push_str(" AND (e.label LIKE ? ESCAPE '\\' OR n.name LIKE ? ESCAPE '\\')");
            values.extend([Value::Text(like.clone()), Value::Text(like)]);
        }
        (sql, values)
    }
}

impl Index {
    fn events(&self, sql: &str, values: impl IntoIterator<Item = Value>) -> Result<Vec<Event>> {
        let mut read = self.db.prepare_cached(sql)?;
        let events = read.query_map(params_from_iter(values), event)?;
        Ok(events.collect::<rusqlite::Result<_>>()?)
    }

    /// The events for which `condition` holds, which can go on with an order and a limit.
    pub(super) fn those_where(&self, condition: &str, values: &[&dyn ToSql]) -> Result<Vec<Event>> {
        let sql = format!("SELECT {COLUMNS} WHERE {condition}");
        let mut read = self.db.prepare_cached(&sql)?;
        let events = read.query_map(values, event)?;
        Ok(events.collect::<rusqlite::Result<_>>()?)
    }

    fn last_id(&self) -> Result<i64> {
        let sql = "SELECT coalesce(max(id), 0) FROM events";
        Ok(self.db.query_row(sql, (), |row| row.get(0))?)
    }

    /// The event with this id.
    pub fn event(&self, id: i64) -> Result<Option<Event>> {
        let sql = format!("SELECT {COLUMNS} WHERE e.id = ?");
        Ok(self.events(&sql, [Value::Integer(id)])?.pop())
    }

    /// The events with these ids.
    pub fn those(&self, ids: &[i64]) -> Result<Vec<Event>> {
        let mut found = Vec::with_capacity(ids.len());
        for id in ids {
            found.extend(self.event(*id)?);
        }
        Ok(found)
    }

    /// What this event has as parts of it, in order, at most `limit`.
    pub fn parts(&self, id: i64, limit: u32) -> Result<Vec<Event>> {
        let sql = format!("SELECT {COLUMNS} WHERE e.parent = ? ORDER BY e.id LIMIT {limit}");
        self.events(&sql, [Value::Integer(id)])
    }

    /// The event that the conversation knows by the id `of`: a call, a message, or the request that a message answers. In
    /// older conversations several calls can share an id. The conversation shows the last of them, and this is that one.
    pub fn find(&self, of: &str) -> Result<Option<Event>> {
        let last = |which: &str| -> Result<Option<Event>> {
            let sql = format!("SELECT {COLUMNS} WHERE {which}");
            let values = [Value::Integer(mark(of)), Value::Text(of.to_owned())];
            Ok(self.events(&sql, values)?.pop())
        };
        match last(LAST_OF_ITS_OWN)? {
            Some(own) => Ok(Some(own)),
            None => last("e.mark = ? AND e.of = ? ORDER BY e.by, e.id DESC LIMIT 1"),
        }
    }

    /// Events after the one with the id `after`, at most `limit`. A search that takes long ends early and says where to
    /// go on.
    pub fn list(&self, filter: &Filter, after: i64, limit: u32) -> Result<List> {
        self.among(
            filter,
            (after.saturating_add(1), self.last_id()?),
            limit,
            false,
        )
    }

    /// As [`Index::list`], but the last events before the one with the id `before`, and where to go on before.
    pub fn list_before(&self, filter: &Filter, before: i64, limit: u32) -> Result<List> {
        let last = self.last_id()?.min(before.saturating_sub(1));
        self.among(filter, (1, last), limit, true)
    }

    /// Events with an id from `first` to `last`, from the end when `is_back`.
    fn among(
        &self,
        filter: &Filter,
        (mut first, mut last): (i64, i64),
        limit: u32,
        is_back: bool,
    ) -> Result<List> {
        let (conditions, values) = filter.conditions();
        let order = if is_back { "DESC" } else { "ASC" };
        let sql = format!(
            "SELECT {COLUMNS} WHERE e.id BETWEEN ? AND ?{conditions} ORDER BY e.id {order} LIMIT ?"
        );
        let begun = Instant::now();
        let mut events: Vec<Event> = Vec::new();
        while first <= last {
            let (from, until) = if is_back {
                (first.max(last - SEARCHED_AT_ONCE + 1), last)
            } else {
                (first, last.min(first + SEARCHED_AT_ONCE - 1))
            };
            let left = i64::from(limit) - events.len() as i64;
            let mut all = vec![Value::Integer(from), Value::Integer(until)];
            all.extend(values.iter().cloned());
            all.push(Value::Integer(left));
            let found = self.events(&sql, all)?;
            let is_full = found.len() as i64 == left;
            let reached = found.last().filter(|_| is_full).map(|event| event.id);
            events.extend(found);
            if is_back {
                last = reached.unwrap_or(from) - 1;
            } else {
                first = reached.unwrap_or(until) + 1;
            }
            if is_full || begun.elapsed() > SEARCH_TIME {
                break;
            }
        }
        let next = (first <= last).then_some(if is_back { last + 1 } else { first - 1 });
        if is_back {
            events.reverse();
        }
        Ok(List { events, next })
    }

    /// The first event after the one with the id `after` that `filter` lets through.
    pub fn next(&self, after: i64, filter: &Filter) -> Result<Option<Event>> {
        self.nearest("e.id > ?", "ORDER BY e.id", after, filter)
    }

    /// The last event before the one with the id `before` that `filter` lets through.
    pub fn previous(&self, before: i64, filter: &Filter) -> Result<Option<Event>> {
        self.nearest("e.id < ?", "ORDER BY e.id DESC", before, filter)
    }

    /// The first event after the one with the id `after` that went wrong on its own.
    pub fn next_failure(&self, after: i64) -> Result<Option<Event>> {
        let sql =
            format!("SELECT {COLUMNS} WHERE e.id > ? AND {FAILED_ITSELF} ORDER BY e.id LIMIT 1");
        Ok(self.events(&sql, [Value::Integer(after)])?.pop())
    }

    /// The last event before the one with the id `before` that went wrong on its own.
    pub fn previous_failure(&self, before: i64) -> Result<Option<Event>> {
        let sql = format!(
            "SELECT {COLUMNS} WHERE e.id < ? AND {FAILED_ITSELF} ORDER BY e.id DESC LIMIT 1"
        );
        Ok(self.events(&sql, [Value::Integer(before)])?.pop())
    }

    fn nearest(&self, side: &str, order: &str, id: i64, filter: &Filter) -> Result<Option<Event>> {
        let (conditions, values) = filter.conditions();
        let sql = format!("SELECT {COLUMNS} WHERE {side}{conditions} {order} LIMIT 1");
        let values = std::iter::once(Value::Integer(id)).chain(values);
        Ok(self.events(&sql, values)?.pop())
    }

    /// The last event that began at `time` or before it.
    pub fn at(&self, time: u64) -> Result<Option<Event>> {
        let mut last = None;
        for track in self.tracks()? {
            last = last.max(self.reaching(track, time)?.map(|(id, _)| id));
        }
        last.map_or(Ok(None), |id| self.event(id))
    }

    fn tracks(&self) -> Result<Vec<i64>> {
        let mut read = self
            .db
            .prepare_cached("SELECT track FROM tracks ORDER BY track")?;
        let tracks = read.query_map((), |row| row.get(0))?;
        Ok(tracks.collect::<rusqlite::Result<_>>()?)
    }

    /// The last event of a track that began at `time` or before it: its id, and which one of the track it is.
    fn reaching(&self, track: i64, time: u64) -> Result<Option<(i64, i64)>> {
        let mut read = self.db.prepare_cached(
            "SELECT id, nth FROM events WHERE track = ?1 AND start <= ?2 \
             ORDER BY start DESC, id DESC LIMIT 1",
        )?;
        let found = read.query_row(params![track, stored(time)], |row| {
            Ok((row.get(0)?, row.get(1)?))
        });
        Ok(found.optional()?)
    }

    /// What there is between `from` and `until`. A row with more than `most` events is summed up.
    pub fn window(&self, from: u64, until: u64, most: u32) -> Result<Window> {
        let (mut events, mut crowds) = (Vec::new(), Vec::new());
        let sql = format!(
            "SELECT {COLUMNS} WHERE e.track = ? AND e.start BETWEEN ? AND ? \
               AND (e.until IS NULL OR e.until >= ?)"
        );
        for track in self.tracks()? {
            let Some((_, last)) = self.reaching(track, until)? else {
                continue;
            };
            let reaching = self.reaching(track, from)?;
            let first = reaching.map_or(0, |(_, nth)| nth);
            if last - first < i64::from(most.max(1)) {
                let start = match reaching {
                    Some((id, _)) => self.start(id)?,
                    None => 0,
                };
                let values = [track, start, stored(until), stored(from)];
                events.extend(self.events(&sql, values.map(Value::Integer))?);
            } else {
                self.crowds(track, first, last, most, &mut crowds)?;
            }
        }
        events.sort_unstable_by_key(|event| event.id);
        Ok(Window { events, crowds })
    }

    fn start(&self, id: i64) -> Result<i64> {
        let mut read = self
            .db
            .prepare_cached("SELECT start FROM events WHERE id = ?1")?;
        Ok(read.query_row([id], |row| row.get(0))?)
    }

    fn crowds(
        &self,
        track: i64,
        first: i64,
        last: i64,
        most: u32,
        into: &mut Vec<Crowd>,
    ) -> Result<()> {
        let (mut level, mut size) = (1, CROWD);
        while level < LEVELS && (last - first) / size >= i64::from(most) {
            level += 1;
            size *= CROWD;
        }
        let mut read = self.db.prepare_cached(
            "SELECT start, until, count, failed, busy FROM crowds \
             WHERE level = ?1 AND track = ?2 AND nth BETWEEN ?3 AND ?4 ORDER BY nth",
        )?;
        let found = read.query_map(params![level, track, first / size, last / size], |row| {
            Ok(Crowd {
                lane: Lane::from_number(track / ROWS).unwrap_or(Lane::Agent),
                row: u32::try_from(track % ROWS).unwrap_or(0),
                start: row.get(0)?,
                until: row.get(1)?,
                count: row.get(2)?,
                failed: row.get(3)?,
                busy: row.get(4)?,
            })
        })?;
        for crowd in found {
            into.push(crowd?);
        }
        Ok(())
    }

    /// The numbers of a request.
    pub fn request(&self, event: i64) -> Result<Option<Numbers>> {
        let mut read = self.db.prepare_cached(
            "SELECT step, first, input, output, cache_read, cache_write, reasoning, searches, cost, hash, stop, code, \
               context, most FROM requests WHERE event = ?1",
        )?;
        let found = read.query_row([event], |row| {
            Ok(Numbers {
                step: row.get(0)?,
                first: row.get(1)?,
                usage: Usage {
                    input: row.get(2)?,
                    output: row.get(3)?,
                    cache_read: row.get(4)?,
                    cache_write: row.get(5)?,
                    reasoning: row.get(6)?,
                    web_searches: row.get(7)?,
                    ..Usage::default()
                },
                cost: row.get(8)?,
                hash: row.get(9)?,
                stop: row.get(10)?,
                code: row.get(11)?,
                context: row.get(12)?,
                most: row.get(13)?,
            })
        });
        Ok(found.optional()?)
    }

    /// The link of the last message that the request `event` carried. `None` when nobody recorded which it carried.
    pub(super) fn last_sent(&self, event: i64) -> Result<Option<i64>> {
        let sql = "SELECT tip FROM requests WHERE event = ?1";
        let mut read = self.db.prepare_cached(sql)?;
        let tip = read.query_row([event], |row| row.get(0)).optional()?;
        Ok(tip.flatten())
    }

    /// Where to look for what began from `from` on and before `until`. In each row of the timeline later events have
    /// higher ids, so two looks at each row are enough and the rest of the conversation is not read.
    pub(super) fn ids_between(&self, from: u64, until: u64) -> Result<Between> {
        let (from, until) = (stored(from), stored(until));
        let mut read = self.db.prepare_cached(
            "SELECT coalesce(min(first), 1), coalesce(max(last), 0) FROM (SELECT \
               (SELECT e.id FROM events e WHERE e.track = t.track AND e.start >= ?1 \
                ORDER BY e.start, e.id LIMIT 1) AS first, \
               (SELECT e.id FROM events e WHERE e.track = t.track AND e.start < ?2 \
                ORDER BY e.start DESC, e.id DESC LIMIT 1) AS last \
             FROM tracks t)",
        )?;
        let (first, last) = read.query_row([from, until], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(Between {
            first,
            last,
            from,
            until,
        })
    }

    /// Sums over what began from `from` on and before `until`.
    pub fn totals(&self, from: u64, until: u64) -> Result<Totals> {
        let part = self.ids_between(from, until)?.values();
        let requests = "SELECT count(*), sum(input), sum(output), sum(cache_read), sum(cache_write), sum(reasoning), \
                          sum(cost), count(*) - count(cost), count(*) - count(coalesce(input, output)) \
                        FROM requests WHERE event BETWEEN ?1 AND ?2 AND start >= ?3 AND start < ?4";
        let mut totals = self.db.prepare_cached(requests)?.query_row(part, |row| {
            Ok(Totals {
                requests: row.get(0)?,
                input: row.get(1)?,
                output: row.get(2)?,
                cache_read: row.get(3)?,
                cache_write: row.get(4)?,
                reasoning: row.get(5)?,
                cost: row.get(6)?,
                without_cost: row.get(7)?,
                without_tokens: row.get(8)?,
                cpu: None,
                peak: None,
            })
        })?;
        let commands = "SELECT sum(cpu), max(peak) FROM commands \
                        WHERE event BETWEEN ?1 AND ?2 AND start >= ?3 AND start < ?4";
        (totals.cpu, totals.peak) = self
            .db
            .prepare_cached(commands)?
            .query_row(part, |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(totals)
    }

    /// What is in the index.
    pub fn summary(&self) -> Result<Summary> {
        let count = |sql: &str| self.db.query_row(sql, (), |row| row.get::<_, u64>(0));
        let mut names = Vec::new();
        let mut read = self.db.prepare_cached(
            "SELECT kind, name, count, failed FROM names ORDER BY kind, count DESC",
        )?;
        let mut rows = read.query(())?;
        while let Some(row) = rows.next()? {
            names.extend(Kind::from_number(row.get(0)?).map(|kind| {
                Ok::<_, rusqlite::Error>(Name {
                    kind,
                    name: row.get(1)?,
                    count: row.get(2)?,
                    failed: row.get(3)?,
                })
            }));
        }
        let names = names.into_iter().collect::<rusqlite::Result<Vec<_>>>()?;
        let progress = &self.live.progress;
        Ok(Summary {
            events: names.iter().map(|name| name.count).sum(),
            failures: names.iter().map(|name| name.failed).sum(),
            turns: count("SELECT count(*) FROM turns")?,
            recorded: count("SELECT count(*) FROM turns WHERE is_recorded")?,
            lanes: self.lanes()?,
            names,
            agents: self.agents(200)?,
            busy: self.busy()?,
            is_open: !self.live.open.is_empty(),
            lost: progress.lost,
            damaged: progress.damaged,
            unknown: progress.unknown,
            is_full: progress.is_full,
        })
    }

    /// How much is in the index.
    pub fn size(&self) -> Result<Size> {
        let sql = "SELECT coalesce(sum(count), 0), coalesce(sum(failed), 0) FROM names";
        let mut read = self.db.prepare_cached(sql)?;
        let (events, failures) = read.query_row((), |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(Size {
            events,
            failures,
            lanes: self.lanes()?,
            is_open: !self.live.open.is_empty(),
            last: self.live.progress.last,
        })
    }

    fn lanes(&self) -> Result<Vec<(Lane, u32)>> {
        let mut lanes: Vec<(Lane, u32)> = Vec::new();
        for track in self.tracks()? {
            let row = u32::try_from(track % ROWS).unwrap_or(0) + 1;
            match (lanes.last_mut(), Lane::from_number(track / ROWS)) {
                (Some((last, rows)), Some(lane)) if *last == lane => *rows = row,
                (_, Some(lane)) => lanes.push((lane, row)),
                _ => {}
            }
        }
        Ok(lanes)
    }

    fn agents(&self, most: u32) -> Result<Vec<Agent>> {
        let first = Lane::Helpers.number() * ROWS;
        let sql = format!(
            "SELECT {COLUMNS} WHERE e.track >= ? AND e.track < ? AND e.kind = {} ORDER BY e.id DESC LIMIT {most}",
            Kind::Helper.number()
        );
        let rows = [Value::Integer(first), Value::Integer(first + ROWS)];
        let helpers = self.events(&sql, rows)?.into_iter();
        let agents = helpers.map(|event| Agent {
            by: event.by,
            event: event.id,
            kind: event.name,
            label: event.label,
            state: event.state,
        });
        Ok(agents.collect())
    }

    /// The times at which something happened, with short pauses left out.
    fn busy(&self) -> Result<Vec<(u64, u64)>> {
        let mut read = self
            .db
            .prepare_cached("SELECT start, coalesce(until, ?1) FROM turns ORDER BY event")?;
        let last = stored(self.live.progress.last);
        let turns = read.query_map([last], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let turns: Vec<(u64, u64)> = turns.collect::<rusqlite::Result<_>>()?;
        let mut pause = SHORT_PAUSE;
        loop {
            let mut pieces: Vec<(u64, u64)> = Vec::new();
            for (start, until) in &turns {
                match pieces.last_mut() {
                    Some(piece) if start.saturating_sub(piece.1) < pause => {
                        piece.1 = piece.1.max(*until);
                    }
                    _ => pieces.push((*start, (*until).max(*start))),
                }
            }
            if pieces.len() <= MOST_PIECES {
                return Ok(pieces);
            }
            pause *= 4;
        }
    }
}
