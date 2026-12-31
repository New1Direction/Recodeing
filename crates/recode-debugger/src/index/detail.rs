//! Everything that is known about one call, command or request, for whoever looks at it closely.

use super::{Index, Result};
use crate::bodies;
use recode_core::Effect;
use rusqlite::{OptionalExtension as _, Row};
use serde::{Deserialize, Serialize};

/// A text that a request carried: what it is known by, and where it is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub digest: String,
    /// How long its JSON is.
    pub bytes: u64,
    /// Where it begins among the [`crate::bodies`]. `None` when only the conversation has it.
    pub at: Option<u64>,
}

/// A call of a tool, beside its event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Call {
    pub effect: Effect,
    /// The same in two calls with the same input.
    pub input: i64,
    /// How much the model was shown of what came back.
    pub bytes: Option<u64>,
    /// When it began to run, for one that waited until others were done.
    pub since: Option<u64>,
    /// Why, for one that did not end well.
    pub code: Option<String>,
    /// Whether the model was shown only a part of what came back.
    pub is_cut: Option<bool>,
}

/// A process that a call started, beside its event. What nobody measured is `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Command {
    pub exit: Option<i32>,
    /// Processor time in microseconds.
    pub cpu: Option<u64>,
    /// The most memory it had at a time, in bytes.
    pub peak: Option<u64>,
}

/// What a request carried beside its messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RestOf {
    /// The same in two requests with the same instructions, tools and settings.
    pub digest: String,
    pub system: Option<Body>,
    /// What each part of the instructions is about, in a word.
    pub parts: Vec<String>,
    pub tools: Option<Body>,
    /// The model, the limits and the settings, as JSON.
    pub settings: Option<String>,
}

fn body(row: &Row<'_>, first: usize) -> rusqlite::Result<Option<Body>> {
    let digest: Option<String> = row.get(first)?;
    let Some(digest) = digest else {
        return Ok(None);
    };
    Ok(Some(Body {
        digest,
        bytes: row.get(first + 1)?,
        at: row.get(first + 2)?,
    }))
}

/// The words of a list as it is stored.
fn names(list: Option<String>) -> Vec<String> {
    let list = list.as_deref().map(serde_json::from_str);
    list.and_then(std::result::Result::ok).unwrap_or_default()
}

impl Index {
    /// What is known about a call.
    pub fn call(&self, event: i64) -> Result<Option<Call>> {
        let sql = "SELECT effect, input, bytes, since, code, is_cut FROM calls WHERE event = ?1";
        let mut read = self.db.prepare_cached(sql)?;
        let found = read.query_row([event], |row| {
            Ok(Call {
                effect: match row.get(0)? {
                    0 => Effect::ReadOnly,
                    1 => Effect::IdempotentEffect,
                    _ => Effect::NonIdempotentEffect,
                },
                input: row.get(1)?,
                bytes: row.get(2)?,
                since: row.get(3)?,
                code: row.get(4)?,
                is_cut: row.get(5)?,
            })
        });
        Ok(found.optional()?)
    }

    /// What is known about a process.
    pub fn command(&self, event: i64) -> Result<Option<Command>> {
        let sql = "SELECT exit, cpu, peak FROM commands WHERE event = ?1";
        let mut read = self.db.prepare_cached(sql)?;
        let found = read.query_row([event], |row| {
            Ok(Command {
                exit: row.get(0)?,
                cpu: row.get(1)?,
                peak: row.get(2)?,
            })
        });
        Ok(found.optional()?)
    }

    /// Why a turn or a helper ended as it did, by the code of the error.
    pub fn reason(&self, event: i64) -> Result<Option<String>> {
        let mut read = self
            .db
            .prepare_cached("SELECT code FROM reasons WHERE event = ?1")?;
        Ok(read.query_row([event], |row| row.get(0)).optional()?)
    }

    /// What a request carried beside its messages. `None` when nobody recorded it.
    pub fn rest(&self, event: i64) -> Result<Option<RestOf>> {
        let sql = "SELECT o.digest, o.system, o.system_bytes, o.system_at, o.tools, o.tools_bytes, o.tools_at, \
                     o.settings, o.parts FROM requests AS r JOIN rests AS o ON o.id = r.rest WHERE r.event = ?1";
        let mut read = self.db.prepare_cached(sql)?;
        let found = read.query_row([event], |row| {
            Ok(RestOf {
                digest: row.get(0)?,
                system: body(row, 1)?,
                tools: body(row, 4)?,
                settings: row.get(7)?,
                parts: names(row.get(8)?),
            })
        });
        Ok(found.optional()?)
    }

    /// The text of `body`, as it was sent. `None` when it was not kept or is damaged.
    pub fn text(&self, body: &Body) -> Option<Vec<u8>> {
        bodies::read(&self.folder, &body.digest, body.at?, body.bytes)
    }
}
