//! What went wrong in a conversation, found without being asked for each.
//!
//! A turn that has ended is searched once, and what was found stays in the index. One that goes on is searched each time.
//!
//! # Limits
//!
//! - Only what the recording and the journal tell can be found. That an answer is wrong is not in either.
//! - A call counts as a check when its command looks like one, such as the tests of a project.

use super::view::stored;
use super::{Index, Result};
use crate::event::{Kind, State, numbered};
use rusqlite::{Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// How long somebody may wait for the first word of a reply before it counts as stalled, in microseconds.
const LONG_WAIT: u64 = 60_000_000;
/// How long a call may take that starts no process.
const LONG_CALL: u64 = 600_000_000;
/// From how many failures in a row on a tool counts as failing again and again, each time with something else.
const IN_A_ROW: u64 = 3;
/// A request costs far more than the others when it costs this many times as much as half of them and at least this many
/// micro-dollars.
const TIMES: u64 = 5;
const LEAST_COST: u64 = 50_000;
/// How many requests say what is usual, and how many are too few for that.
const USUAL: u32 = 1_000;
const TOO_FEW: usize = 5;
/// Tests, builds and linters that `recode_tape::receipt::is_check` leaves out. What a model is told depends on the list
/// there, so it stays as it is.
const MORE_CHECKS: [&str; 26] = [
    "node --test",
    "deno test",
    "npm run typecheck",
    "swift test",
    "swift build",
    "dotnet test",
    "dotnet build",
    "gradle test",
    "gradlew test",
    "gradle check",
    "gradlew check",
    "mvn test",
    "mvn -q test",
    "mvn verify",
    "ctest",
    "make check",
    "rspec",
    "rake test",
    "rails test",
    "phpunit",
    "mix test",
    "zig build test",
    "tox -e",
    "golangci-lint",
    "biome check",
    "shellcheck",
];
/// How long a search holds others off.
const SEARCH_TIME: Duration = Duration::from_millis(40);

numbered! {
    /// What can go wrong.
    Wrong {
        /// A call failed.
        Call = 0,
        /// The tests of the project or another check failed.
        Check = 1,
        /// A request to a model failed.
        Request = 2,
        Helper = 3,
        /// The same call failed again. `other` is the first of them, which has a finding of its own.
        Repeated = 4,
        /// Nothing came for a long time.
        Stalled = 5,
        /// A file could not be edited because something else had changed it.
        Conflict = 6,
        /// A request had messages less than the one before it, and no summary of them.
        Forgotten = 7,
        /// Nobody knows how it ended.
        NoResult = 8,
        /// A request cost far more than the others.
        Cost = 9,
        /// The turn ended before the agent was done.
        Interrupted = 10,
        /// Calls of one tool failed one after the other, not all of them the same call.
        InARow = 11,
    }
}

/// Something that went wrong.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub id: i64,
    pub wrong: Wrong,
    pub turn: i64,
    pub event: i64,
    /// The first of several.
    pub other: Option<i64>,
    /// The same call later in the turn, when it went well.
    pub settled: Option<i64>,
    /// How many failures, how many microseconds, how many messages, or how many micro-dollars.
    pub amount: u64,
}

/// Whether a command looks like a check of the project.
fn is_check(command: &str) -> bool {
    let command_low = command.to_ascii_lowercase();
    recode_tape::receipt::is_check(command)
        || MORE_CHECKS.iter().any(|check| command_low.contains(check))
}

/// An event that went wrong.
struct Bad {
    id: i64,
    kind: Kind,
    by: u32,
    name: String,
    label: String,
    state: State,
    parent: Option<i64>,
    input: Option<i64>,
    code: Option<String>,
}

/// The findings of one turn.
struct Search<'a> {
    index: &'a Index,
    turn: i64,
    last: i64,
    found: Vec<Finding>,
}

impl Search<'_> {
    fn put(&mut self, wrong: Wrong, event: i64, amount: u64) -> &mut Finding {
        self.found.push(Finding {
            id: 0,
            wrong,
            turn: self.turn,
            event,
            other: None,
            settled: None,
            amount,
        });
        let last = self.found.len() - 1;
        &mut self.found[last]
    }

    fn turn_itself(&mut self) -> Result<()> {
        let event = self.index.event(self.turn)?;
        if let Some(event) = event
            && matches!(event.state, State::Stopped | State::Unknown)
        {
            self.put(Wrong::Interrupted, event.id, 1);
            self.half_done()?;
        }
        Ok(())
    }

    /// Calls that were stopped with the turn after they had begun to do something.
    fn half_done(&mut self) -> Result<()> {
        let mut read = self.index.db.prepare_cached(
            "SELECT e.id FROM events e JOIN calls c ON c.event = e.id \
             WHERE e.id > ?1 AND e.id <= ?2 AND e.state = 4 AND c.effect > 0 AND c.code IS NOT 'not_run' \
               AND NOT EXISTS (SELECT 1 FROM events a WHERE a.parent = e.id AND a.kind = 4 AND a.state <> 1)",
        )?;
        let calls = read.query_map([self.turn, self.last], |row| row.get(0))?;
        for call in calls {
            self.put(Wrong::NoResult, call?, 1);
        }
        Ok(())
    }

    fn bad(&self) -> Result<Vec<Bad>> {
        let mut read = self.index.db.prepare_cached(
            "SELECT e.id, e.kind, e.by, n.name, e.label, e.state, e.parent, c.input, c.code \
             FROM events e JOIN names n ON n.id = e.name LEFT JOIN calls c ON c.event = e.id \
             WHERE e.id > ?1 AND e.id <= ?2 AND e.state IN (2, 5) ORDER BY e.id",
        )?;
        let bad = read.query_map([self.turn, self.last], |row| {
            Ok(Bad {
                id: row.get(0)?,
                kind: Kind::from_number(row.get(1)?).unwrap_or(Kind::Gap),
                by: row.get(2)?,
                name: row.get(3)?,
                label: row.get(4)?,
                state: State::from_number(row.get(5)?).unwrap_or(State::Unknown),
                parent: row.get(6)?,
                input: row.get(7)?,
                code: row.get(8)?,
            })
        })?;
        Ok(bad.collect::<rusqlite::Result<_>>()?)
    }

    fn failures(&mut self) -> Result<()> {
        let bad = self.bad()?;
        // A call that failed because its helper did is not another failure.
        let helpers = bad.iter().filter(|event| event.kind == Kind::Helper);
        let told: HashSet<i64> = helpers.filter_map(|event| event.parent).collect();
        // The same call: its first and last failure, and how many.
        let mut same: Vec<(&Bad, &Bad, u64)> = Vec::new();
        let mut places: HashMap<(u32, &str, Option<i64>), usize> = HashMap::new();
        for event in &bad {
            match event.kind {
                Kind::Helper => {
                    self.put(Wrong::Helper, event.id, 1);
                }
                Kind::Request if event.state == State::Failed => {
                    self.put(Wrong::Request, event.id, 1);
                }
                // The check that the person set up belongs to no call.
                Kind::Command if event.parent == Some(self.turn) => {
                    self.put(Wrong::Check, event.id, 1);
                }
                Kind::Tool if told.contains(&event.id) => {}
                Kind::Tool | Kind::Request if event.state == State::Unknown => {
                    self.put(Wrong::NoResult, event.id, 1);
                }
                Kind::Tool if event.code.as_deref() == Some("changed_since_read") => {
                    self.put(Wrong::Conflict, event.id, 1);
                }
                Kind::Tool => {
                    let key = (event.by, event.name.as_str(), event.input);
                    let place = *places.entry(key).or_insert(same.len());
                    match same.get_mut(place) {
                        Some(known) => (known.1, known.2) = (event, known.2 + 1),
                        None => same.push((event, event, 1)),
                    }
                }
                _ => {}
            }
        }
        for (first, last, count) in &same {
            let is_check = match first.name.as_str() {
                "verify_ui" => true,
                "execute_command" | "vm_exec" => is_check(&first.label),
                _ => false,
            };
            let wrong = if is_check { Wrong::Check } else { Wrong::Call };
            let settled = self.went_well(last)?;
            self.put(wrong, first.id, *count).settled = settled;
            if *count > 1 {
                let again = self.put(Wrong::Repeated, last.id, *count);
                (again.other, again.settled) = (Some(first.id), settled);
            }
        }
        let calls = bad.iter().filter(|event| event.kind == Kind::Tool);
        self.in_a_row(calls)
    }

    /// The same call after `call` in this turn, when it went well.
    fn went_well(&self, call: &Bad) -> Result<Option<i64>> {
        let mut read = self.index.db.prepare_cached(
            "SELECT min(e.id) FROM calls c JOIN events e ON e.id = c.event JOIN names n ON n.id = e.name \
             WHERE c.input = ?1 AND n.name = ?2 AND e.id > ?3 AND e.id <= ?4 AND e.state = 1",
        )?;
        let part = params![call.input, call.name, call.id, self.last];
        Ok(read.query_row(part, |row| row.get(0))?)
    }

    /// Calls of one tool that failed one after the other, not all with the same input.
    fn in_a_row<'b>(&mut self, calls: impl Iterator<Item = &'b Bad>) -> Result<()> {
        struct Row<'b> {
            first: &'b Bad,
            last: &'b Bad,
            count: u64,
            is_mixed: bool,
        }
        let mut rows: HashMap<(u32, &str), Row<'_>> = HashMap::new();
        let mut done = Vec::new();
        for call in calls {
            let new = Row {
                first: call,
                last: call,
                count: 1,
                is_mixed: false,
            };
            let Some(row) = rows.get_mut(&(call.by, call.name.as_str())) else {
                rows.insert((call.by, &call.name), new);
                continue;
            };
            if self.is_success_between(row.last, call)? {
                done.push(std::mem::replace(row, new));
            } else {
                row.is_mixed |= row.first.input != call.input;
                (row.last, row.count) = (call, row.count + 1);
            }
        }
        done.extend(rows.into_values());
        for row in done {
            if row.is_mixed && row.count >= IN_A_ROW {
                self.put(Wrong::InARow, row.last.id, row.count).other = Some(row.first.id);
            }
        }
        Ok(())
    }

    fn is_success_between(&self, before: &Bad, after: &Bad) -> Result<bool> {
        let mut read = self.index.db.prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM events e JOIN names n ON n.id = e.name \
               WHERE e.id > ?1 AND e.id < ?2 AND e.kind = 3 AND e.by = ?3 AND e.state = 1 AND n.name = ?4)",
        )?;
        let part = params![before.id, after.id, before.by, before.name];
        Ok(read.query_row(part, |row| row.get(0))?)
    }

    /// What the requests tell by their times, their messages and their cost.
    fn requests(&mut self, now: u64) -> Result<()> {
        let mut last_of: HashMap<u32, (i64, Option<i64>)> = HashMap::new();
        let mut read = self.index.db.prepare_cached(
            "SELECT r.event, e.by, r.start, r.first, e.until, r.tip, r.cost FROM requests r \
               JOIN events e ON e.id = r.event WHERE r.event > ?1 AND r.event <= ?2 ORDER BY r.event",
        )?;
        let mut rows = read.query([self.turn, self.last])?;
        let mut costly = Vec::new();
        while let Some(row) = rows.next()? {
            let (event, by): (i64, u32) = (row.get(0)?, row.get(1)?);
            let (start, first, until): (u64, Option<u64>, Option<u64>) =
                (row.get(2)?, row.get(3)?, row.get(4)?);
            let waited = first.or(until).unwrap_or(now).saturating_sub(start);
            if waited >= LONG_WAIT {
                self.put(Wrong::Stalled, event, waited);
            }
            let tip: Option<i64> = row.get(5)?;
            let before = match last_of.get(&by) {
                Some((_, tip)) => *tip,
                None => self.tip_before(event, by)?,
            };
            if let (Some(before), Some(tip)) = (before, tip) {
                let gone = self.index.forgotten(before, tip)?;
                if gone > 0 {
                    self.put(Wrong::Forgotten, event, gone).other =
                        last_of.get(&by).map(|(event, _)| *event);
                }
            }
            last_of.insert(by, (event, tip.or(before)));
            let cost: Option<u64> = row.get(6)?;
            costly.extend(
                cost.filter(|cost| *cost >= LEAST_COST)
                    .map(|it| (event, it)),
            );
        }
        if !costly.is_empty()
            && let Some(usual) = self.usual_cost()?
        {
            for (event, cost) in costly {
                if cost >= usual.saturating_mul(TIMES) {
                    self.put(Wrong::Cost, event, cost);
                }
            }
        }
        Ok(())
    }

    /// The last message of the last request that `by` sent before the request `event`.
    fn tip_before(&self, event: i64, by: u32) -> Result<Option<i64>> {
        if by != 0 {
            return Ok(None);
        }
        let mut read = self.index.db.prepare_cached(
            "SELECT r.tip FROM requests r JOIN events e ON e.id = r.event \
             WHERE r.event < ?1 AND e.by = 0 ORDER BY r.event DESC LIMIT 1",
        )?;
        let mut rows = read.query([event])?;
        rows.next()?.map_or(Ok(None), |row| Ok(row.get(0)?))
    }

    /// What half of the last requests cost at most.
    fn usual_cost(&self) -> Result<Option<u64>> {
        let mut read = self.index.db.prepare_cached(
            "SELECT cost FROM requests WHERE event <= ?1 AND cost IS NOT NULL ORDER BY event DESC LIMIT ?2",
        )?;
        let costs = read.query_map(params![self.last, USUAL], |row| row.get(0))?;
        let mut costs: Vec<u64> = costs.collect::<rusqlite::Result<_>>()?;
        costs.sort_unstable();
        let has_enough = costs.len() >= TOO_FEW;
        Ok(costs.get(costs.len() / 2).copied().filter(|_| has_enough))
    }

    /// Calls that took very long though they started no process and nobody was asked.
    fn long_calls(&mut self, now: u64) -> Result<()> {
        let mut read = self.index.db.prepare_cached(
            "SELECT e.id, coalesce(e.until, ?3) - e.start FROM events e \
             WHERE e.id > ?1 AND e.id <= ?2 AND e.kind = 3 AND coalesce(e.until, ?3) - e.start >= ?4 \
               AND NOT EXISTS (SELECT 1 FROM events p WHERE p.parent = e.id AND p.kind IN (4, 5, 6))",
        )?;
        let part = params![self.turn, self.last, stored(now), stored(LONG_CALL)];
        let calls = read.query_map(part, |row| Ok((row.get(0)?, row.get(1)?)))?;
        for call in calls {
            let (event, took) = call?;
            self.put(Wrong::Stalled, event, took);
        }
        Ok(())
    }
}

impl Index {
    /// How many messages that `before` ends with are not among those that `now` ends with, when no summary took their
    /// place.
    fn forgotten(&self, before: i64, now: i64) -> Result<u64> {
        let mut read = self
            .db
            .prepare_cached("SELECT up, depth, message, sort FROM links WHERE id = ?1")?;
        let mut link = |id: i64| {
            read.query_row([id], |row| {
                let (up, depth): (Option<i64>, u64) = (row.get(0)?, row.get(1)?);
                Ok((up, depth, row.get::<_, String>(2)?, row.get::<_, i64>(3)?))
            })
        };
        let (mut old, mut new) = (Some(before), Some(now));
        let mut gone = Vec::new();
        let mut added = HashSet::new();
        let mut has_summary = false;
        // Up from both until they meet.
        while old != new {
            let depth = |found: &Option<(Option<i64>, u64, String, i64)>| {
                found.as_ref().map_or(0, |found| found.1)
            };
            let left = old.map(&mut link).transpose()?;
            let right = new.map(&mut link).transpose()?;
            let (left_depth, right_depth) = (depth(&left), depth(&right));
            if let Some((up, _, message, _)) = left.filter(|_| left_depth >= right_depth) {
                gone.push(message);
                old = up;
            }
            if let Some((up, _, message, sort)) = right.filter(|_| right_depth >= left_depth) {
                has_summary |= sort == crate::sort::Sort::Summary.number();
                added.insert(message);
                new = up;
            }
        }
        if has_summary {
            return Ok(0);
        }
        // One that was only sent in another form is not gone.
        let gone = gone.iter().filter(|message| !added.contains(*message));
        Ok(gone.count() as u64)
    }

    fn searched(&self, turn: i64, now: u64) -> Result<Vec<Finding>> {
        let mut search = Search {
            index: self,
            turn,
            last: self.last_of(turn)?,
            found: Vec::new(),
        };
        search.turn_itself()?;
        search.failures()?;
        search.requests(now)?;
        search.long_calls(now)?;
        let mut found = search.found;
        found.sort_by_key(|finding| (finding.event, finding.wrong));
        Ok(found)
    }

    /// Search turns that have ended and were not searched yet, for a moment. Returns whether there are more.
    pub fn search(&mut self, now: u64) -> Result<bool> {
        let begun = Instant::now();
        let next = "SELECT event FROM turns WHERE is_searched = 0 AND is_settled = 1 ORDER BY event LIMIT 1";
        let write = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let mut is_more = true;
        while begun.elapsed() < SEARCH_TIME {
            let turn = write
                .prepare_cached(next)?
                .query_map((), |row| row.get::<_, i64>(0))?
                .next()
                .transpose()?;
            let Some(turn) = turn else {
                is_more = false;
                break;
            };
            for finding in self.searched(turn, now)? {
                write
                    .prepare_cached(
                        "INSERT INTO findings (turn, wrong, event, other, settled, amount) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )?
                    .execute(params![
                        finding.turn,
                        finding.wrong.number(),
                        finding.event,
                        finding.other,
                        finding.settled,
                        stored(finding.amount)
                    ])?;
            }
            write
                .prepare_cached("UPDATE turns SET is_searched = 1 WHERE event = ?1")?
                .execute([turn])?;
        }
        write.commit()?;
        Ok(is_more)
    }

    /// What went wrong, from the finding after the one with the id `after` on, at most `limit`. What is not in the index
    /// yet comes last.
    pub fn findings(&self, after: i64, limit: u32, now: u64) -> Result<Vec<Finding>> {
        let mut read = self.db.prepare_cached(
            "SELECT id, turn, wrong, event, other, settled, amount FROM findings WHERE id > ?1 ORDER BY id LIMIT ?2",
        )?;
        let found = read.query_map(params![after, limit], |row| {
            Ok(Finding {
                id: row.get(0)?,
                turn: row.get(1)?,
                wrong: Wrong::from_number(row.get(2)?).unwrap_or(Wrong::Call),
                event: row.get(3)?,
                other: row.get(4)?,
                settled: row.get(5)?,
                amount: row.get(6)?,
            })
        })?;
        let mut found: Vec<Finding> = found.collect::<rusqlite::Result<_>>()?;
        if found.len() == limit as usize {
            return Ok(found);
        }
        let last = "SELECT coalesce(max(id), 0) FROM findings";
        let mut last: i64 = self.db.query_row(last, (), |row| row.get(0))?;
        let mut read = self
            .db
            .prepare_cached("SELECT event FROM turns WHERE is_settled = 0 ORDER BY event")?;
        let open = read.query_map((), |row| row.get(0))?;
        for turn in open.collect::<rusqlite::Result<Vec<i64>>>()? {
            for mut finding in self.searched(turn, now)? {
                last += 1;
                finding.id = last;
                if last > after && found.len() < limit as usize {
                    found.push(finding);
                }
            }
        }
        Ok(found)
    }
}
