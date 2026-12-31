//! The project's files at an event: what the recording says about them, put together again.

use super::write::{New, Writer};
use super::{Index, IndexError, Result};
use crate::contents;
use crate::event::{Kind, State};
use crate::trace::{At, Change, Held, Kept, Text, What};
use rusqlite::{OptionalExtension as _, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

/// How the project was at one event, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Moment {
    /// The event before which it was like this. Another one than was asked for when that one happened during a call of
    /// the main agent, because nobody looks at the project before the call has ended.
    pub event: i64,
    pub turn: i64,
    /// When that was, in microseconds since the Unix epoch.
    pub time: u64,
    /// The commit that was checked out.
    pub commit: Option<String>,
    /// Folders with a `/` at the end, or nothing for all of it, each with what Git calls the tree whose files are there.
    pub trees: Vec<(String, String)>,
    /// Files that are in none of those trees or are not as in them.
    pub files: BTreeMap<String, Part>,
    /// Why this may not be all. Nothing is missing when there is none.
    pub gaps: Vec<Gap>,
}

/// One file of a [`Moment`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Part {
    pub held: Held<'static>,
    pub mode: Option<u32>,
}

/// Something that is not known about the project at a moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    /// Nobody wrote down how it was as the turn began.
    NoStart,
    /// What is in this folder. `./` is the project.
    Folder(String),
    /// This many files.
    Files(u64),
    /// What this call did to it.
    Call(i64),
    /// A list of files, or something that can have been a look at them.
    Lost,
}

/// A file that calls of one turn changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Touched {
    pub path: String,
    /// The change of it that was seen last, and how many were.
    pub event: i64,
    pub times: u64,
}

/// A file that calls changed after a moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Later {
    pub path: String,
    /// At the moment.
    pub then: Part,
    /// As the first of those calls found it. When nobody else changed it until then, this is the same version, and can say
    /// more of it.
    pub found: Part,
    /// After the last call that changed it.
    pub last: Part,
    /// Something else changed it too, between two of those calls.
    pub is_mixed: bool,
    /// The last time that it was made, the agent did so with a tool that it told what to write. A command can have made it
    /// of another file.
    pub is_written: bool,
}

/// The tools that are told what to write.
const WRITES: [&str; 2] = ["write_file", "patch"];

impl Writer<'_> {
    pub(super) fn project_began(&mut self, at: u64, what: &What<'_>) -> Result<()> {
        let What::Start { run, .. } = what else {
            return Ok(());
        };
        let turn = self.turn_of(run, at)?;
        self.db
            .prepare_cached("INSERT OR IGNORE INTO beginnings (turn, said) VALUES (?1, ?2)")?
            .execute(params![turn, json(what)?])?;
        Ok(())
    }

    pub(super) fn looked(
        &mut self,
        (at, by): (u64, u32),
        after: Option<&str>,
        commit: Option<&str>,
        changed: &[Change<'_>],
        doubt: &[Text<'_>],
    ) -> Result<()> {
        let turn = self.turn();
        let call = match after {
            None => None,
            Some(id) => self.call_of_turn(turn, by, super::lines::call_in(id, by).1)?,
        };
        let last = self.next_id() - 1;
        let mut names = changed.iter().map(|change| &change.0).chain(doubt);
        let first = names.next().map(ToString::to_string);
        let label = match (first, names.count(), commit) {
            (Some(first), 0, _) => Some(first),
            (Some(first), more, _) => Some(format!("{first} and {more} more")),
            (None, _, Some(commit)) => {
                Some(format!("commit {}", commit.get(..9).unwrap_or(commit)))
            }
            (None, _, None) => None,
        };
        let event = match label {
            None => None,
            Some(label) => {
                let new = New {
                    by,
                    turn,
                    parent: call.or(turn),
                    label: &label,
                    ..New::at(Kind::Files, at)
                };
                Some(self.add(new, Some(at), State::Done)?)
            }
        };
        self.db
            .prepare_cached(
                "INSERT INTO looks (turn, after, event, head, doubt) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                turn,
                call.unwrap_or(last),
                event,
                commit,
                json(&doubt)?
            ])?;
        let mut put = self.db.prepare_cached(
            "INSERT OR IGNORE INTO changes (event, path, before, now, mode_before, mode) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for Change(path, before, now, mode_before, mode) in changed {
            put.execute(params![
                event,
                path,
                json(before)?,
                json(now)?,
                mode_before,
                mode
            ])?;
        }
        Ok(())
    }
}

/// The files that calls wrote, as their labels name them: of a call for many files only the first ones. By the last part of
/// the name, each with the call.
#[derive(Default)]
struct Written(BTreeMap<String, Vec<(i64, String)>>);

impl Written {
    fn add(&mut self, call: i64, label: &str) {
        for name in label.split(", ") {
            let name = name.strip_prefix("./").unwrap_or(name);
            let calls = self.0.entry(last_part(name).to_owned()).or_default();
            calls.push((call, name.to_owned()));
        }
    }

    /// Whether one of the calls `during` these events names the file `path`. The agent can have said where in the project it
    /// is, or where on the disk.
    fn names(&self, path: &str, during: &Range<i64>) -> bool {
        let calls = self.0.get(last_part(path));
        calls.into_iter().flatten().any(|(call, name)| {
            let on_disk = || name.starts_with('/') && Path::new(name).ends_with(path);
            during.contains(call) && (name == path || on_disk())
        })
    }
}

fn last_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn json<T: Serialize + ?Sized>(what: &T) -> Result<String> {
    serde_json::to_string(what).map_err(|error| IndexError::Files(error.into()))
}

fn read<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|error| IndexError::Files(error.into()))
}

impl Index {
    /// How the project was right before the event `id`, or right after it when it is a change of files or the end of a
    /// turn. `None` when there is no such event.
    pub fn moment(&self, id: i64) -> Result<Option<Moment>> {
        let Some((event, turn)) = self.outside_of_calls(id)? else {
            return Ok(None);
        };
        self.moment_in(turn, event).map(Some)
    }

    /// How the project was when the turn `turn` had ended.
    pub fn moment_after(&self, turn: i64) -> Result<Moment> {
        self.moment_in(turn, i64::MAX)
    }

    /// The nearest event at or before `id` at which no call of the main agent was going on, and its turn.
    fn outside_of_calls(&self, id: i64) -> Result<Option<(i64, i64)>> {
        let mut read = self
            .db
            .prepare_cached("SELECT by, turn, parent, kind FROM events WHERE id = ?1")?;
        let mut at = id;
        loop {
            let found = read.query_row([at], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            });
            let Some((by, turn, parent, kind)): Option<(u32, Option<i64>, Option<i64>, i64)> =
                found.optional()?
            else {
                return Ok(None);
            };
            // What belongs to a call of the main agent has the call further up.
            if by == 0 && kind != Kind::Command as i64 && kind != Kind::Ask as i64 {
                let is_change = kind == Kind::Files as i64;
                return Ok(turn
                    .or((kind == Kind::Turn as i64).then_some(at))
                    .map(|turn| {
                        // Its own look counts.
                        (at + i64::from(is_change), turn)
                    }));
            }
            let Some(parent) = parent else {
                return Ok(turn.map(|turn| (at, turn)));
            };
            at = parent;
        }
    }

    fn moment_in(&self, turn: i64, event: i64) -> Result<Moment> {
        let mut read_time = self
            .db
            .prepare_cached("SELECT start FROM events WHERE id <= ?1 ORDER BY id DESC LIMIT 1")?;
        let time = read_time.query_row([event], |row| row.get(0));
        let mut moment = Moment {
            event,
            turn,
            time: time.optional()?.unwrap_or_default(),
            ..Moment::default()
        };
        self.begin(&mut moment)?;
        let mut read_looks = self.db.prepare_cached(
            "SELECT l.after, l.event, l.head, l.doubt, e.kind IS ?2 FROM looks l \
             LEFT JOIN events e ON e.id = l.event WHERE l.turn = ?1 ORDER BY l.id",
        )?;
        let looks = read_looks.query_map(params![turn, Kind::Gap as i64], |row| {
            let (after, event) = (row.get(0)?, row.get(1)?);
            Ok((after, event, row.get(2)?, row.get(3)?, row.get(4)?))
        })?;
        let mut last_look = 0;
        let mut later = Vec::new();
        let (mut has_hole, mut is_whole) = (false, true);
        for look in looks {
            let (after, own, head, doubt, is_hole): (_, Option<i64>, Option<String>, String, bool) =
                look?;
            // One that has an event of its own can be asked for by that.
            let is_before = after < event || own.is_some_and(|own| own < event);
            if is_hole {
                is_whole &= !is_before;
                has_hole = true;
                continue;
            }
            if !is_before {
                // What it says of the time before it only holds since the hole.
                later.extend(own.filter(|_| !has_hole));
                continue;
            }
            // It tells what changed since the look before it, and that one can be what is missing.
            is_whole &= !has_hole;
            last_look = last_look.max(after);
            moment.commit = head.or(moment.commit.take());
            let doubt: Vec<String> = read(&doubt)?;
            moment.gaps.extend(doubt.into_iter().map(Gap::Folder));
            for (path, _, now) in self.changes_of(own)? {
                moment.files.insert(path, now);
            }
        }
        // The first of the later calls that changed a file says what was in it until then.
        let mut seen = BTreeSet::new();
        for own in later {
            for (path, before, _) in self.changes_of(Some(own))? {
                if !seen.insert(path.clone()) {
                    continue;
                }
                let is_known = |part: &Part| !matches!(part.held, Held::Without { .. });
                let known = moment.files.get(&path);
                if known.is_none_or(|part| !is_known(part) && is_known(&before)) {
                    moment.files.insert(path, before);
                }
            }
        }
        let mut read_calls = self.db.prepare_cached(
            "SELECT e.id FROM events e JOIN calls c ON c.event = e.id \
             WHERE e.turn = ?1 AND e.id < ?2 AND e.id > ?3 AND e.by = 0 AND c.effect > 0 AND e.state <> ?4 \
             ORDER BY e.id",
        )?;
        let refused = State::Refused as i64;
        let calls =
            read_calls.query_map(params![turn, event, last_look, refused], |row| row.get(0))?;
        for call in calls {
            moment.gaps.push(Gap::Call(call?));
        }
        moment.gaps.extend((!is_whole).then_some(Gap::Lost));
        Ok(moment)
    }

    /// How the project was as the turn began.
    fn begin(&self, moment: &mut Moment) -> Result<()> {
        let mut said = self
            .db
            .prepare_cached("SELECT said FROM beginnings WHERE turn = ?1")?;
        let said: Option<String> = said.query_row([moment.turn], |row| row.get(0)).optional()?;
        let Some(What::Start {
            commit,
            trees,
            files,
            doubt,
            more,
            ..
        }) = said.as_deref().map(read).transpose()?
        else {
            moment.gaps.push(Gap::NoStart);
            return Ok(());
        };
        moment.commit = commit.map(Text::into_owned);
        let trees = trees.into_iter();
        moment.trees = trees
            .map(|(folder, tree)| (folder.into_owned(), tree.into_owned()))
            .collect();
        for Kept(digest, _, at) in files {
            let text = at.and_then(|at| contents::read(&self.folder, &digest, at));
            let list: Option<Vec<At<'static>>> =
                text.and_then(|text| serde_json::from_slice(&text).ok());
            let Some(list) = list else {
                moment.gaps.push(Gap::Lost);
                continue;
            };
            let parts = list
                .into_iter()
                .map(|At(path, held, mode)| (path.into_owned(), Part { held, mode }));
            moment.files.extend(parts);
        }
        moment.gaps.extend(
            doubt
                .into_iter()
                .map(|folder| Gap::Folder(folder.into_owned())),
        );
        moment.gaps.extend((more > 0).then_some(Gap::Files(more)));
        Ok(())
    }

    /// The files of the change `event`: what was in each before and what is in it since.
    pub fn changes_of(&self, event: Option<i64>) -> Result<Vec<(String, Part, Part)>> {
        let mut rows = self.db.prepare_cached(
            "SELECT path, before, now, mode_before, mode FROM changes WHERE event = ?1 ORDER BY path",
        )?;
        let mut rows = rows.query([event])?;
        let mut changes = Vec::new();
        while let Some(row) = rows.next()? {
            let [before, now]: [String; 2] = [row.get(1)?, row.get(2)?];
            let before = Part {
                held: read(&before)?,
                mode: row.get(3)?,
            };
            let now = Part {
                held: read(&now)?,
                mode: row.get(4)?,
            };
            changes.push((row.get(0)?, before, now));
        }
        Ok(changes)
    }

    /// The files that calls changed after `moment`.
    pub fn changed_since(&self, moment: &Moment) -> Result<Vec<Later>> {
        let mut looks = self.db.prepare_cached(
            "SELECT event FROM looks WHERE event IS NOT NULL AND (turn > ?1 OR (turn = ?1 AND after >= ?2 AND event >= ?2)) \
             ORDER BY id",
        )?;
        let looks = looks.query_map([moment.turn, moment.event], |row| row.get(0))?;
        let written = self.written_since(moment.event)?;
        let mut later: BTreeMap<String, Later> = BTreeMap::new();
        // The last look at a file that told of it.
        let mut told: BTreeMap<String, i64> = BTreeMap::new();
        for event in looks {
            let event = event?;
            for (path, before, now) in self.changes_of(Some(event))? {
                let since = told.insert(path.clone(), event).unwrap_or(moment.event);
                let is_made = before.held == Held::Gone;
                let is_written = is_made && written.names(&path, &(since..event));
                if let Some(known) = later.get_mut(&path) {
                    known.is_mixed |= known.last != before;
                    known.last = now;
                    if is_made {
                        known.is_written = is_written;
                    }
                    continue;
                }
                // The moment knows it better when it has a copy.
                let known = moment.files.get(&path);
                let new = Later {
                    path: path.clone(),
                    then: known.unwrap_or(&before).clone(),
                    found: before,
                    last: now,
                    is_mixed: false,
                    is_written,
                };
                later.insert(path, new);
            }
        }
        // One that is again as it was is no change.
        Ok(later
            .into_values()
            .filter(|file| file.then != file.last)
            .collect())
    }

    /// What the agent and its helpers wrote from the event `from` on.
    fn written_since(&self, from: i64) -> Result<Written> {
        let mut calls = self.db.prepare_cached(
            "SELECT c.event, e.label FROM calls c JOIN events e ON e.id = c.event JOIN names n ON n.id = e.name \
             WHERE c.event >= ?1 AND e.state = ?2 AND n.name IN (?3, ?4) ORDER BY c.event",
        )?;
        let [write, patch] = WRITES;
        let mut calls = calls.query(params![from, State::Done.number(), write, patch])?;
        let mut written = Written::default();
        while let Some(call) = calls.next()? {
            written.add(call.get(0)?, &call.get::<_, String>(1)?);
        }
        Ok(written)
    }

    /// The files that calls changed during `turn`, the last ones first and at most `limit` of them, and how many there are.
    pub fn changed_in(&self, turn: i64, limit: u32) -> Result<(Vec<Touched>, u64)> {
        let of = "FROM looks l JOIN changes c ON c.event = l.event WHERE l.turn = ?1";
        let sql = format!("SELECT count(DISTINCT c.path) {of}");
        let mut count = self.db.prepare_cached(&sql)?;
        let count = count.query_row([turn], |row| row.get(0))?;
        let sql = format!(
            "SELECT c.path, max(c.event), count(*) {of} GROUP BY c.path ORDER BY 2 DESC, 1 LIMIT ?2"
        );
        let mut read = self.db.prepare_cached(&sql)?;
        let files = read.query_map([turn, i64::from(limit)], |row| {
            Ok(Touched {
                path: row.get(0)?,
                event: row.get(1)?,
                times: row.get(2)?,
            })
        })?;
        Ok((files.collect::<rusqlite::Result<_>>()?, count))
    }

    /// What there is to read of a file version: its content, or its text without the credentials in it. The second is
    /// whether it is all that was in the file. Git has the content of a version that it holds.
    pub fn shown(&self, held: &Held<'_>) -> Option<(Vec<u8>, bool)> {
        if let Some(content) = self.content(held) {
            return Some((content, true));
        }
        match held {
            Held::Without {
                shown: Some(Kept(digest, _, Some(at))),
                ..
            } => Some((contents::read(&self.folder, digest, *at)?, false)),
            _ => None,
        }
    }

    /// What is in a file of which there is a copy.
    pub fn content(&self, held: &Held<'_>) -> Option<Vec<u8>> {
        match held {
            Held::Copy(Kept(digest, _, Some(at))) => contents::read(&self.folder, digest, *at),
            _ => None,
        }
    }
}
