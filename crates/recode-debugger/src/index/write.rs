//! Putting events into the index: which row they get, and the sums over many of them.

use super::{Reading, Result};
use crate::event::{Kind, Lane, State};
use recode_core::TakeId;
use recode_store::Store;
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// How many events a crowd of the first level has, and crowds one of the next.
pub(super) const CROWD: i64 = 32;
pub(super) const LEVELS: i64 = 3;
/// Rows in one lane. A track is its lane times this and its row.
pub(super) const ROWS: i64 = 1_000;
/// More changed events than this are not named one by one.
const MOST_CHANGED: usize = 2_000;

/// An event that goes on.
#[derive(Clone, Debug)]
pub(super) struct Open {
    pub id: i64,
    pub turn: Option<i64>,
}

/// A row in a lane.
#[derive(Clone, Copy, Default)]
struct Track {
    count: i64,
    /// From when on it is free. The end of time while an event of it goes on.
    until: u64,
    is_changed: bool,
}

/// Whose last request was which, and what it carried.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Actor {
    pub event: Option<i64>,
    pub request: Option<i64>,
    pub tip: Option<i64>,
    pub rest: Option<i64>,
}

/// Sums that wait to be added to those in the table.
#[derive(Clone, Copy)]
struct Sums {
    start: u64,
    until: u64,
    count: i64,
    failed: i64,
    busy: i64,
}

/// How far the index is. Kept as one JSON value.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Progress {
    /// Goes up with every change, so that a process sees that another one was here.
    pub stamp: u64,
    pub offset: u64,
    pub last_line: Option<u64>,
    pub made: Option<u64>,
    /// The time of the last line.
    pub last: u64,
    /// The turn that goes on, with its run.
    pub turn: Option<(i64, String)>,
    /// The journal's runs up to this one are in, and its messages up to this one were looked at.
    pub run: u64,
    pub message: u64,
    /// Whether the last run that is in was recorded.
    pub was_recorded: bool,
    pub has_begun: bool,
    /// Whether the last turn that was recorded has not been said to have ended.
    pub is_in_turn: bool,
    pub is_full: bool,
    pub lost: u64,
    pub damaged: u64,
    pub unknown: u64,
}

/// What of the index is held in memory between two changes.
#[derive(Default)]
pub(super) struct Live {
    pub progress: Progress,
    pub open: HashMap<String, Open>,
    pub actors: BTreeMap<u32, Actor>,
    next: i64,
    tracks: BTreeMap<i64, Track>,
    names: HashMap<(Kind, String), i64>,
    counted: HashMap<i64, (i64, i64)>,
    crowds: HashMap<(i64, i64, i64), Sums>,
    touched: BTreeSet<i64>,
    are_too_many: bool,
}

impl Live {
    pub fn load(db: &Connection) -> Result<Self> {
        let mut live = Self {
            progress: progress(db)?,
            ..Self::default()
        };
        let last: Option<i64> = db.query_row("SELECT MAX(id) FROM events", (), |row| row.get(0))?;
        live.next = last.unwrap_or(0) + 1;
        let mut read = db.prepare("SELECT key, event, turn FROM open")?;
        let open = read.query_map((), |row| {
            let (id, turn) = (row.get(1)?, row.get(2)?);
            Ok((row.get(0)?, Open { id, turn }))
        })?;
        live.open = open.collect::<rusqlite::Result<_>>()?;
        let mut read = db.prepare("SELECT track, count, until FROM tracks")?;
        let tracks = read.query_map((), |row| {
            let track = Track {
                count: row.get(1)?,
                until: row.get::<_, Option<u64>>(2)?.unwrap_or(u64::MAX),
                is_changed: false,
            };
            Ok((row.get(0)?, track))
        })?;
        live.tracks = tracks.collect::<rusqlite::Result<_>>()?;
        let mut read = db.prepare("SELECT by, event, request, tip, rest FROM actors")?;
        let actors = read.query_map((), |row| {
            let actor = Actor {
                event: row.get(1)?,
                request: row.get(2)?,
                tip: row.get(3)?,
                rest: row.get(4)?,
            };
            Ok((row.get(0)?, actor))
        })?;
        live.actors = actors.collect::<rusqlite::Result<_>>()?;
        let mut read = db.prepare("SELECT kind, name, id FROM names")?;
        let mut rows = read.query(())?;
        while let Some(row) = rows.next()? {
            if let Some(kind) = Kind::from_number(row.get(0)?) {
                live.names.insert((kind, row.get(1)?), row.get(2)?);
            }
        }
        Ok(live)
    }

    pub fn stamp_in(db: &Connection) -> Result<u64> {
        Ok(progress(db)?.stamp)
    }

    pub fn stamp(&self) -> u64 {
        self.progress.stamp
    }

    pub fn offset(&self) -> u64 {
        self.progress.offset
    }

    pub fn made(&self) -> Option<u64> {
        self.progress.made
    }

    /// What changed since this was asked last.
    pub fn take_changed(&mut self) -> (Vec<i64>, bool) {
        let many = std::mem::take(&mut self.are_too_many);
        let touched = std::mem::take(&mut self.touched);
        (
            if many {
                Vec::new()
            } else {
                touched.into_iter().collect()
            },
            many,
        )
    }

    fn touch(&mut self, id: i64) {
        self.touched.insert(id);
        if self.touched.len() > MOST_CHANGED {
            self.touched.clear();
            self.are_too_many = true;
        }
    }

    fn crowd(&mut self, track: i64, nth: i64, more: Sums) {
        let mut group = nth;
        for level in 1..=LEVELS {
            group /= CROWD;
            let sums = self.crowds.entry((level, track, group)).or_insert(Sums {
                count: 0,
                failed: 0,
                busy: 0,
                ..more
            });
            sums.start = sums.start.min(more.start);
            sums.until = sums.until.max(more.until);
            sums.count += more.count;
            sums.failed += more.failed;
            sums.busy += more.busy;
        }
    }
}

fn progress(db: &Connection) -> Result<Progress> {
    let sql = "SELECT value FROM about WHERE name = 'progress'";
    let kept: Option<String> = db.query_row(sql, (), |row| row.get(0)).optional()?;
    let read = kept.and_then(|kept| serde_json::from_str(&kept).ok());
    Ok(read.unwrap_or_default())
}

/// An event that is to be put in.
#[derive(Clone, Copy)]
pub(super) struct New<'a> {
    pub kind: Kind,
    pub lane: Lane,
    pub by: u32,
    pub turn: Option<i64>,
    pub parent: Option<i64>,
    pub start: u64,
    pub name: &'a str,
    pub label: &'a str,
    pub of: Option<&'a str>,
}

impl New<'_> {
    pub fn at(kind: Kind, start: u64) -> Self {
        Self {
            kind,
            lane: kind.lane(),
            by: 0,
            turn: None,
            parent: None,
            start,
            name: "",
            label: "",
            of: None,
        }
    }
}

/// A call of a turn by its id: the number made from the id, the id, the turn and the agent.
pub(super) const CALL_OF_TURN: &str =
    "mark = ?1 AND of = ?2 AND turn IS ?3 AND by = ?4 AND kind = 3";

/// A number for the id something has in the conversation. Two ids can have the same.
pub(super) fn mark(of: &str) -> i64 {
    let hash = of.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash.cast_signed()
}

fn is_failure(state: State) -> i64 {
    i64::from(matches!(state, State::Failed | State::Unknown))
}

/// Puts events into the index, within one transaction.
pub(super) struct Writer<'a> {
    pub db: &'a Connection,
    pub live: &'a mut Live,
    pub journal: &'a Store,
    pub take: &'a TakeId,
}

impl Writer<'_> {
    /// The id that the next event gets.
    pub fn next_id(&self) -> i64 {
        self.live.next
    }

    /// Put in an event that goes on until something is said about `key` again.
    pub fn begin(&mut self, key: &str, new: New<'_>) -> Result<i64> {
        if let Some(open) = self.live.open.get(key) {
            return Ok(open.id);
        }
        let id = self.add(new, None, State::Open)?;
        let open = Open { id, turn: new.turn };
        self.live.open.insert(key.to_owned(), open);
        Ok(id)
    }

    /// End what goes on as `key`. Its id, when it did.
    pub fn end(&mut self, key: &str, at: u64, state: State) -> Result<Option<i64>> {
        let Some(open) = self.live.open.remove(key) else {
            return Ok(None);
        };
        self.change_end(open.id, at, state)?;
        Ok(Some(open.id))
    }

    /// End what a turn left open. It ended with the turn, whatever it was.
    pub fn end_all_of(&mut self, turn: Option<i64>, at: u64) -> Result<()> {
        let Some(turn) = turn else { return Ok(()) };
        let is_of = |open: &Open| open.turn == Some(turn);
        let open = &mut self.live.open;
        let left: Vec<i64> = open
            .values()
            .filter(|open| is_of(open))
            .map(|open| open.id)
            .collect();
        open.retain(|_, open| !is_of(open));
        for id in left {
            self.change_end(id, at, State::Stopped)?;
        }
        Ok(())
    }

    /// End everything that goes on.
    pub fn end_all(&mut self, at: u64, state: State) -> Result<()> {
        for (_, open) in std::mem::take(&mut self.live.open) {
            self.change_end(open.id, at, state)?;
        }
        self.live.progress.turn = None;
        self.live.actors.retain(|by, _| *by == 0);
        Ok(())
    }

    /// Put in an event, which goes on when it has no end.
    pub fn add(&mut self, new: New<'_>, until: Option<u64>, state: State) -> Result<i64> {
        let until = until.map(|until| until.max(new.start));
        let (track, nth) = self.place(new.lane, new.start, until);
        let id = self.live.next;
        self.live.next += 1;
        let name = self.name(new.kind, new.name)?;
        self.db
            .prepare_cached(
                "INSERT INTO events (id, kind, track, nth, by, turn, parent, start, until, state, name, label, of, mark) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?
            .execute(params![
                id,
                new.kind.number(),
                track,
                nth,
                new.by,
                new.turn,
                new.parent,
                new.start,
                until,
                state.number(),
                name,
                new.label,
                new.of,
                new.of.map(mark),
            ])?;
        let failed = is_failure(state);
        let counted = self.live.counted.entry(name).or_default();
        counted.0 += 1;
        counted.1 += failed;
        let sums = Sums {
            start: new.start,
            until: until.unwrap_or(new.start),
            count: 1,
            failed,
            busy: until.map_or(0, |until| (until - new.start).cast_signed()),
        };
        self.live.crowd(track, nth, sums);
        self.live.touch(id);
        Ok(id)
    }

    /// The first row of `lane` that is free from `start` on, and which event of it this one is.
    fn place(&mut self, lane: Lane, start: u64, until: Option<u64>) -> (i64, i64) {
        let first = lane.number() * ROWS;
        let rows = first..first + ROWS;
        let is_free = |track: &i64| {
            let known = self.live.tracks.get(track);
            known.is_none_or(|known| known.until <= start)
        };
        let track = rows.clone().find(is_free).unwrap_or(rows.end - 1);
        let place = self.live.tracks.entry(track).or_default();
        let nth = place.count;
        *place = Track {
            count: nth + 1,
            until: place.until.max(until.unwrap_or(u64::MAX)),
            is_changed: true,
        };
        (track, nth)
    }

    /// Say when and how an event ended, also when it was thought to have ended otherwise.
    pub fn change_end(&mut self, id: i64, at: u64, state: State) -> Result<()> {
        struct Was {
            kind: i64,
            track: i64,
            nth: i64,
            start: u64,
            until: Option<u64>,
            state: State,
            name: i64,
        }
        let was = self
            .db
            .prepare_cached(
                "SELECT track, nth, start, until, state, name, kind FROM events WHERE id = ?1",
            )?
            .query_row([id], |row| {
                Ok(Was {
                    track: row.get(0)?,
                    nth: row.get(1)?,
                    start: row.get(2)?,
                    until: row.get(3)?,
                    state: State::from_number(row.get(4)?).unwrap_or(State::Unknown),
                    name: row.get(5)?,
                    kind: row.get(6)?,
                })
            })
            .optional()?;
        let Some(was) = was else { return Ok(()) };
        let at = at.max(was.start);
        if was.until == Some(at) && was.state == state {
            return Ok(());
        }
        self.db
            .prepare_cached("UPDATE events SET until = ?2, state = ?3 WHERE id = ?1")?
            .execute(params![id, at, state.number()])?;
        if was.kind == Kind::Turn.number() {
            self.db
                .prepare_cached("UPDATE turns SET until = ?2 WHERE event = ?1")?
                .execute(params![id, at])?;
        }
        let failed = is_failure(state) - is_failure(was.state);
        self.live.counted.entry(was.name).or_default().1 += failed;
        let took = |until: u64| (until - was.start).cast_signed();
        let sums = Sums {
            start: was.start,
            until: at,
            count: 0,
            failed,
            busy: took(at) - was.until.map_or(0, took),
        };
        self.live.crowd(was.track, was.nth, sums);
        if let Some(track) = self.live.tracks.get_mut(&was.track)
            && track.count == was.nth + 1
        {
            track.until = at;
            track.is_changed = true;
        }
        self.live.touch(id);
        Ok(())
    }

    /// Say when the second part of an event began.
    pub fn second_part(&mut self, id: i64, at: u64) -> Result<()> {
        self.db
            .prepare_cached("UPDATE events SET mid = ?2 WHERE id = ?1")?
            .execute(params![id, at])?;
        self.live.touch(id);
        Ok(())
    }

    fn name(&mut self, kind: Kind, name: &str) -> Result<i64> {
        let key = (kind, name.to_owned());
        if let Some(id) = self.live.names.get(&key) {
            return Ok(*id);
        }
        self.db
            .prepare_cached("INSERT INTO names (kind, name) VALUES (?1, ?2)")?
            .execute(params![kind.number(), name])?;
        let id = self.db.last_insert_rowid();
        self.live.names.insert(key, id);
        Ok(id)
    }

    /// Write down what was only added up in memory, and how far the index is.
    pub fn save(&mut self, reading: &Reading) -> Result<()> {
        for (id, (count, failed)) in self.live.counted.drain() {
            self.db
                .prepare_cached(
                    "UPDATE names SET count = count + ?2, failed = failed + ?3 WHERE id = ?1",
                )?
                .execute(params![id, count, failed])?;
        }
        for ((level, track, nth), sums) in self.live.crowds.drain() {
            self.db
                .prepare_cached(
                    "INSERT INTO crowds (level, track, nth, start, until, count, failed, busy) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                     ON CONFLICT DO UPDATE SET start = min(start, excluded.start), \
                       until = max(until, excluded.until), count = count + excluded.count, \
                       failed = failed + excluded.failed, busy = busy + excluded.busy",
                )?
                .execute(params![
                    level,
                    track,
                    nth,
                    sums.start,
                    sums.until,
                    sums.count,
                    sums.failed,
                    sums.busy
                ])?;
        }
        for (track, place) in &mut self.live.tracks {
            if std::mem::take(&mut place.is_changed) {
                let until = Some(place.until).filter(|until| *until != u64::MAX);
                self.db
                    .prepare_cached(
                        "INSERT OR REPLACE INTO tracks (track, count, until) VALUES (?1, ?2, ?3)",
                    )?
                    .execute(params![track, place.count, until])?;
            }
        }
        self.save_open()?;
        self.save_actors()?;
        let progress = &mut self.live.progress;
        progress.stamp += 1;
        progress.offset = reading.end;
        progress.last_line = reading.last_line;
        progress.made = reading.made.or(progress.made);
        progress.damaged += reading.damaged;
        progress.unknown += reading.unknown;
        let kept = serde_json::to_string(progress).map_err(std::io::Error::from)?;
        self.db.execute(
            "INSERT OR REPLACE INTO about (name, value) VALUES ('progress', ?1)",
            [kept],
        )?;
        Ok(())
    }

    fn save_open(&self) -> Result<()> {
        let mut read = self.db.prepare_cached("SELECT key FROM open")?;
        let kept = read.query_map((), |row| row.get::<_, String>(0))?;
        let kept: HashSet<String> = kept.collect::<rusqlite::Result<_>>()?;
        for key in kept.iter().filter(|key| !self.live.open.contains_key(*key)) {
            self.db
                .prepare_cached("DELETE FROM open WHERE key = ?1")?
                .execute([key])?;
        }
        for (key, open) in self
            .live
            .open
            .iter()
            .filter(|(key, _)| !kept.contains(*key))
        {
            self.db
                .prepare_cached("INSERT INTO open (key, event, turn) VALUES (?1, ?2, ?3)")?
                .execute(params![key, open.id, open.turn])?;
        }
        Ok(())
    }

    fn save_actors(&self) -> Result<()> {
        self.db.prepare_cached("DELETE FROM actors")?.execute(())?;
        for (by, actor) in &self.live.actors {
            self.db
                .prepare_cached(
                    "INSERT INTO actors (by, event, request, tip, rest) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![by, actor.event, actor.request, actor.tip, actor.rest])?;
        }
        Ok(())
    }
}
