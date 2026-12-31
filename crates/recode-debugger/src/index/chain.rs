//! The messages that requests carried, each with the one before it. Requests share what they have in common.
//!
//! A long request is not read from its end. Every [`FAR`]th message knows the one that is as many before it, and how much
//! there is up to it. So a page of it, its sums, and what another request has that it has not are found without the rest,
//! however long the conversation is.

use super::context::{Group, count_in};
use super::{Body, Result, Sent};
use crate::sort::Sort;
use crate::trace::Added;
use rusqlite::{Connection, Row, params};

/// How many messages are between two that know how much there is before them.
const FAR: u64 = 256;

/// A message, how many there are with it, and the one before it.
struct Link {
    up: Option<i64>,
    depth: u64,
    sent: Sent,
}

impl Link {
    const READ: &str =
        "SELECT up, depth, id, message, sort, digest, bytes, at FROM links WHERE id = ?1";

    fn of(row: &Row<'_>) -> rusqlite::Result<Self> {
        let body = Body {
            digest: row.get(5)?,
            bytes: row.get(6)?,
            at: row.get(7)?,
        };
        let sent = Sent {
            link: row.get(2)?,
            message: row.get(3)?,
            sort: sort_in(row, 4)?,
            body,
        };
        Ok(Self {
            up: row.get(0)?,
            depth: row.get(1)?,
            sent,
        })
    }
}

fn sort_in(row: &Row<'_>, column: usize) -> rusqlite::Result<Sort> {
    Ok(Sort::from_number(row.get(column)?).unwrap_or(Sort::Note))
}

/// What two requests have in common from their first message on, and what only the one or the other has after that.
pub(super) struct Apart {
    pub same: u64,
    pub gone: Vec<Sent>,
    pub added: Vec<Sent>,
}

/// The chains in an index. Each is named by its last link.
pub(super) struct Chains<'a>(pub &'a Connection);

impl Chains<'_> {
    pub fn depth(&self, tip: i64) -> Result<u64> {
        let sql = "SELECT depth FROM links WHERE id = ?1";
        let mut read = self.0.prepare_cached(sql)?;
        Ok(read.query_row([tip], |row| row.get(0))?)
    }

    /// The link up to which there are `depth` messages. `None` when there are not so many.
    pub fn at(&self, tip: Option<i64>, depth: u64) -> Result<Option<i64>> {
        let sql = "SELECT depth, up, far FROM links WHERE id = ?1";
        let mut read = self.0.prepare_cached(sql)?;
        let mut at = tip;
        while let Some(link) = at {
            let (is, up, far): (u64, Option<i64>, Option<i64>) =
                read.query_row([link], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            if is <= depth {
                return Ok((is == depth).then_some(link));
            }
            at = far.filter(|_| is - depth >= FAR).or(up);
        }
        Ok(None)
    }

    /// Looks at the messages from the last one on back, until `is_enough`.
    pub fn back(&self, tip: Option<i64>, mut is_enough: impl FnMut(Sent) -> bool) -> Result<()> {
        let mut read = self.0.prepare_cached(Link::READ)?;
        let mut at = tip;
        while let Some(link) = at {
            let link = read.query_row([link], Link::of)?;
            let is_enough = is_enough(link.sent);
            at = link.up.filter(|_| !is_enough);
        }
        Ok(())
    }

    /// The messages from number `from` on, at most `limit`.
    pub fn page(&self, tip: i64, from: u64, limit: u64) -> Result<Vec<Sent>> {
        let until = from.saturating_add(limit).min(self.depth(tip)?);
        let count = until.saturating_sub(from);
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut page = Vec::new();
        self.back(self.at(Some(tip), until)?, |sent| {
            page.push(sent);
            page.len() as u64 == count
        })?;
        page.reverse();
        Ok(page)
    }

    /// How much of each sort there is.
    pub fn groups(&self, tip: i64) -> Result<Vec<Group>> {
        Ok(self.sums(Some(tip))?.0)
    }

    /// How much of each sort there is, and the last link that knows how much there is up to it.
    fn sums(&self, tip: Option<i64>) -> Result<(Vec<Group>, Option<i64>)> {
        let sql = "SELECT up, sort, bytes, sums FROM links WHERE id = ?1";
        let mut read = self.0.prepare_cached(sql)?;
        let (mut groups, mut at) = (Vec::new(), tip);
        while let Some(link) = at {
            let (up, sort, bytes, sums) = read.query_row([link], |row| {
                let sums: Option<String> = row.get(3)?;
                Ok((row.get(0)?, sort_in(row, 1)?, row.get(2)?, sums))
            })?;
            let known =
                sums.and_then(|sums| serde_json::from_str::<Vec<(Sort, u64, u64)>>(&sums).ok());
            if let Some(known) = known {
                for (sort, count, bytes) in known {
                    count_in(&mut groups, sort, count, bytes);
                }
                return Ok((groups, Some(link)));
            }
            count_in(&mut groups, sort, 1, bytes);
            at = up;
        }
        Ok((groups, None))
    }

    /// Puts a message behind `tip`. There are `depth` with it.
    pub fn add(&self, tip: Option<i64>, depth: u64, added: &Added<'_>) -> Result<i64> {
        let Added(digest, message, bytes, sort, at) = added;
        let (mut far, mut sums) = (None, None);
        if depth.is_multiple_of(FAR) {
            let (mut groups, before) = self.sums(tip)?;
            count_in(&mut groups, *sort, 1, *bytes);
            let known: Vec<_> = groups
                .iter()
                .map(|it| (it.sort, it.count, it.bytes))
                .collect();
            (far, sums) = (before, Some(serde_json::json!(known).to_string()));
        }
        let sql = "INSERT INTO links (up, depth, digest, message, bytes, sort, at, far, sums) \
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";
        let sort = sort.number();
        self.0.prepare_cached(sql)?.execute(params![
            tip, depth, digest, message, bytes, sort, at, far, sums
        ])?;
        Ok(self.0.last_insert_rowid())
    }

    /// Goes up from both until they meet.
    pub fn apart(&self, before: i64, now: i64) -> Result<Apart> {
        let mut read = self.0.prepare_cached(Link::READ)?;
        let mut link = |id: Option<i64>| id.map(|id| read.query_row([id], Link::of)).transpose();
        let (mut old, mut new) = (link(Some(before))?, link(Some(now))?);
        let (mut gone, mut added) = (Vec::new(), Vec::new());
        let at = |link: &Option<Link>| {
            link.as_ref()
                .map_or((None, 0), |it| (Some(it.sent.link), it.depth))
        };
        loop {
            let ((left, left_depth), (right, right_depth)) = (at(&old), at(&new));
            if left == right {
                break;
            }
            if let Some(it) = old.take_if(|_| left_depth >= right_depth) {
                gone.push(it.sent);
                old = link(it.up)?;
            }
            if let Some(it) = new.take_if(|_| right_depth >= left_depth) {
                added.push(it.sent);
                new = link(it.up)?;
            }
        }
        gone.reverse();
        added.reverse();
        let same = old.map_or(0, |it| it.depth);
        Ok(Apart { same, gone, added })
    }

    /// Every link with its digest, the first message first.
    pub fn digests(&self, tip: i64) -> Result<Vec<(i64, String)>> {
        let sql = "SELECT digest, up FROM links WHERE id = ?1";
        let mut read = self.0.prepare_cached(sql)?;
        let (mut links, mut at) = (Vec::new(), Some(tip));
        while let Some(link) = at {
            let (digest, up) = read.query_row([link], |row| Ok((row.get(0)?, row.get(1)?)))?;
            links.push((link, digest));
            at = up;
        }
        links.reverse();
        Ok(links)
    }
}
