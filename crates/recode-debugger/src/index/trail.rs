//! What led to something, back to the words of the person, and what came of it.
//!
//! What is proven and what is only suspected is kept apart. Proven is what the recording or the journal says by an id:
//! a process belongs to its call, a call to the reply that asked for it, a helper to the call that started it. That a
//! file that changed is the reason why a test fails is only ever suspected.
//!
//! # Limits
//!
//! - Files are looked at when a call of the main agent has ended. What a helper changed is known with the call that
//!   started it.
//! - Files that something else changed between two turns are not among the suspects.

use super::chain::Chains;
use super::view::stored;
use super::{Index, Result};
use crate::event::{Event, Kind, State};
use recode_core::{Block, Message, MessageId, Part};
use recode_store::Store;
use rusqlite::params;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;

/// How far a trail goes in either direction, for a recording that names itself as its own reason.
const MOST_STEPS: usize = 64;
const MOST_LATER: u32 = 50;
/// How often the same call is told before and after.
const MOST_AGAIN: usize = 20;
const MOST_SUSPECTS: usize = 50;
/// The shortest file name that counts as named when an answer has it without its folder.
const SHORT_NAME: usize = 5;

/// The calls that were to do the same as the call ?1, before it and after it, the nearest first.
pub(super) const SAME_BEFORE: &str = "SELECT c.event, e.state, e.turn FROM calls c JOIN events e ON e.id = c.event \
    WHERE c.input = (SELECT input FROM calls WHERE event = ?1) AND c.event < ?1 \
      AND e.name = (SELECT name FROM events WHERE id = ?1) ORDER BY c.event DESC";
pub(super) const SAME_AFTER: &str = "SELECT c.event, e.state, e.turn FROM calls c JOIN events e ON e.id = c.event \
    WHERE c.input = (SELECT input FROM calls WHERE event = ?1) AND c.event > ?1 \
      AND e.name = (SELECT name FROM events WHERE id = ?1) ORDER BY c.event";

/// What led to an event and what came of it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trail {
    /// What it is a part of, the nearest first, up to the words of the person. All of it is proven.
    pub led: Vec<Event>,
    /// What went wrong inside it, the innermost last.
    pub inside: Vec<Link>,
    /// What was seen to go wrong first in its turn.
    pub first: Option<Event>,
    /// What went wrong after it in its turn. Whether because of it, nobody knows.
    pub later: Vec<Event>,
    pub later_count: u64,
    /// The same call before and after it.
    pub again: Vec<Event>,
    /// For a call that failed. `None` when nobody looked at the files.
    pub suspects: Option<Suspects>,
}

/// One step from a failure to what it came from.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Link {
    pub event: Event,
    /// Whether it is known that the one led to the other. Otherwise it was only the last to go wrong.
    pub is_proven: bool,
}

/// Files that changed before a call failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Suspects {
    /// What they changed after: the same call when it had gone well, or else the turn.
    pub since: i64,
    pub has_passed: bool,
    pub count: u64,
    /// Those that the answer of the call names first, then the ones that changed last.
    pub files: Vec<Suspect>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Suspect {
    pub path: String,
    /// The change that was seen last.
    pub event: i64,
    /// The call after which it was seen.
    pub call: Option<i64>,
    /// Whether the answer of the call that failed names it.
    pub is_named: bool,
}

/// What a call was asked to do and what it gave back. What nobody has is `None`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Said {
    pub input: Option<Value>,
    pub output: Option<Answer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Answer {
    pub text: String,
    pub is_error: bool,
    pub pictures: u64,
}

impl State {
    /// Whether something went wrong, or may have.
    pub fn is_bad(self) -> bool {
        matches!(self, Self::Failed | Self::Unknown)
    }
}

impl Said {
    /// Take from `message` what it has of the call `id`.
    fn look_in(&mut self, message: &Message, id: &str) {
        for block in &message.blocks {
            match block {
                Block::ToolCall {
                    id: known, input, ..
                } if known == id => self.input = Some(input.clone()),
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } if call_id == id => {
                    let texts = parts.iter().filter_map(|part| match part {
                        Part::Text { text } => Some(text.as_str()),
                        Part::Image { .. } => None,
                    });
                    let texts: Vec<&str> = texts.collect();
                    self.output = Some(Answer {
                        text: texts.join("\n"),
                        is_error: *is_error,
                        pictures: (parts.len() - texts.len()) as u64,
                    });
                }
                _ => {}
            }
        }
    }
}

impl Index {
    /// What led to the event `id` and what came of it. `None` when there is no such event.
    pub fn trail(&self, journal: &Store, id: i64) -> Result<Option<Trail>> {
        let Some(event) = self.event(id)? else {
            return Ok(None);
        };
        let led = self.led(&event)?;
        let turn = event
            .turn
            .or((event.kind == Kind::Turn).then_some(event.id));
        let last = turn.map_or(Ok(i64::MAX), |turn| self.last_of(turn))?;
        let after = event.end.unwrap_or(event.start);
        let later = "e.id > ?1 AND e.id <= ?2 AND e.state IN (2, 5) AND e.start >= ?3";
        let part = params![event.id, last, stored(after)];
        let later_count = format!("SELECT count(*) FROM events e WHERE {later}");
        let mut count = self.db.prepare_cached(&later_count)?;
        let later_count = count.query_row(part, |row| row.get(0))?;
        let first = self.those_where(
            "e.id >= ?1 AND e.id <= ?2 AND e.state IN (2, 5) \
             ORDER BY coalesce(e.until, e.start), e.id DESC LIMIT 1",
            params![turn.unwrap_or(event.id), last],
        )?;
        // A process belongs to its call, and what is known about that is what counts.
        let call = match (event.kind, led.first()) {
            (Kind::Tool, _) => Some(&event),
            (Kind::Command, Some(call)) if call.kind == Kind::Tool => Some(call),
            _ => None,
        };
        Ok(Some(Trail {
            inside: self.inside(&event, last)?,
            first: first.into_iter().next(),
            later: self.those_where(&format!("{later} ORDER BY e.id LIMIT {MOST_LATER}"), part)?,
            later_count,
            again: call.map_or(Ok(Vec::new()), |call| self.again(call))?,
            suspects: match call.filter(|call| call.state.is_bad()) {
                Some(call) => self.suspects(journal, call)?,
                None => None,
            },
            led,
        }))
    }

    /// The last event of a turn.
    pub(super) fn last_of(&self, turn: i64) -> Result<i64> {
        let mut read = self
            .db
            .prepare_cached("SELECT min(event) FROM turns WHERE event > ?1")?;
        let next: Option<i64> = read.query_row([turn], |row| row.get(0))?;
        Ok(next.map_or(i64::MAX, |next| next - 1))
    }

    /// What `event` is a part of, the nearest first, up to the words of the person.
    pub fn led(&self, event: &Event) -> Result<Vec<Event>> {
        let mut led: Vec<Event> = Vec::new();
        let mut parent = event.parent;
        while let Some(id) = parent
            && led.len() < MOST_STEPS
        {
            let Some(event) = self.event(id)? else {
                break;
            };
            parent = event.parent;
            led.push(event);
        }
        Ok(led)
    }

    /// From something that went wrong down to what went wrong in it last.
    fn inside(&self, event: &Event, last: i64) -> Result<Vec<Link>> {
        let mut links: Vec<Link> = Vec::new();
        let mut at = event.clone();
        while at.state.is_bad() && links.len() < MOST_STEPS {
            let link = match at.kind {
                Kind::Tool => {
                    let found = self.those_where(
                        "e.parent = ?1 AND e.kind IN (5, 6) AND e.state IN (2, 5) ORDER BY e.id DESC LIMIT 1",
                        params![at.id],
                    )?;
                    found.into_iter().next().map(|event| Link {
                        event,
                        is_proven: true,
                    })
                }
                Kind::Helper | Kind::Turn => self.last_wrong(&at, last)?,
                _ => None,
            };
            let Some(link) = link else {
                break;
            };
            at = link.event.clone();
            links.push(link);
        }
        Ok(links)
    }

    /// What went wrong last of what a helper or the main agent did.
    fn last_wrong(&self, whole: &Event, last: i64) -> Result<Option<Link>> {
        let part = params![whole.id, last, whole.by];
        let found = self.those_where(
            "e.id > ?1 AND e.id <= ?2 AND e.by = ?3 AND e.kind IN (2, 3) AND e.state IN (2, 5) \
             ORDER BY coalesce(e.until, e.start) DESC, e.id DESC LIMIT 1",
            part,
        )?;
        let Some(event) = found.into_iter().next() else {
            return Ok(None);
        };
        // An agent goes on after a call that failed, and ends when a request does.
        let mut read = self.db.prepare_cached(
            "SELECT max(id) FROM events WHERE id > ?1 AND id <= ?2 AND by = ?3 AND kind = 2",
        )?;
        let request: Option<i64> = read.query_row(part, |row| row.get(0))?;
        let is_proven = event.kind == Kind::Request && request == Some(event.id);
        Ok(Some(Link { event, is_proven }))
    }

    /// The same call, before and after `call`.
    fn again(&self, call: &Event) -> Result<Vec<Event>> {
        let mut again: Vec<i64> = Vec::new();
        for same in [SAME_BEFORE, SAME_AFTER] {
            let mut read = self.db.prepare_cached(same)?;
            for id in read
                .query_map([call.id], |row| row.get(0))?
                .take(MOST_AGAIN)
            {
                again.push(id?);
            }
        }
        again.sort_unstable();
        self.those(&again)
    }

    fn suspects(&self, journal: &Store, call: &Event) -> Result<Option<Suspects>> {
        let Some(turn) = call.turn else {
            return Ok(None);
        };
        let has_looked = "SELECT EXISTS (SELECT 1 FROM beginnings WHERE turn = ?1)";
        let mut read = self.db.prepare_cached(has_looked)?;
        if !read.query_row([turn], |row| row.get::<_, bool>(0))? {
            return Ok(None);
        }
        let mut read = self.db.prepare_cached(SAME_BEFORE)?;
        let same = read.query_map([call.id], |row| {
            let state: i64 = row.get(1)?;
            Ok((row.get(0)?, state == State::Done.number(), row.get(2)?))
        })?;
        let mut passed: Option<(i64, i64)> = None;
        for one in same {
            if let (id, true, turn) = one? {
                passed = Some(id).zip(turn);
                break;
            }
        }
        let (since, first_turn) = passed.unwrap_or((turn, turn));
        let answer = self.said(journal, call)?.output;
        let answer = answer.map(|answer| answer.text).unwrap_or_default();
        let mut read = self.db.prepare_cached(
            "SELECT c.path, c.event, p.id FROM looks l JOIN changes c ON c.event = l.event \
               JOIN events e ON e.id = l.event LEFT JOIN events p ON p.id = e.parent AND p.kind = 3 \
             WHERE l.turn BETWEEN ?3 AND ?4 AND l.after >= ?1 AND (l.after < ?2 OR l.event < ?2) \
             ORDER BY c.event DESC, c.path",
        )?;
        let mut rows = read.query([since, call.id, first_turn, turn])?;
        let mut seen = HashSet::new();
        let mut files: Vec<Suspect> = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if seen.insert(path.clone()) {
                files.push(Suspect {
                    is_named: is_named(&answer, &path),
                    path,
                    event: row.get(1)?,
                    call: row.get(2)?,
                });
            }
        }
        files.sort_by_key(|file| !file.is_named);
        files.truncate(MOST_SUSPECTS);
        Ok(Some(Suspects {
            since,
            has_passed: passed.is_some(),
            count: seen.len() as u64,
            files,
        }))
    }

    /// What a call was asked to do and what it gave back, from the conversation or from what a helper sent on.
    pub fn said(&self, journal: &Store, call: &Event) -> Result<Said> {
        let mut said = Said::default();
        let Some(id) = call.of.as_deref().filter(|_| call.kind == Kind::Tool) else {
            return Ok(said);
        };
        if call.by == 0 {
            let reply = call
                .parent
                .map_or(Ok(None), |request| self.event(request))?;
            let reply = reply.and_then(|request| MessageId::parse(&request.of?).ok());
            let reply = reply.and_then(|id| journal.message(&self.take, &id).ok());
            if let Some(reply) = reply {
                said.look_in(&reply.message, id);
                // The answers are the next message. One that the person sent meanwhile can be before them.
                for next in journal.messages_after(&self.take, reply.seq, 4)? {
                    said.look_in(&next.message, id);
                }
            }
            return Ok(said);
        }
        // Nobody keeps the conversation of a helper, but its next request had both.
        let next = self.request_after(call)?;
        let last = next.map_or(Ok(None), |id| self.last_sent(id))?;
        Chains(&self.db).back(last, |sent| {
            let text = self.text(&sent.body);
            let message = text.and_then(|text| serde_json::from_slice::<Message>(&text).ok());
            if let Some(message) = message {
                said.look_in(&message, id);
            }
            said.input.is_some()
        })?;
        Ok(said)
    }
}

/// Whether `answer` has the path in it, or at least the name of the file as a word of its own.
fn is_named(answer: &str, path: &str) -> bool {
    if answer.contains(path) {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let is_part = |letter: char| letter.is_alphanumeric() || matches!(letter, '_' | '-' | '.');
    name.len() >= SHORT_NAME
        && answer.match_indices(name).any(|(at, _)| {
            let before = answer[..at].chars().next_back();
            let after = answer[at + name.len()..].chars().next();
            !before.is_some_and(is_part) && !after.is_some_and(char::is_alphanumeric)
        })
}

#[cfg(test)]
mod tests {
    use super::is_named;

    #[test]
    fn a_file_is_named_by_its_path_or_by_its_name_as_a_word() {
        assert!(is_named("error in src/a.rs:3", "src/a.rs"));
        assert!(is_named(
            "at Object.<anonymous> (/work/src/limit.mjs:9:3)",
            "src/limit.mjs"
        ));
        assert!(is_named("limit.mjs: 2 failed", "src/limit.mjs"));
        assert!(!is_named("rate-limit.mjs: 2 failed", "src/limit.mjs"));
        assert!(
            !is_named("a.rs", "src/a.rs"),
            "a name this short can be anything"
        );
        assert!(!is_named("limit.mjs2", "src/limit.mjs"));
        assert!(!is_named("", "src/limit.mjs"));
    }
}
